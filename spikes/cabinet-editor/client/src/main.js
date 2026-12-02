import * as Y from 'yjs';
import { WebsocketProvider } from 'y-websocket';
import { IndexeddbPersistence } from 'y-indexeddb';
import { params } from './components.js';
import { editorViewCtx } from '@milkdown/kit/core';
import { createEditor } from './editor.js';

const { room, token } = params;
const doc = new Y.Doc();
// Local replica survives reloads and offline sessions; one store per (room, user).
const persistence = new IndexeddbPersistence(`cabinet-${room}-${token}`, doc);
const wsBase = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`;
const provider = new WebsocketProvider(wsBase, room, doc, { params: { token } });

const status = document.querySelector('cabinet-status');
provider.on('status', (e) => { status.online = e.status === 'connected'; });
provider.on('sync', (s) => { status.synced = s; });
status.addEventListener('toggle-network', () => {
  provider.shouldConnect ? provider.disconnect() : provider.connect();
});

if ('persist' in (navigator.storage ?? {})) navigator.storage.persist();
if ('serviceWorker' in navigator) navigator.serviceWorker.register('/sw.js').catch(() => {});

const editor = await createEditor(document.getElementById('editor'), doc, provider);
// Handle for the driver scripts and the browser checks.
const view = editor.action((ctx) => ctx.get(editorViewCtx));
window.__spike = { doc, provider, persistence, editor, view, Y };
