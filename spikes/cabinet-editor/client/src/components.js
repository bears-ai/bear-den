// Lit components: status bar, table of contents, roll-up table, Mermaid block.
import { LitElement, html } from 'lit';

const p = new URLSearchParams(location.search);
export const params = { room: p.get('room') ?? 'page-1', token: p.get('token') ?? 'alice' };
const q = `token=${encodeURIComponent(params.token)}`;

export class CabinetStatus extends LitElement {
  static properties = { online: { state: true }, synced: { state: true }, info: { state: true }, note: { state: true } };
  createRenderRoot() { return this; } // light DOM keeps the page CSS simple
  constructor() { super(); this.online = false; this.synced = false; this.info = null; this.note = ''; }
  connectedCallback() {
    super.connectedCallback();
    this.timer = setInterval(() => this.poll(), 1500);
  }
  disconnectedCallback() { clearInterval(this.timer); super.disconnectedCallback(); }
  async poll() {
    try {
      const r = await fetch(`/api/pages/${params.room}?${q}`);
      this.info = r.ok ? await r.json() : { error: r.status };
    } catch { this.info = null; }
  }
  toggle() { this.dispatchEvent(new CustomEvent('toggle-network', { bubbles: true })); }
  async checkpoint() {
    const r = await fetch(`/api/pages/${params.room}/checkpoint?${q}`, { method: 'POST' });
    this.note = r.ok ? 'checkpoint requested' : `checkpoint refused (${r.status})`;
    this.poll();
  }
  render() {
    const v = this.info?.current;
    return html`<strong>${params.room}</strong> as <em>${params.token}</em> ·
      sync: ${this.online ? (this.synced ? 'synced' : 'connecting') : 'offline'} ·
      server version: ${v ? `r${v.revision} ${v.content_sha256.slice(0, 8)}` : 'none'}
      ${this.info?.live_dirty ? '(live edits pending)' : ''}
      ${this.info?.rejected_updates ? `· rejected updates: ${this.info.rejected_updates}` : ''}
      <button @click=${this.toggle}>${this.online ? 'Go offline' : 'Go online'}</button>
      <button @click=${this.checkpoint}>Checkpoint</button> ${this.note}`;
  }
}

export class CabinetToc extends LitElement {
  static properties = { headings: { state: true } };
  createRenderRoot() { return this; }
  constructor() { super(); this.headings = []; }
  render() {
    return html`<h4>Contents</h4>${this.headings.length
      ? html`<ul style="list-style:none;padding-left:0">${this.headings.map(
          (h) => html`<li style="padding-left:${(h.level - 1) * 0.8}rem">${h.text}</li>`,
        )}</ul>`
      : html`<em>no headings</em>`}`;
  }
}

export class CabinetRollup extends LitElement {
  static properties = { rows: { state: true } };
  createRenderRoot() { return this; }
  constructor() { super(); this.rows = []; }
  async connectedCallback() {
    super.connectedCallback();
    try { this.rows = await (await fetch(`/api/rollup?${q}`)).json(); } catch { this.rows = []; }
  }
  render() {
    return html`<h4>Roll-up (access filtered)</h4><table><thead><tr><th>Page</th><th>Status</th><th>Owner</th></tr></thead>
      <tbody>${this.rows.map((r) => html`<tr><td>${r.title}</td><td>${r.status}</td><td>${r.owner}</td></tr>`)}</tbody></table>`;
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
      mermaidReady ??= import('mermaid').then((m) => {
        m.default.initialize({ startOnLoad: false, securityLevel: 'strict' });
        return m.default;
      });
      const mermaid = await mermaidReady;
      const { svg } = await mermaid.render(`mm-${seq++}`, this.source);
      this.svg = svg; this.error = '';
    } catch (e) { this.svg = ''; this.error = String(e.message ?? e).slice(0, 120); }
  }
  render() {
    return this.error ? html`<small style="color:#a33">Mermaid: ${this.error}</small>` : html`<div class="mermaid-out" .innerHTML=${this.svg ?? ''}></div>`;
  }
}

customElements.define('cabinet-status', CabinetStatus);
customElements.define('cabinet-toc', CabinetToc);
customElements.define('cabinet-rollup', CabinetRollup);
customElements.define('cabinet-mermaid', CabinetMermaid);
