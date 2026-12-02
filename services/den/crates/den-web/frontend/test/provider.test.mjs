// Provider vs. a fake Den socket speaking the real wire protocol (binary y-sync + JSON control).
// Run: npm test (Node 22+, which has a global WebSocket client).
import test from 'node:test';
import assert from 'node:assert/strict';
import { WebSocketServer } from 'ws';
import * as Y from 'yjs';
import * as encoding from 'lib0/encoding';
import * as decoding from 'lib0/decoding';
import * as sync from 'y-protocols/sync';
import { CollabProvider, SCHEMA_VERSION } from '../src/provider.js';

const until = async (check, what) => {
  for (let i = 0; i < 100; i++) {
    if (check()) return;
    await new Promise((r) => setTimeout(r, 20));
  }
  assert.fail(`timed out waiting for ${what}`);
};

async function fakeDen({ canWrite = true, schemaVersion = SCHEMA_VERSION, closeWith } = {}) {
  const wss = new WebSocketServer({ port: 0 });
  const server = { doc: new Y.Doc(), received: 0, connections: 0, url: `ws://127.0.0.1:${wss.address().port}`, wss };
  wss.on('connection', (socket) => {
    server.connections++;
    if (closeWith) return socket.close(closeWith, 'x');
    socket.send(JSON.stringify({ type: 'hello', epoch: 1, schema_version: schemaVersion, can_write: canWrite }));
    const step1 = encoding.createEncoder();
    encoding.writeVarUint(step1, 0);
    sync.writeSyncStep1(step1, server.doc);
    socket.send(encoding.toUint8Array(step1));
    socket.on('message', (data, isBinary) => {
      if (!isBinary) return;
      const decoder = decoding.createDecoder(new Uint8Array(data));
      decoding.readVarUint(decoder);
      const reply = encoding.createEncoder();
      encoding.writeVarUint(reply, 0);
      const kind = sync.readSyncMessage(decoder, reply, server.doc, 'client');
      if (kind !== sync.messageYjsSyncStep1) server.received++;
      if (encoding.length(reply) > 1) socket.send(encoding.toUint8Array(reply));
    });
    server.relay = (update) => {
      const e = encoding.createEncoder();
      encoding.writeVarUint(e, 0);
      sync.writeUpdate(e, update);
      socket.send(encoding.toUint8Array(e));
    };
  });
  return server;
}

const text = (doc) => doc.getText('t').toString();

test('edits flow both ways and offline edits are replayed after a reconnect', async () => {
  const den = await fakeDen();
  const doc = new Y.Doc();
  const provider = new CollabProvider(den.url, doc, { backoff: [20, 40] });
  await until(() => provider.status === 'synced', 'initial sync');

  doc.getText('t').insert(0, 'hello');
  await until(() => text(den.doc) === 'hello', 'client edit reaching the server');
  den.doc.getText('t').insert(5, ' world');
  den.relay(Y.encodeStateAsUpdate(den.doc, Y.encodeStateVector(doc)));
  await until(() => text(doc) === 'hello world', 'server edit reaching the client');

  for (const client of den.wss.clients) client.terminate(); // network drop
  await until(() => provider.status === 'offline', 'offline status');
  doc.getText('t').insert(11, '!'); // edit while disconnected
  await until(() => provider.status === 'synced' && den.connections === 2, 'reconnect');
  await until(() => text(den.doc) === 'hello world!', 'offline edit replayed');
  provider.destroy();
  den.wss.close();
});

test('viewers never send changes', async () => {
  const den = await fakeDen({ canWrite: false });
  den.doc.getText('t').insert(0, 'readonly');
  const doc = new Y.Doc();
  const provider = new CollabProvider(den.url, doc);
  await until(() => text(doc) === 'readonly', 'viewer receives content');
  doc.getText('t').insert(0, 'sneaky ');
  await new Promise((r) => setTimeout(r, 150));
  assert.equal(den.received, 0);
  assert.equal(text(den.doc), 'readonly');
  provider.destroy();
  den.wss.close();
});

test('denied and reset closes are terminal; an incompatible schema stops without retry', async () => {
  for (const [options, expected] of [
    [{ closeWith: 4401 }, 'denied'],
    [{ closeWith: 4409 }, 'reset'],
    [{ schemaVersion: SCHEMA_VERSION + 1 }, 'incompatible'],
  ]) {
    const den = await fakeDen(options);
    const provider = new CollabProvider(den.url, new Y.Doc(), { backoff: [20, 40] });
    await until(() => provider.status === expected, expected);
    await new Promise((r) => setTimeout(r, 150));
    assert.equal(den.connections, 1, `${expected} must not retry`);
    provider.destroy();
    den.wss.close();
  }
});
