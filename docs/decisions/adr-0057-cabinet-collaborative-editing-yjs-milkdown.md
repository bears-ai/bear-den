# ADR-0057: Cabinet collaborative editing — Yjs merge with a Milkdown/Lit client

**Status:** Accepted 2026-12-02 as intent — implementation has started under [Phase 7](../roadmap/CABINET_IMPLEMENTATION_PLAN.md#phase-7--collaborative-editing-implementation); nothing here is deployed behavior until the plan's exit criteria are met. Basis: the [Phase 6 spike](../roadmap/CABINET_IMPLEMENTATION_PLAN.md#phase-6--collaborative-editing-spike-proposed), whose required checks passed on desktop. The owner waived the real-device gate: phone behavior is tested informally and does not block development.
**Date:** 2026-12-01 (accepted 2026-12-02)
**Topic:** [Cabinet guide](../guides/cabinet.md)
**Amends (when shipped):** [Cabinet contract](../architecture/cabinet-contract.md) — the "facade never merges" rule for human body edits, and the stale-base `Conflict` as the only concurrent-edit mechanism
**Related:** [ADR-0004: Artifacts, Garage, and Cabinet separation](adr-0004-artifacts-garage.md), [Cabinet implementation plan](../roadmap/CABINET_IMPLEMENTATION_PLAN.md)

## Context

Cabinet today stores each page as immutable Markdown versions in Den Postgres behind a Den facade. A write carries `base_version`; if it is stale the facade returns a structured `Conflict` and **never merges**. The web UI is server-rendered MiniJinja with a plain Markdown textarea, and there is no JavaScript build toolchain in the repository.

That model is correct for Bears and for people on one fresh connection. It does not serve the goals now set for Cabinet's human surface:

- people edit the same page from different devices, including a phone that is offline, and expect the edits to combine rather than one being rejected;
- full mobile functionality without authoring native apps;
- Excalidraw and Mermaid blocks, a table of contents, and structured fields on a page that roll up into a table on a parent page;
- a browser-native rendering stack — Lit rather than React is strongly preferred;
- no dependency on a product whose SSO or server components are licensed in a way we cannot ship.

### Alternatives examined (2026-11)

| Candidate | Finding | Evidence level |
|---|---|---|
| Wiki.js 3.6.1 as Cabinet | REST save without a base version is last-write-wins (a stale save silently overwrote another user's). MCP `update_page` refuses a stale `baseVersionId` and refuses while a human has the page open (pessimistic lock, not a merge). Offline phone editing, subtree permissions and Den OIDC (Den has no discovery/`id_token`/groups) untested. | Local spike run against a disposable instance |
| Docmost | CRDT, but SSO/API are listed as enterprise features; the user ruled out a separate auth system | Vendor docs |
| AFFiNE | Yjs/CRDT and per-document access, but the server is source-available (EE license), free self-host is limited to 10 seats, no SAML/SCIM, MCP write tools are canary only | Vendor docs |
| Anytype | CRDT/E2EE, but access is space-wide only, the local API lives in the desktop app, clients are source-available, heavy self-host stack | Vendor docs |
| Obsidian LiveSync / Logseq | Poor fit as a server-owned store with policy | Earlier analysis in this thread |

Only the Wiki.js row was tested. The others are desk research from vendor documentation and should be treated as unverified.

None of these can sit behind Den's gate, and several carry licensing that conflicts with the goal above. Cabinet already has Den-owned identity, per-actor scope, subtree policy, silent denial, immutable versions and attachments; those are the parts every candidate lacks.

## Decision

1. **Cabinet remains a bespoke Den service.** No wiki product becomes Cabinet or sits in front of it. Den owns identity, authorization and storage. This confirms the existing plan decision that no provider is Cabinet itself.
2. **Concurrent and offline edits to a page body merge with Yjs.** The browser uses Yjs (MIT); Den uses Yrs (MIT, Rust). Merging is automatic for human editing sessions.
3. **Client stack, selected for the spike** (each choice stays provisional until the spike passes):
   - **Editor:** Milkdown core (MIT; ProseMirror + remark) with its Yjs collaboration plugin. Toolbar, slash menu and node views are our own Lit components. Milkdown's Crepe UI is not assumed; whether it pulls in a non-Lit UI framework is unchecked.
   - **Mermaid:** the `mermaid` library (MIT) rendered inside a Lit node view, lazy-loaded and cached for offline.
   - **Excalidraw: deferred (2026-12-01).** Not in the spike. When it is taken up, `@excalidraw/excalidraw` is React-only and would be accepted only as an **isolated React island** inside a custom element, loaded when a drawing is opened. That would be the single exception to the Lit preference, and React must not appear elsewhere in the bundle. A separate plan decides it.
   - **Table of contents:** derived from heading nodes in a small Lit component; no library.
   - **Roll-up tables:** queried in Den (so each viewer's access applies) and rendered by a Lit table component. Property storage and roll-up semantics are designed separately; this ADR requires only that properties can live in the same Yjs document and be projected at checkpoint.
   - **Offline:** `y-indexeddb` plus a service worker, with the app installed to the home screen and `navigator.storage.persist()` requested. Safari deletes script-writable storage after seven days of non-use in a normal tab, so the server must always be able to restore a client's state.
4. **Den hosts the Yjs sync endpoint.** Authorization happens at connection and on every update: a connection that is not readable gets the same silent denial as a read, and a connection without write authority cannot send updates. No third-party sync server with its own auth is placed in the path.
5. **Single owner for page body (to be validated by the spike):**
   - The page's Yjs document, persisted as an update log in Postgres, is the only writable source of the *live body*. It must never be rebuilt from Markdown, because that discards the identities offline clients rely on to merge.
   - `cabinet_version` rows stay immutable and remain the only citation and history unit. Each is a **checkpoint derived by Den** from the Yjs state: Markdown computed server-side, `content_sha256`, and the state vector at that point. Clients never supply version content. `current_version` points at the latest checkpoint.
   - Checkpoints are taken on quiescence, on explicit save, on a time bound, and before any non-CRDT write. Thresholds are decided in the spike.
   - Restoring an old revision is a new Yjs transaction that replaces the body; history is never rewritten.
6. **Bears, MCP and the no-JavaScript form keep `base_version` semantics.** They do not merge. Before applying a non-CRDT write, Den checkpoints live edits; if that produces a version newer than the caller's `base_version`, the write fails with `Conflict`. A successful write is applied as a diff transaction to the Yjs document so it appears in open editors, then checkpointed. This requires a Markdown ↔ Yjs mapping in Den, which does not exist today.
7. **The server-rendered textarea remains** as the no-JavaScript and Bear-equivalent path until the new editor is accepted.

### Not decided here

Property field types and roll-up semantics; the Excalidraw client choice and its Markdown representation (fenced JSON versus an attachment artifact reference), deferred with Excalidraw itself; whether Excalidraw elements merge per element; Bear presence or cursors in live sessions; the server-side mapper's implementation language and crate choice.

## Consequences

**Contract and documentation.** If accepted, the contract's `cabinet_update_item` description, invariants 3–4 and the stale-base guarantee need an amendment: human body edits merge; `current_version` advances at checkpoints; non-CRDT writes still get `Conflict`. The guide's statement that "nothing is ever merged silently" would be rewritten when the feature ships, not before.

**Single source of truth.** The Yjs document is canonical for the live body and versions are derived, which reverses today's ownership. The spike must prove the checkpoint relationship cannot drift (a version's Markdown and hash always match the Yjs state at its recorded vector).

**Access revocation is weaker offline.** Invariant 6 (authorization evaluated on every operation, never cached) cannot hold for a replica already on a device. Revocation can stop further sync and force a purge request on the next connection, but it cannot recall data already downloaded. This must be stated in the guide before release.

**Retention and erasure.** A Yjs update log can retain text a user later deleted. Hard purge and any erasure promise need a compaction/rewrite procedure, and the spike must measure what is recoverable from stored updates.

**New build toolchain.** The repository has no npm tooling; Den's assets are embedded vanilla JS. A bundler and lockfile are new dependencies of the web build, to be kept out of the Rust workspace's dependency graph and reviewed per the dependency-hygiene rules. Production integration follows the spike, not the other way around. Compose changes require explicit approval.

**Licensing.** Yjs, Yrs, Milkdown, Mermaid and Excalidraw are MIT; BlockNote is MPL-2.0 with GPL/commercial extras; tldraw requires a production license key and is excluded. Yjs asks commercial users to sponsor it, which is a social expectation, not a license term. Every shipped package, including transitive ones, is license-checked as a spike exit criterion.

**Alternatives kept in reserve.** BlockSuite (MPL-2.0, Lit-native, Yjs, includes a database block and canvas) remains the fallback if the Milkdown route cannot meet mobile or mapping requirements; its own block model and unverified maintenance make it a second choice.

## Acceptance

Move to `Accepted` only when the spike's exit criteria in the [Cabinet plan](../roadmap/CABINET_IMPLEMENTATION_PLAN.md#phase-6--collaborative-editing-spike-proposed) are met or this ADR records which decision changed and why. `Accepted` will record intent, not implementation.

### Spike evidence (2026-12-01, desktop only)

The throwaway spike in [`spikes/cabinet-editor`](../../spikes/cabinet-editor/README.md) exercised the Phase 6 checks against Yrs on the server and Milkdown/y-prosemirror in Chrome. Details and caveats are in its README; the summary is:

- **Required checks 1–4 and 9 pass in spike form.** Randomized two-client convergence with offline periods, a browser edit made with the server down that synced on return, deterministic Markdown checkpoints from real Milkdown documents, stale-base `Conflict` with block-diff Bear writes that preserve concurrent live edits, silent denial, read-only enforcement and mid-session revocation, and a permissive licence tree.
- **Not yet shown:** the installed-phone leg of check 1 and all of check 6 (iOS/Android typing, IME, keyboard, seven-day eviction); mid-range-phone timings for check 7; a purge/compaction policy for check 8.
- **Findings that change the proposal:** Mermaid must stay on 11.x because 12.4 ships `elkjs` (EPL-2.0 OR GPL-3.0); block-level Bear-write diffs make two writers editing the same block last-write-wins; the server mapper is coupled to Milkdown's node/attribute names, so documents need a schema version; a stale offline client can resurrect content a server purged, so any erasure promise needs an epoch/purge design.

**Decision (2026-12-02):** accepted without a formal real-device pass. Checks 1 (phone leg) and 6 become informal owner testing; defects found that way are tracked in Phase 7 and do not gate it. The findings above are binding inputs to the production design, not open questions.
