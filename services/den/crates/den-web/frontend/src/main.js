// Mounts the live editor on the Cabinet edit page. Any failure leaves the classic form visible.
import * as Y from 'yjs';
import { editorViewCtx } from '@milkdown/kit/core';
import './components.js';
import { createEditor } from './editor.js';
import { CollabProvider } from './provider.js';

const root = document.getElementById('cabinet-collab');
if (root) {
  const url = `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/cabinet/${root.dataset.cabinetRef}/collab`;
  const doc = new Y.Doc();
  const provider = new CollabProvider(url, doc);
  try {
    const editor = await createEditor(document.getElementById('cabinet-collab-editor'), doc, provider);
    root.querySelector('cabinet-status').provider = provider;
    provider.addEventListener('hello', (e) => {
      const view = editor.action((ctx) => ctx.get(editorViewCtx));
      view.setProps({ editable: () => e.detail.canWrite });
    });
    // The server reset the document (erasure): reload for a fresh replica and a fresh Hello.
    provider.addEventListener('status', (e) => { if (e.detail === 'reset') location.reload(); });
    addEventListener('online', () => provider.reconnectNow());
    document.getElementById('classic-edit')?.setAttribute('hidden', '');
    root.hidden = false;
  } catch (error) {
    provider.destroy();
    console.error('Live editor unavailable; using the classic form.', error);
  }
}
