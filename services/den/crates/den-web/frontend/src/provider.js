// Sync provider for Den's `/cabinet/{ref}/collab` socket. Binary frames are y-protocol sync;
// text frames are JSON control messages (see den-web `collab/wire.rs`). Not y-websocket: that
// cannot read the control channel, honor the epoch/denied close codes, or stay silent for viewers.
import * as encoding from 'lib0/encoding';
import * as decoding from 'lib0/decoding';
import * as sync from 'y-protocols/sync';
import { Awareness } from 'y-protocols/awareness';

/** Must equal `den_service::cabinet::collab::SCHEMA_VERSION`; bump both with the editor schema. */
export const SCHEMA_VERSION = 1;
const MESSAGE_SYNC = 0;
/** Close codes chosen by the server (`CloseReason`). */
export const CLOSE = { DENIED: 4401, RESET: 4409 };

/**
 * `status`: connecting | synced | offline | denied | reset | incompatible.
 * Events: `status`, `hello` (detail: {epoch, canWrite}), `saved` (detail: version ref or null).
 */
export class CollabProvider extends EventTarget {
  constructor(url, doc, { WebSocketImpl = globalThis.WebSocket, backoff = [1000, 30000] } = {}) {
    super();
    this.url = url;
    this.doc = doc;
    this.WebSocketImpl = WebSocketImpl;
    this.backoff = backoff;
    this.awareness = new Awareness(doc); // local only: Cabinet shows no presence in v1
    this.status = 'connecting';
    this.canWrite = false;
    this.epoch = null;
    this.ws = null;
    this.attempt = 0;
    this.timer = null;
    this.stopped = false;
    this.saves = [];
    this.onUpdate = (update, origin) => {
      if (origin !== this && this.canWrite) this.sendSync((e) => sync.writeUpdate(e, update));
    };
    doc.on('update', this.onUpdate);
    this.connect();
  }

  setStatus(status) {
    if (this.status === status) return;
    this.status = status;
    this.dispatchEvent(new CustomEvent('status', { detail: status }));
  }

  connect() {
    if (this.stopped || this.ws) return;
    clearTimeout(this.timer);
    this.setStatus('connecting');
    const ws = new this.WebSocketImpl(this.url);
    ws.binaryType = 'arraybuffer';
    this.ws = ws;
    ws.onmessage = (event) => this.onMessage(event.data);
    ws.onclose = (event) => this.onClose(event.code);
  }

  /** Retry now (for example when the browser reports it is back online). */
  reconnectNow() {
    if (!this.ws && !this.stopped && this.status === 'offline') this.connect();
  }

  destroy() {
    this.stopped = true;
    clearTimeout(this.timer);
    this.doc.off('update', this.onUpdate);
    this.awareness.destroy(); // releases its liveness timer
    this.ws?.close();
  }

  /** Fold live edits into a revision now. Resolves to the new version ref, or null if unchanged. */
  save() {
    return new Promise((resolve) => {
      this.saves.push(resolve);
      this.ws?.send(JSON.stringify({ type: 'save' }));
    });
  }

  sendSync(write) {
    if (this.ws?.readyState !== 1) return; // offline edits travel in the next handshake
    const encoder = encoding.createEncoder();
    encoding.writeVarUint(encoder, MESSAGE_SYNC);
    write(encoder);
    this.ws.send(encoding.toUint8Array(encoder));
  }

  onMessage(data) {
    if (typeof data === 'string') return this.onControl(JSON.parse(data));
    const decoder = decoding.createDecoder(new Uint8Array(data));
    if (decoding.readVarUint(decoder) !== MESSAGE_SYNC) return;
    const reply = encoding.createEncoder();
    encoding.writeVarUint(reply, MESSAGE_SYNC);
    const kind = sync.readSyncMessage(decoder, reply, this.doc, this);
    // Viewers never answer with changes; the server would refuse them.
    if (this.canWrite && encoding.length(reply) > 1) this.ws?.send(encoding.toUint8Array(reply));
    if (kind === sync.messageYjsSyncStep2) {
      this.attempt = 0;
      this.setStatus('synced');
    }
  }

  onControl(message) {
    if (message.type === 'hello') {
      if (message.schema_version !== SCHEMA_VERSION) {
        this.setStatus('incompatible');
        this.stopped = true;
        this.ws?.close();
        return;
      }
      this.canWrite = message.can_write;
      this.epoch = message.epoch;
      this.dispatchEvent(new CustomEvent('hello', { detail: { epoch: this.epoch, canWrite: this.canWrite } }));
      this.sendSync((e) => sync.writeSyncStep1(e, this.doc));
    } else if (message.type === 'saved') {
      const done = this.saves.shift();
      done?.(message.version_ref);
      this.dispatchEvent(new CustomEvent('saved', { detail: message.version_ref }));
    }
  }

  onClose(code) {
    this.ws = null;
    for (const done of this.saves.splice(0)) done(null);
    if (this.stopped) return;
    if (code === CLOSE.DENIED) return this.setStatus('denied');
    if (code === CLOSE.RESET) return this.setStatus('reset');
    this.setStatus('offline');
    const [base, max] = this.backoff;
    const delay = Math.min(max, base * 2 ** this.attempt++);
    this.timer = setTimeout(() => this.connect(), delay);
  }
}
