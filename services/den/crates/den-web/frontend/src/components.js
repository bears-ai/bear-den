// Lit chrome: sync status + save, table of contents, Mermaid block rendering.
import { LitElement, html } from 'lit';

const LABELS = {
  connecting: 'Connecting…',
  synced: 'Synced',
  offline: 'Offline — your changes are kept here and sync when you reconnect',
  denied: 'You no longer have access to this page',
  reset: 'This page was reset on the server — reloading',
  incompatible: 'This editor is out of date — reload the page',
};

export class CabinetStatus extends LitElement {
  static properties = { provider: { attribute: false }, status: { state: true }, note: { state: true } };
  createRenderRoot() { return this; } // light DOM: the page's CSS applies
  constructor() { super(); this.status = 'connecting'; this.note = ''; }
  updated(changed) {
    if (!changed.has('provider') || !this.provider) return;
    this.status = this.provider.status;
    this.provider.addEventListener('status', (e) => { this.status = e.detail; });
  }
  async save() {
    this.note = 'Saving…';
    const version = await this.provider.save();
    this.note = version ? 'Saved as a new revision.' : 'Nothing new to save.';
  }
  render() {
    return html`<p role="status" aria-live="polite">${LABELS[this.status]}
      <button type="button" ?disabled=${this.status !== 'synced'} @click=${this.save}>Save revision now</button>
      ${this.note}</p>`;
  }
}

export class CabinetToc extends LitElement {
  static properties = { headings: { state: true } };
  createRenderRoot() { return this; }
  constructor() { super(); this.headings = []; }
  render() {
    return html`<nav aria-label="Contents"><h2>Contents</h2>${this.headings.length
      ? html`<ul>${this.headings.map((h) => html`<li style="padding-left:${(h.level - 1) * 0.8}rem">${h.text}</li>`)}</ul>`
      : html`<em>No headings</em>`}</nav>`;
  }
}

let seq = 0;
let mermaidReady;
export class CabinetMermaid extends LitElement {
  static properties = { source: {}, svg: { state: true }, error: { state: true } };
  createRenderRoot() { return this; }
  async updated(changed) {
    if (!changed.has('source')) return;
    try {
      // Lazy chunk: only pages with a diagram pay for Mermaid. `strict` strips scripts from SVG.
      mermaidReady ??= import('mermaid').then((m) => {
        m.default.initialize({ startOnLoad: false, securityLevel: 'strict' });
        return m.default;
      });
      const { svg } = await (await mermaidReady).render(`mm-${seq++}`, this.source);
      this.svg = svg;
      this.error = '';
    } catch (e) { this.svg = ''; this.error = String(e.message ?? e).slice(0, 120); }
  }
  render() {
    return this.error
      ? html`<small class="mermaid-error">Diagram: ${this.error}</small>`
      : html`<div class="mermaid-out" .innerHTML=${this.svg ?? ''}></div>`;
  }
}

customElements.define('cabinet-status', CabinetStatus);
customElements.define('cabinet-toc', CabinetToc);
customElements.define('cabinet-mermaid', CabinetMermaid);
