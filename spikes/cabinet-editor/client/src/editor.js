// Milkdown core (headless) + Yjs collaboration; our own Lit node chrome.
import { Editor, rootCtx } from '@milkdown/kit/core';
import { commonmark } from '@milkdown/kit/preset/commonmark';
import { gfm } from '@milkdown/kit/preset/gfm';
import { $prose } from '@milkdown/kit/utils';
import { Plugin, PluginKey } from '@milkdown/kit/prose/state';
import { Decoration, DecorationSet } from '@milkdown/kit/prose/view';
import { collab, collabServiceCtx } from '@milkdown/plugin-collab';

// Mermaid: a code block with language "mermaid" stays editable text (and round-trips as a fence);
// a Lit element renders the diagram beneath it.
const mermaidPlugin = $prose(
  () =>
    new Plugin({
      key: new PluginKey('cabinet-mermaid'),
      props: {
        decorations(state) {
          const decos = [];
          state.doc.descendants((node, pos) => {
            if (node.type.name === 'code_block' && node.attrs.language === 'mermaid') {
              const source = node.textContent;
              decos.push(
                Decoration.widget(
                  pos + node.nodeSize,
                  () => Object.assign(document.createElement('cabinet-mermaid'), { source }),
                  { side: -1, key: `mm-${pos}-${source}` },
                ),
              );
            }
            return true;
          });
          return DecorationSet.create(state.doc, decos);
        },
      },
    }),
);

// Table of contents is derived from heading nodes; no library.
const tocPlugin = $prose(
  () =>
    new Plugin({
      key: new PluginKey('cabinet-toc'),
      view: (view) => {
        const push = (v) => {
          const headings = [];
          v.state.doc.descendants((n) => {
            if (n.type.name === 'heading') headings.push({ level: n.attrs.level, text: n.textContent });
          });
          const toc = document.querySelector('cabinet-toc');
          if (toc) toc.headings = headings;
        };
        push(view);
        return { update: push };
      },
    }),
);

export async function createEditor(root, doc, provider) {
  const editor = await Editor.make()
    .config((ctx) => ctx.set(rootCtx, root))
    .use(commonmark)
    .use(gfm)
    .use(collab)
    .use(mermaidPlugin)
    .use(tocPlugin)
    .create();
  editor.action((ctx) => {
    ctx.get(collabServiceCtx).bindDoc(doc).setAwareness(provider.awareness).connect();
  });
  return editor;
}
