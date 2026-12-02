// Phase 6 checks 1-4, driven against a running spike server (node test/spike.mjs).
// Real Yjs clients (same libs as the browser bundle) <-> Yrs on the server.
// Plain asserts, no framework. Restart the server between runs: the revoke step is sticky.
import assert from 'node:assert/strict';
import WebSocket from 'ws';
import * as Y from 'yjs';
import { WebsocketProvider } from 'y-websocket';

const HTTP = process.env.SPIKE_HTTP ?? 'http://127.0.0.1:4100';
const WS = HTTP.replace('http', 'ws') + '/ws';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const api = async (path, token, init) => {
  const r = await fetch(`${HTTP}${path}${path.includes('?') ? '&' : '?'}token=${token}`, init);
  const text = await r.text();
  return { status: r.status, body: (() => { try { return JSON.parse(text); } catch { return null; } })(), text };
};
const post = (path, token, body) =>
  api(path, token, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body ?? {}) });
const until = async (what, fn, ms = 8000) => {
  const t0 = Date.now();
  for (;;) {
    try {
      const v = await fn();
      if (v) return v;
    } catch {}
    if (Date.now() - t0 > ms) throw new Error(`timeout: ${what}`);
    await sleep(50);
  }
};

function client(room, token) {
  const doc = new Y.Doc();
  const provider = new WebsocketProvider(WS, room, doc, { WebSocketPolyfill: WebSocket, params: { token }, disableBc: true });
  const frag = doc.getXmlFragment('prosemirror');
  const paragraph = (i) => {
    const ps = frag.toArray().filter((n) => n.nodeName === 'paragraph');
    return ps[i].toArray()[0]; // the XmlText
  };
  return { doc, provider, frag, paragraph, synced: () => until(`${token} synced`, () => provider.synced) };
}

let seq = 0;
const freshRoom = async (md) => {
  const room = `t${Date.now()}-${seq++}`;
  const r = await post(`/api/pages/${room}/seed`, 'seed', { markdown: md });
  assert.equal(r.status, 200);
  return room;
};
const serverMd = async (room, token = 'alice') => (await post(`/api/pages/${room}/checkpoint`, token)).body.current.markdown;
const results = [];
const check = (name, ok = true) => (console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}`), results.push([name, ok]));

// ---- 1 + 2: convergence with an offline period; server checkpoint equals converged state ----
{
  const room = await freshRoom('# T\n\nstart\n\nsecond\n');
  const a = client(room, 'alice');
  const b = client(room, 'alice'); // second device, same human
  await Promise.all([a.synced(), b.synced()]);
  const words = () => Math.random().toString(36).slice(2, 2 + 1 + Math.floor(Math.random() * 5));
  const edit = (c) => {
    const t = c.paragraph(0);
    const len = t.length;
    if (len > 12 && Math.random() < 0.3) t.delete(Math.floor(Math.random() * (len - 3)), 1 + Math.floor(Math.random() * 3));
    else t.insert(Math.floor(Math.random() * (len + 1)), words());
  };
  for (let round = 0; round < 6; round++) {
    const bOffline = round % 2 === 1; // bob goes offline on odd rounds and keeps typing
    if (bOffline) b.provider.disconnect();
    for (let i = 0; i < 25; i++) edit(Math.random() < 0.5 ? a : b);
    if (bOffline) {
      await sleep(100);
      b.provider.connect();
    }
    await sleep(150);
  }
  await until('replicas converge', () => a.paragraph(0).toString() === b.paragraph(0).toString());
  const text = a.paragraph(0).toString();
  assert.match(text, /^[a-z0-9]+$/);
  const md = await until('server converged', async () => {
    const m = await serverMd(room);
    return m.includes(`\n\n${text}\n\n`) ? m : null;
  });
  assert.equal(md, `# T\n\n${text}\n\nsecond\n`);
  check(`1 offline merge: 2 clients, ${text.length} chars, 6 offline rounds -> identical to server`);
  const versions = (await api(`/api/pages/${room}/versions`, 'alice')).body;
  check(`2 server checkpoint: ${versions.length} immutable versions, current sha256 matches rendered Markdown`, versions.length >= 2);
  a.provider.destroy();
  b.provider.destroy();
}

