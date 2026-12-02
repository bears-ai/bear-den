# Cabinet editor spike (ADR-0057, Phase 6)

Throwaway evidence for [ADR-0057](../../docs/decisions/adr-0057-cabinet-collaborative-editing-yjs-milkdown.md). Deliberately outside the Den Cargo workspace, Compose and SQLx; in-memory only, static test tokens. Do not promote any of this without a plan.

- `server/` — Rust (axum + Yrs): Yjs sync endpoint, Markdown ↔ Yjs mapper (`pulldown-cmark`), checkpoints, Bear-style `base_version` writes, token auth/revocation.
- `client/` — Milkdown + Yjs + y-indexeddb + Lit chrome (TOC, roll-up mock, Mermaid), esbuild bundle, service worker.

## Run

```bash
cd client && npm ci && node build.mjs          # -> client/dist
cd ../server && cargo run                       # http://127.0.0.1:4100  (ADDR, CLIENT_DIST override)
curl -X POST 'http://127.0.0.1:4100/api/pages/page-1/seed?token=seed' \
  -H 'content-type: application/json' -d '{"markdown":"# Hello\n\nEdit me."}'
open 'http://127.0.0.1:4100/?room=page-1&token=alice'
```

Tokens: `alice` read/write everywhere; `bob`, `bear` read/write `page-1` only; `carol` read-only `page-1`; `seed` seeds rooms; anything else is denied (404). Test device: serve over HTTPS (service workers need it off localhost).

## Checks

```bash
cd server && cargo test                         # mapper: corpus round trip, Bear write, retention
cd client && node test/spike.mjs                # needs a *fresh* server (revoke step is sticky)
cd client && node scripts/report.mjs            # bundle size, React absence, JS + Rust licenses
```

## Results (2026-12-01, desktop Chrome + Node; no phone yet)

| # | Check | Result |
|---|-------|--------|
| 1 | Offline merge | **Pass** (scripted): two Yjs clients, 6 offline/online rounds of randomized edits/deletes, 6/6 fresh-server runs converge and equal the server's Markdown. **Pass** (browser): edit made with the server down, after a reload from the service worker + IndexedDB, synced automatically when the server returned. Phone-PWA variant not run. |
| 2 | Server checkpoint | **Pass** with caveats. Real Milkdown/y-prosemirror documents (headings, marks, link, code, lists, task items, table, Mermaid fence) serialize correctly in Rust; idle checkpoint creates immutable versions with sha256. Corpus: 266/271 repo docs semantically identical after Markdown→Yjs→Markdown, 271/271 reach a stable canonical form on the second pass. Known ceilings: raw inline HTML (kept as text, warned), mark nesting order, YAML front matter. Unsupported nodes are listed, never silently dropped. |
| 3 | Non-CRDT writes | **Pass**: stale `base_version` → 409 `Conflict` (live edits checkpointed first); valid write is applied as a block-level diff and a concurrent live edit in another block survives. Diff granularity is whole blocks: two writers editing the *same* block are last-write-wins. |
| 4 | Authorization | **Pass** (server-side, online): unreadable room is 404 with a body identical to a nonexistent room, on WS upgrade and HTTP; read-only connections' updates are dropped; revocation closes the socket and denies reconnect. Offline copies cannot be recalled (documented in ADR). |
| 5 | Mermaid blocks | **Pass** for the spike: render from fenced `mermaid` code, cached offline, round trips as a fence. Excalidraw deferred. |
| 6 | Mobile | **Partial**: 390 px viewport layout stacks and is usable. iOS/Android typing, IME, keyboard and the 7-day eviction check **not run** — needs a real device and an HTTPS tunnel. |
| 7 | Bundle | Initial JS 204 KiB gzip (944 KiB raw); full offline precache 112 files / 1.15 MiB gzip JS (5.1 MiB dist) with all Mermaid diagram types. React/Preact absent. Mid-range-phone timings **not run**. |
| 8 | Retention | **Mechanism shown**: deleted text is recoverable from the stored update log and absent from a compacted snapshot. A compaction/purge policy is still undesigned. |
| 9 | Licensing | **Pass**: 149 shipped JS packages — MIT/ISC/BSD-3 plus dompurify (MPL-2.0 OR Apache-2.0, Apache elected); Rust tree has no copyleft-only licenses. Mermaid **12.4 pulls in elkjs (EPL-2.0 OR GPL-3.0)** as its flowchart renderer and fails this check; **Mermaid 11.17 has no such dependency** and is pinned. |
| 10 | Lit features | **Pass**: Lit TOC from headings; access-filtered roll-up mock (admin vs. scoped viewer). Roll-up is fetched once, not live. |

## Findings worth carrying forward

- A service worker that is cache-first must version its cache per build, or an updated bundle is invisibly shadowed (hit during this spike).
- A server that loses its state is repopulated by any client that holds the full history (observed accidentally); the reverse hazard — a stale offline client resurrecting content a user deliberately purged — needs a purge/epoch design before erasure promises are made.
- Yjs checkpoints work from Milkdown's schema but couple the server mapper to the client's node/attr names; a schema-version field on the document is advisable.
- Mermaid renders SVG with `securityLevel: 'strict'`; production still needs a Content-Security-Policy review.