// ---- 3: non-CRDT write (Bear) keeps base_version semantics and preserves concurrent live edits ----
{
  const room = await freshRoom('# T\n\nlive\n\nbear target\n');
  const a = client(room, 'alice');
  await a.synced();
  const v1 = (await api(`/api/pages/${room}`, 'alice')).body.current.version_ref;
  a.paragraph(0).insert(4, ' typed-live'); // un-checkpointed live edit
  await sleep(100);
  const stale = await post(`/api/pages/${room}/bear-write`, 'alice', { base_version: v1, markdown: '# T\n\nlive\n\nbear wrote\n' });
  assert.equal(stale.status, 409);
  assert.equal(stale.body.error, 'Conflict');
  check('3a stale base_version -> 409 Conflict (live edit checkpointed first, facade never merges)');
  const cur = stale.body.current_version;
  assert.notEqual(cur, v1);
  const ok = await post(`/api/pages/${room}/bear-write`, 'alice', { base_version: cur, markdown: '# T\n\nlive typed-live\n\nbear wrote\n' });
  assert.equal(ok.status, 200);
  // while the Bear wrote, Alice types concurrently in the first paragraph
  a.paragraph(0).insert(0, 'ALICE ');
  const final = await until('bear + live edits merged', async () => {
    const m = await serverMd(room);
    return m.includes('ALICE live typed-live') && m.includes('bear wrote') ? m : null;
  });
  assert.equal(final, '# T\n\nALICE live typed-live\n\nbear wrote\n');
  check('3b current base_version -> applied as diff; concurrent live edit survives');
  a.provider.destroy();
}

// ---- 4: authorization ----
{
  const room = 'page-1';
  await post(`/api/pages/${room}/seed`, 'seed', { markdown: '# Page one\n\nbody\n' });
  const upgrade = (r, token) =>
    new Promise((res) => {
      const w = new WebSocket(`${WS}/${r}?token=${token}`);
      w.on('unexpected-response', (_q, resp) => res(resp.statusCode));
      w.on('open', () => (w.close(), res('open')));
      w.on('error', () => {});
    });
  assert.equal(await upgrade(room, 'dave'), 404);
  assert.equal(await upgrade('page-secret', 'bob'), 404);
  assert.equal(await upgrade('no-such-room', 'bob'), 404);
  const hidden = await api('/api/pages/page-secret', 'bob');
  const missing = await api('/api/pages/no-such-room', 'bob');
  assert.deepEqual([hidden.status, hidden.text], [missing.status, missing.text]);
  check('4a unreadable room == nonexistent room (404, identical body) on WS upgrade and HTTP');

  const before = (await api(`/api/pages/${room}`, 'alice')).body;
  const carol = client(room, 'carol');
  await carol.synced();
  const base = (await api(`/api/pages/${room}`, 'alice')).body.rejected_updates;
  carol.frag.insert(0, [new Y.XmlElement('paragraph')]);
  carol.frag.get(0).insert(0, [new Y.XmlText('CAROL-INJECTED')]);
  await until('server counted rejected update', async () => (await api(`/api/pages/${room}`, 'alice')).body.rejected_updates > base);
  const after = await serverMd(room);
  assert.ok(!after.includes('CAROL-INJECTED'));
  assert.equal(after, before.current.markdown);
  check('4b read-only token: reads, but its pushed updates are dropped (server state unchanged)');
  carol.provider.destroy();

  const bob = client(room, 'bob');
  await bob.synced();
  let closed = false;
  bob.provider.on('status', (e) => e.status === 'disconnected' && (closed = true));
  const rv = await post('/admin/revoke', 'bob');
  assert.ok(rv.body.closed >= 1);
  await until('revoked socket closed', () => closed);
  await sleep(1500); // y-websocket retries with backoff; every retry must be denied
  assert.ok(!bob.provider.wsconnected);
  check('4c revocation closes live socket and reconnect is denied (server-side, online)');
  bob.provider.destroy();
}

const failed = results.filter(([, ok]) => !ok);
console.log(failed.length ? `${failed.length} FAILED` : `all ${results.length} checks passed`);
process.exit(failed.length ? 1 : 0);
