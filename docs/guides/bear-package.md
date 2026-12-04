# Bear package format (portability)

How to **export**, **transport**, and **import** a Bear's **cognition and configuration** without dragging Den control-plane state along. A portable package is what you move when cloning a Bear to another host, backing up durable knowledge, or sharing an approved skill/policy bundle — not a full Den snapshot.

**Related:** [ADR-0031 — SQLite-first canonical store](../decisions/adr-0031-sqlite-first-canonical-store-for-bear-agent-memory-and-tasks.md), [`den-runtime.md`](../architecture/den-runtime.md) (storage boundary), [`memory-model.md`](../architecture/memory-model.md), [`bear-memory.md`](bear-memory.md), [`work-surfaces-and-conversations.md`](work-surfaces-and-conversations.md)

## Current browser bundle (version 7; branch implementation)

The implemented `.bear` ZIP contains `bear.yaml` and `memory.sqlite`, not the fuller target layout below. **Current exports use version 7** (`BEAR_BUNDLE_VERSION = 7`); the reader accepts **versions 1–7** (`1..=7`) and rejects unsupported/future versions. **V7 requires the generic-read guard for dependency-marked derived notes. V6 understands erasure but can rebuild a view without this guard, so v6 and older readers must reject v7.** Historically, v4 introduced permanent-classification/generic-read protection for canonical personal bodies, v5 added typed direct-owner request provenance and revision-aware consent, and v6 added the erasure ledger, erased-body handling and retained-source guards. **Upgrade destination Den to a v7-capable build before moving a v7 bundle. Never lower the manifest version or strip provenance, dependency declarations, consent revisions, publication classification, erasure/retraction history or audiences to force an import.**

**2026-11-13 status:** the v7 bundle version and default-off preferred-name recall integration pass build/regression checks, including the v7 bundle-I/O, v1–v6 reader, import-schema and reconnection tests. Release/deployed and live two-host acceptance are pending. Earlier passing v4/v5/v6 checkpoints below do not validate v7. See the [maintained topic](../topics/bear-memory-hats.md#preferred-name-recall-integration-default-off).

Version 3 introduced named model configurations (model handle and optional reasoning effort), the Bear default configuration reference and optional hat configuration references. Import validates every model/effort against the destination catalog before Bear creation, remints configuration IDs and remaps the references. Invalid choices are rejected rather than silently substituted; blank historical raw defaults mean inheritance. Versions 1–6 remain readable by the current importer. Version 2 introduced hat identity/purpose/directory summaries and IDE preference, secretless resource/web grant **intent**, and approved instruction-only procedure versions with integrity hashes and applicability. Import mints new hat IDs and remaps canonical hat-memory/proposal scope columns, requires audience acknowledgement, restores Work and automatic sharing **off**, and never restores tools, credentials or live surface grants. Procedures are staged disabled for review; inherited entity bindings/handles are quarantined for fresh resolution. An immutable, admin-only reconnection receipt is shown on Backup & move. Invalid setup is compensated by removing the newly created Bear.

**Review-before-import (code/test only, not deployed):** uploading a bundle stages a private copy and creates no Bear. The authenticated review page shows identity, prompts, hats, procedure versions, destination-model compatibility and knowledge audience before a separate consent/confirmation step. It does not inflate or display the full SQLite snapshot; review generic-readable imported memory through the new Bear's web Memory/hat screens before granting members or enabling Work/sharing. Those screens do not reveal personal candidates or classified published facts, even to an admin; Work review rejects protected hat history rather than approving an incomplete filtered review. The copy expires after 15 minutes, belongs to the uploader's exact signed-in session and is atomically consumed once. Cancellation, expiry, replay and hash mismatch cannot create a Bear; compatibility is rechecked on confirmation. Startup/periodic cleanup is bounded and protects active uploads/reads/claims. Creation failures report rollback versus an incomplete/uncertain Bear, preserve any surviving Bear's memory and require a fresh review rather than automatic retry.

**Authenticated-user identity foundation (2026-10-21, code/test only; not deployed):** before any initialization or migration writes, import inspects SQLite read-only and rejects triggers, foreign keys (including cascades), virtual/shadow tables, and views other than exact canonical `memory_links` and `generic_memory_records`. An ordinary table occupying the reserved `generic_memory_records` name is rejected case-insensitively (`COLLATE NOCASE`), including mixed-case spellings. Older bundles missing the view, or carrying the exact v4/v5 or v6 canonical definition, remain accepted read-only; migration installs the v7 view before returning a usable store. Legacy `memory_records` rebuild drops/recreates the dependent view. Custom executable schema is not supported. Imported `authenticated_user_entities` rows retain a quarantined user-identity classification; their persons are demoted, canonical refs cleared, and handles detached atomically. Source-host numeric user IDs never grant destination access, even when an importing account has the same ID. A fresh authenticated destination binding alone does not regain imported personal audiences; the dedicated human review below must explicitly reconnect the selected portable person.

**Portable identity reconnection (2026-10-21, code/storage/HTTP tests verified; live acceptance and broader gates pending, not deployed):** [Phase 6A of the memory plan](../roadmap/USER_ASSOCIATED_BEAR_MEMORY_PLAN.md#phase-6a--portable-identity-reconnection) now provides a dedicated human-only workflow to select imported Alice and connect her unchanged portable person ID to a verified destination Bear member. Imported Bob stays distinct and unmapped until separately authorized. Export records source-qualified username/display labels, account ID, host, source Bear, and exporter association in SQLite `user_identity_origins` before snapshotting; export never allocates a person. Source metadata aids selection but grants no access. Reconnection requires neither an online source Den nor source credentials or transcripts. It is not a model API; generic entity/handle reassignment, merge, and split remain prohibited.

Conversations, Docket work, Cabinet pages, memberships, host credentials, raw secrets and derived indexes remain outside the bundle. Canonical SQLite includes private/source-local memory: this is a private backup, not a shared-knowledge export. Explicit export authority determines which cognition may travel, independently of ordinary per-user recall. A full authorized backup may include Alice and Bob without identifying both as its importer; selectively shared exports and their content policy/filtering are not implemented. Export snapshots current memory; **there is no pre-export curation flush yet**. The rest of this guide describes the fuller portability target, not deployed support for every tier or artifact type.

### Reconnect imported identities

The branch's management flow is **Backup & move → Imported identities**, `/bear/{slug}/portability/identities`:

1. Sign in as a **current verified Bear Admin**. Select the portable person using the source-qualified labels and provenance, then explicitly choose a **current verified member of this Bear** as the destination account. An ordinary member, matching source account ID/name, bundle possession, or historical receipt is not reconnection authority.
2. Prepare and read the separate review, including its audience consequences. Preparing/viewing does not change a mapping or reveal memory content. The review uses actor/session/Bear-bound nonces, expires after 15 minutes, and keeps the typed expected identity/binding snapshot server-side rather than accepting browser-supplied authority or versions.
3. If the destination already has a person, separately acknowledge **parking** it. This works for both fresh auto-created and populated identities and preserves **all records, relations, candidate bodies, and provenance**; Pending personal candidates become Quarantined, not deleted. Exactly one person remains active per Bear/account. Parking is not a merge or automatic joint recall; the parked person's audience closes until it is explicitly reconnected through another review.
4. Confirm the exact mapping. The server rechecks current actor/target eligibility, holding Postgres User/email/Bear locks through the atomic SQLite binding/entity/handle/generation/receipt commit. Selected/displaced source origins and display labels are compared with the server-held snapshot inside that SQLite transaction. Memory records, their lifecycle, IDs, and audience targets are never rewritten. If the review is stale, expired, or already committed, start a fresh review rather than retrying blindly.
5. If the response was lost, refresh the management receipt-history view and current mappings before another decision. Local receipts take recovery priority over source history; imported receipt history is informational, never a destination grant. Optional history-load failures do not block the mapping UI. To correct a mapping, review and confirm its revocation first, then prepare a separate reconnection. Revocation advances the authority generation, so an old context and capture consent stay invalid even if the same Bear/account/person tuple is restored. New capture/approval after reconnection requires fresh explicit consent and current-generation evidence; reconnection does not reactivate unpublished historical candidates. It can restore the same person's same still-active published fact with capture false. Owner reads, retraction and immutable publication-receipt replay do not require capture consent or the original source conversation/account online.

At its initial checkpoint, the reconnection slice added SQLite `user_identity_generations`, `user_identity_origins`, and `user_identity_receipts` alongside existing identity classification, with **no Postgres migration or dependency change and no bundle bump from v3 at that time**. That is historical slice evidence: v4 introduced permanent classification, v5 added direct-owner provenance/consent revisions, v6 added erasure-ledger/body/source protection, and current exports use **v7** for protected derived-note generic reads. Reconnection code/storage/HTTP tests are verified; see the [maintained topic's checkpoint](../topics/bear-memory-hats.md#portable-identity-reconnection-phase-6a) for that milestone's validation. Live acceptance and broader gates remain pending: the earlier v5 owner-workflow production/musl image passed, but **no v6-only production image was built** (the 2026-11-13 isolated v7 image includes erasure). Image/deployment, native-browser, live-provider and actual two-host live acceptance remain pending; no serving-Postgres migration is included. The historical server-only checkpoints below are superseded for human management by the current About-you workflow, not for automatic model recall. The default-off integration adds recall, dependency-marked derivation and send/replay/output guards; their build/regression checks pass, while live end-to-end acceptance remains pending. Reconnection and local erasure alone do not satisfy the plan's exit.

### Personal candidates in private backups

The [Phase 3 foundation](../roadmap/USER_ASSOCIATED_BEAR_MEMORY_PLAN.md#phase-3--personal-fact-candidate-surface) added SQLite `personal_memory_candidates` and `personal_memory_settings`. The [Phase 4A owner-decision backend](../roadmap/USER_ASSOCIATED_BEAR_MEMORY_PLAN.md#phase-4--curation-and-lifecycle), committed as `f64386448`, adds `personal_memory_publications`, `personal_memory_retractions` and canonical `generic_memory_records`, with its narrow code/test and SQLx checkpoint verified. [Phase 4B owner-candidate lifecycle v1](../roadmap/USER_ASSOCIATED_BEAR_MEMORY_PLAN.md#phase-4b--owner-candidate-lifecycle-v1) adds one SQLite table/index, `personal_memory_candidate_reviews`; this owner-review subphase is committed as `3d079b9d`. There is no Cargo/dependency change or Postgres migration. The original publication change bumped exports to **v4**, owner management to **v5**, explicit erasure to **v6**, and the derived-note protection change to **v7**, retaining v1–v6 import compatibility. A full authorized private snapshot carries retained protected candidates/canonical bodies, settings, erasure state and immutable decisions; erased bodies stay absent while their IDs/classification survive. It is **not** a safely shareable export. The [owner-management checkpoint](../roadmap/USER_ASSOCIATED_BEAR_MEMORY_PLAN.md#owner-preferred-name-management-checkpoint) now supplies member-only human intake/approval/review/correction/retraction/opt-out. No personal-memory candidate/approval model tool or autonomous Curate approval is enabled. Runtime preferred-name projection is now wired behind `PERSONAL_MEMORY_RECALL_ENABLED=false` by default, not accepted for release/deployment yet.

A published preferred name's **full canonical body** is just the validated trimmed name in `memory_records.content_text`, not a sentence/prompt/transcript. Metadata is `{}` and the path remains its **NULL default**, with no PII in metadata/paths. Publication atomically includes mandatory subject/audience, sequence allocation, immutable decision/provenance and prior-version invalidation on correction. Permanent `personal_memory_publications` classification protects every version even after ACL removal/withdrawal. Generic record/admin/tool/proposal/conflict-metadata/graph/indexing reads exclude all ACL history, classified publications and (in v7) dependency-marked derived notes through the canonical view before result limits; physical-integrity counts/high-water intentionally remain based on physical storage. Explicit-access projections preserve audience/confinement semantics, not an admin override. Semantic admin search reconstructs current canonical content with no vector-payload fallback. Work review rejects protected history; legacy review cannot re-author classified sources or targets.

Import rebases only owning `bear_id`s in candidate, settings, review, publication, retraction and erasure-ledger tables. Portable person/candidate/review/fact IDs, review sequences/latest review IDs, publication chains, tombstones and source/decision Bear/user/generation/conversation/note provenance remain unchanged, including review `recorded_on_bear_id` and actor/generation qualifiers. Source accounts and audit receipts are informational, not destination grants. Erasure ledger IDs, sequence boundaries, reviewed snapshots and recorded-host Bear/actor/generation qualifiers remain unchanged; imported pending history never grants target-local cleanup authority. Unpublished Pending, including derived Deferred, becomes Quarantined; Rejected/Expired remain terminal and Withdrawn/Quarantined history is not resurrected. For non-erased candidates, `CandidateState::Published` is derived from the immutable publication decision without rebuilding the old candidate CHECK constraint or changing the raw `pending` row. Ledger-covered candidates instead read as `CandidateState::Erased` with `preferred_name = None`. After current capture/source checks, same-source/name idempotent staging can return the existing Published candidate, even after fact retraction; it creates no new Pending candidate and never reactivates the fact. Published candidates are excluded from pending review, withdrawal and quarantine, not idempotent deduplication.

**Import disables capture without retracting published facts.** The authority-quarantine transaction resets imported capture settings disabled and closes source authentication grants, preserving the canonical published lifecycle. Local parking likewise preserves published facts and quarantines unpublished Pending. Authorized destination reconnection can restore only that person's same still-active fact even with capture false, without the original source online. Retracted/superseded/erased facts never revive; the latest publication version remains the CAS head, including retracted/suppressed heads.

**Explicit human opt-out is different:** trusted `capture=false` now atomically withdraws unpublished Pending/Quarantined candidates **and retracts the current preferred name**. This intentionally changes the earlier candidate-only capture toggle. Retraction adds a separate immutable `personal_memory_retractions` tombstone, retaining protected evidence and the head version; it is **not hard erasure**, transcript deletion or cleanup of already-produced contexts/caches. Reenabling revives neither candidates nor facts. Repeated publication receipts preserve the original decision and do not imply active status or resurrect a fact. New capture/approval requires fresh current consent, current candidate generation and the canonical owned active original source; owner reads, retraction and receipt replay require current membership/binding, not original-source availability or capture consent. Bear Admin cannot approve/read/retract/erase another person's fact merely by being an admin. The About-you page exposes only the current owner's state and latest 100 candidates, not complete history/export; its separate erase action covers all owned preferred-name versions, not just those displayed. Direct human request provenance needs no fabricated conversation/note; conversation-backed requests retain their source requirements. Capture forms use a canonical monotonic revision, so old enable/disable/request forms cannot cross a later opt-out/reenable cycle.

**Explicit erase and portable protection (v6 follow-on, implemented/tested):** About you removes **all** owned preferred-name candidate/fact body versions, disables capture and leaves the retained current head `Retracted`. Immutable heads, classification, provenance and audit IDs survive. A content-free `personal_memory_erasures` ledger binds the reviewed head/latest candidate/capture revision and exact retained owner binding; exact original host/actor/generation/specification retries return the original receipt/old affected IDs without erasing future names. The owner-management workflow itself is committed as `2220cfea9`.

Original SQLite source-evidence bodies are retained but hidden from generic **and scoped** memory read/search/restaging through exact record/ledger `record_visible`/source guards, not name-string deletion. Original human conversation history remains a separate lifecycle. Host-local cleanup scrubs dependency-marked canonical Postgres assistant/tool messages and summary payloads and deletes marked BearWire events, preserving raw original human user rows. It uses the **same authority connection**, commits Postgres before fresh membership recheck/SQLite acknowledgement, and retries durable pending cleanup on owner inspection/action. Imported recorded-host history is not a target-local cleanup grant.

The [erasure checkpoint](../roadmap/USER_ASSOCIATED_BEAR_MEMORY_PLAN.md#explicit-preferred-name-erasure-checkpoint) records observed test passes, genuine **249**-metadata SQLite preparation and **three** emitted production PG query caches, with zero new test SQL/Cargo/dependencies/Postgres migrations/env/Compose changes. The [new real v6 erasure-ledger HTTP export/import/reconnect regression](../../services/den/crates/den-web/src/bear/settings/identity_reconnection/tests/personal_erasure.rs) also passed against an isolated base-plus-owned-changes snapshot, preserving erased bodies/IDs and source-ledger metadata without granting destination-local cleanup authority. No v6 production image or deployment acceptance was claimed at that checkpoint. The current v7 integration adds runtime send/replay/output protection paths, disabled by default; they pass regressions, but live acceptance is still pending. Preferred-name scope, ordinary configured inference/non-secret trust and provider/secret policies are unchanged; automatic forgetting remains future work.

**Protected derived notes (v7):** source-local notes produced with personal-context dependencies retain value-free `den_context_dependencies` declarations in metadata. The generic view excludes any declaration (including empty/malformed ones); scoped readers require a verified current owner and current fact dependencies. Preserve these declarations in private snapshots; do not strip them, infer authority from them, or widen their audience on import. Existing import quarantine still applies, and no blanket claim is made that imported derived notes are reusable after reconnection. Approved canonical preferred names retain the existing explicit reconnection path. `PERSONAL_MEMORY_RECALL_ENABLED` is a destination runtime setting, defaults false and is not enabled by importing a bundle or approving a name. Ordinary configured inference applies to non-secret names without special cache/secret restrictions; tool names and availability remain stable. Build/regression checks and an isolated production image pass (2026-11-13); deployed and live portability/recall acceptance are pending.

**Historical publication evidence:** [version/export boundary](../../services/den/crates/den-web/src/bear/settings.rs), [capture/import split](../../services/den/crates/den-memory/src/personal_candidates/settings.rs), [publication/retraction](../../services/den/crates/den-memory/src/personal_facts.rs), [read-only import/mixed-case regression](../../services/den/crates/den-memory/src/import_schema/tests.rs), and the [real published-fact v4 bundle regression](../../services/den/crates/den-web/src/bear/settings/identity_reconnection/tests/personal_candidates.rs). The compatibility/reserved-name findings are fixed. The passing round trip verifies the actual fact survives export/import and authorized reconnect with capture false, then supports retraction with capture off and receipt replay without resurrection. Private-body preservation assertions remain via one bulk **test-only boolean** [integrity helper](../../services/den/crates/den-memory/src/test_support.rs) used by the [consistency test](../../services/den/crates/den-web/src/bear/settings/identity_reconnection/tests/consistency.rs), not a privileged raw body API.

**Prior Phase 4A validation checkpoint (2026-10-21; not Phase 4B validation):** all **22 reconnection web tests**, **five bundle-I/O tests** and the **v1–v3 legacy-reader/models test** passed, alongside the memory/service/runtime/semantic/indexing suites detailed in the [plan checkpoint](../roadmap/USER_ASSOCIATED_BEAR_MEMORY_PLAN.md#validation-checkpoint). Full strict workspace all-target Clippy/topology, SQLite preparation and mixed all-target `prepare --check` passed, with the existing potentially-unused-query warning; documentation, formatting and whitespace checks passed. The broader hats suite still has **16 pass / one unrelated existing failure**, explicitly named in that checkpoint. Prior Phase 3/6A checkpoints remain historical. No production Docker image build, restart/deployment, live provider/browser or actual two-host move acceptance is claimed. `Durable` is candidate intention, not completed retention policy. That historical checkpoint did not implement erasure; the current local erasure operation above still does not close runtime replay/in-flight, source/context release or secondary-output gates. Automatic retention and broader categories remain future work.

**Historical Phase 4B portable review contract (committed as `3d079b9d`):** typed owner-only Reject/Defer/Expire/Resume checks current Bear/person/user/generation authority. Sequenced immutable review rows retain recording-host Bear/actor provenance without copying bodies. New decisions CAS the latest review ID; the same latest action can return that latest immutable receipt without mutation even with an older expected reference, not an originating-request-ID or current-active-grant claim. Reject/Expire close only unpublished Pending/Deferred/Quarantined atomically with raw withdrawal, audit and review event, without needing the old source; terminal bodies remain private and retained. Expire is **not durable-fact TTL or hard erasure**. New Defer/Resume needs current consent/generation and live owned canonical source; service replays still validate current conversation rights even when memory historical replay may not validate source eligibility. Derived Deferred/Rejected/Expired leave the old CHECK unchanged; current manual approval accepts Deferred under normal gates. Historical reviews cannot undo withdrawal, opt-out or import base quarantine. Fresh eligible capture of the same input after Reject/Expire creates a new candidate ID.

The extended [real v4 bundle test](../../services/den/crates/den-web/src/bear/settings/identity_reconnection/tests/personal_candidates.rs) seeds Deferred/Rejected/Expired and compares latest review IDs after import/reconnection; Deferred becomes Quarantined while terminals stay terminal. It passed with all 22 reconnection web tests; full memory, focused service and strict workspace/format/docs/diff checks also passed (see the [Phase 4B checkpoint](../roadmap/USER_ASSOCIATED_BEAR_MEMORY_PLAN.md#phase-4b--owner-candidate-lifecycle-v1)). Bundled Postgres crash-loops with an empty `postmaster.pid`; its data was untouched, and service/web tests used fresh disposable containers removed in `finally`. SQLite `prepare-memory` passed with genuine cache metadata; no new Postgres SQL or full wrapper `prepare --check` pass is claimed. No Docker image build, application service restart or deployment was performed. Exports at that checkpoint remained **v4**, readers **`1..=4`**, with no Cargo/dependency or Postgres migration changes. This preceded Phase 5A and the v5 owner-management/v6 erasure follow-ons; neither whole-Phase-4/privacy completion nor Phase 5/provider exposure was claimed.

## What a portable Bear is (and is not)

| Concern | In the package? | Where it lives at runtime |
|---------|-----------------|---------------------------|
| Role-local and shared memory, promotions, proposals, observations | Yes | per-Bear **`memory.sqlite`** |
| Identity, prompts, role profiles, capability config | Yes | **`manifest.yaml`** (+ optional **`artifacts/`**) |
| Work-surface knowledge (anchors, overviews in `core/`) | Yes | **`memory.sqlite`** (logical-path projection) |
| Approved skills and exported policies | Yes | **`manifest.yaml`** references + **`artifacts/`** content |
| Durable prompt-memory blocks | Yes (operator tier) | SQLite and/or manifest policy fields |
| Bear-scoped web source policy, watch subscriptions | Yes (operator tier) | manifest config (not secrets) |
| Conversations, tool audit, transcripts | **No** | Den Postgres |
| Docket jobs/tasks/runs, live workboard plans | **No** | Den Postgres |
| Membership (`user_bear`), users | **No** | Den Postgres |
| Approvals in flight, ACP session state | **No** | Den Postgres / channel adapters |
| Host-local runtime binding ids (`den-native:{id}:chat`, …) | **No** | re-provision on import |
| Qdrant / derived recall vectors | **No** | rebuild from `memory.sqlite` on import ([ADR-0038](../decisions/adr-0038-platform-embedding-standard-and-derived-recall-index.md)) |
| Secrets (OAuth, API keys, webhook signing) | **No** | host secret store |

The boundary matches [den-runtime storage](../architecture/den-runtime.md#storage-boundary-bear-cognition-vs-den-control-plane): **Bear cognition → per-Bear SQLite**; **control plane → Den Postgres**. A package is the portable half of that split plus human-authored artifacts.

### Continuity across a move: pre-export curation flush

Transcripts stay Postgres-only (table above), so a package carries what the Bear *remembers*, not the log of how a conversation went. That is the intended model — a Bear is its curated memory, not its transcript — but it creates one timing hazard: salient context from a recent session that the async curation/harvest lane ([ADR-0041 — Archival recall and async curation](../decisions/adr-0041-archival-recall-and-async-curation.md)) has not yet promoted into `memory.sqlite` would be stranded in the non-portable transcript, and a freshly imported Bear could feel amnesiac about the last hour.

The target export workflow must **flush pending curation first** (not implemented by the current browser bundle): drain (or bound) the harvest/curation backlog so recent salient context is promoted into canonical memory before the SQLite snapshot is taken. After import the Bear still knows you because that knowledge is now memory — not because any transcript traveled. Never resolve this by adding transcripts to the package; the fix is always to curate before export, never to widen what the package carries.

## Package layout

```
bear-package/
  manifest.yaml          # identity, slug, models, role profiles, provisioning_version, schema versions
  memory.sqlite          # canonical memory + curation audit trail (per-Bear SQLite per ADR-0031)
  artifacts/             # optional: skill trees, exported policies (git-shaped)
```

There is **no** `manifest.lock` file. Version and compatibility fields live **directly in `manifest.yaml`** so importers can validate the package without a sidecar.

### `manifest.yaml` (primary manifest)

YAML is the canonical interchange format (not JSON). It carries:

- Bear **identity** (name, slug, charter text, optional source `bear_id` for provenance)
- **Version fields** for import validation (see [Schema and compatibility](#schema-and-compatibility))
- **Role runtime stances** (model ids, tool roster references, memory scope, approval policy keys)
- **Provisioning** metadata (`provisioning_version`, capability config)
- Pointers to **`artifacts/`** (skills, policies, optional source `context_profile` for recompile)

### `memory.sqlite`

Single SQLite file per Bear, named **`memory.sqlite`** (not `cognition.sqlite`). It is the authoritative store for append-only memory and curation audit per [ADR-0031](../decisions/adr-0031-sqlite-first-canonical-store-for-bear-agent-memory-and-tasks.md).

Tables included in a standard cognition export (see the [canonical schema](../../services/den/crates/den-memory/src/schema.sql)):

| Table | Purpose |
|-------|---------|
| `memory_records` | Canonical full memory bodies, including minimal classified preferred names; source/hat/shared and historical role-local records |
| `entities`, `entity_handles` | Bear-local descriptive identities and handles |
| `authenticated_user_entities` | Local principal bindings and permanent imported/quarantined user-identity markers; never destination authentication authority on import |
| `user_identity_generations` | Current local authority generations; invalidate stale contexts across revocation/reconnection |
| `user_identity_origins` | Source-qualified export labels, account/host/Bear provenance, and exporter association; informational on import |
| `user_identity_receipts` | Append-only reconnection/revocation history; imported receipts are not destination grants |
| `personal_memory_candidates` | Isolated preferred-name candidates; typed Conversation or OwnerRequest provenance retained, Pending quarantined on import; erased bodies absent with typed Erased/None reads |
| `personal_memory_settings` | Authority-epoch-bound, revisioned capture setting; import resets disabled without retracting published facts; explicit human opt-out also retracts current preferred name |
| `personal_memory_candidate_reviews` | Immutable sequenced owner Reject/Defer/Expire/Resume decisions and recording-Bear/actor/generation audit; imported receipts are not active grants (Phase 4B owner-review subphase tested) |
| `personal_memory_publications` | Immutable owner publication/correction decisions, prior-version chain and permanent personal classification independent of ACL presence |
| `personal_memory_retractions` | Separate immutable owner-request/capture-disable tombstones; retained head versions prevent stale CAS/replay resurrection |
| `personal_memory_erasures` | Content-free reviewed owner erasure boundaries/receipts and durable cleanup acknowledgement; imported recorded-host history is not local cleanup authority |
| `generic_memory_records` (view) | Canonical generic boundary excluding all ACL history, permanent publication classification, erasure-marked source evidence and v7 dependency-marked derived notes; scoped reads separately enforce `record_visible`; exact legacy definitions or no view remain importable |
| `memory_relations`, `memory_access_rules` | Descriptive relations and access-bearing rules |
| `memory_links` | Read view over descriptive relations and access-bearing rules |
| `memory_promotions` | Review/curate promotion audit trail |
| `memory_proposals` | Pending and resolved promotion proposals |
| `memory_observations` | Watch-lane observations pending or reviewed |
| `reflection_run_outcomes` | Canonical reflection run records and outcomes |
| `bear_sequence` | Monotonic sequence allocator (required for ordering/replay) |

> **Target relinking ([ADR-0042](../decisions/adr-0042-memory-entity-relationships-and-bear-entity-layer.md)):** keep opaque `entity_id`s stable and re-link ordinary entity references against destination registries via strong handles; current browser import quarantines rather than implementing that general resolver. Authenticated-user identities require explicit authorized reconnection, never automatic reactivation from a canonical ref, matching numeric ID, or handle. The dedicated human reconnection workflow above has verified code/storage/HTTP tests; live acceptance remains pending. General automatic relinking and scoped sharing remain unimplemented; ordinary preferred-name recall has regression-tested default-off wiring, not accepted rollout.

Operational SQLite settings at rest: `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=5000` (same as runtime defaults).

### `artifacts/` (optional)

Git-shaped trees for **human-authored** content retained outside SQLite:

- Approved **skill** documentation and trees
- Exported **policies** and prompt templates
- Optional **source** `context_profile` (or equivalent) when you prefer **recompile on import** over shipping compiled prompt output

Live machine-written memory does **not** belong in `artifacts/`; it belongs in `memory.sqlite`.

## Sample `manifest.yaml`

Skeleton showing key fields. Exact keys may evolve with Den releases; importers should tolerate unknown fields and enforce required version checks.

```yaml
# Bear package manifest — YAML primary interchange format
manifest_version: "1"              # format of this file (package envelope)
memory_schema_version: "2026060901" # must match importer's expected SQLite schema generation
den_min_version: "0.42.0"          # minimum Den build that can import this package

package:
  kind: bear_cognition             # bear_cognition | operator_snapshot (see export tiers)
  exported_at: "2026-06-09T12:00:00Z"
  exported_from:
    den_instance: "prod-den.example"   # informational only
    source_bear_id: "550e8400-e29b-41d4-a716-446655440000"  # provenance; import may assign new id

identity:
  name: "Atlas"
  slug: "atlas"                    # collision handling on import — see Import rules
  charter: |
    Platform reliability Bear for BEARS monorepo and production Den.

provisioning_version: 3            # Den role-profile provisioning generation

models:
  default: "claude-sonnet-4-20250514"
  by_role:
    chat: "claude-sonnet-4-20250514"
    pair: "claude-sonnet-4-20250514"
    work: "claude-opus-4-20250514"
    curate: "claude-sonnet-4-20250514"
    watch: "claude-haiku-3-20250307"

role_profiles:
  chat:
    memory_scope: [core, chat]
    sandbox: false
  pair:
    memory_scope: [core, pair]
    sandbox: true
  work:
    memory_scope: [core, work]
    sandbox: true
  curate:
    memory_scope: [core, curate, shared]
    sandbox: false
  watch:
    memory_scope: [core, watch]
    sandbox: false

# Prefer shipping source context for recompile when Den versions differ
prompt_policy:
  mode: source_recompile           # source_recompile | compiled
  context_profile: artifacts/prompts/context_profile.yaml
  # compiled_output: artifacts/prompts/compiled/   # only when mode: compiled

artifacts:
  skills:
    - path: artifacts/skills/incident-response
      manifest_ref: skills/incident-response
  policies:
    - path: artifacts/policies/web-sources.yaml

# Operator snapshot tier only (omit for cognition-only export)
web_source_policy: artifacts/policies/web-sources.yaml
watch_subscriptions:
  - id: github-releases-bears
    kind: github_releases
    config: { owner: bears-stack, repo: bears }

capabilities:
  tools: default                   # or explicit allowlist keys resolved by target Den
  approvals: standard
```

## Export tiers

| Tier | Contents | Typical use |
|------|----------|-------------|
| **Cognition export** | `manifest.yaml` + `memory.sqlite` + skills/`artifacts/` | Clone Bear knowledge, disaster recovery of memory, share approved skills |
| **Operator snapshot** | Cognition export **plus** durable prompt-memory blocks, web source policies, watch subscription **config** (no secrets) | Move a Bear to a new Den with the same operational posture |
| **Forensics** | Conversations, tool audit, full transcript | **Den Postgres only** — **not** part of the Bear package |

Forensics belong in Den backup/retention tooling, not in portable Bear packages. Omitting transcripts and credentials does not make the current full private admin snapshot safely shareable; scoped sharing remains unimplemented.

## Import rules

### Bear identity

| Strategy | When to use | Behavior |
|----------|-------------|----------|
| **New `bear_id` (recommended)** | Default import onto a host that already has Bears | Allocate fresh UUID; rewrite `bear_id` columns in `memory.sqlite`; update manifest identity; re-provision role bindings |
| **Preserve source UUID** | Trusted clone, disaster restore to empty Den | Keep `bear_id`; fail fast if that id already exists |

Slug is the human-stable handle. On collision with an existing Bear slug, importers should **suffix or prompt** (`atlas`, `atlas-2`) rather than silently overwrite.

### Model remap

Model ids in `manifest.yaml` are **hints from the source Den**. The target Den must **remap** each role's model to what Bifrost exposes on that host. Missing models should surface a clear import warning and fall back to Den defaults or operator-provided mapping — never fail silently with an unusable profile.

### Schema and compatibility

Importers validate three layers before applying SQLite and provisioning:

| Field | Meaning |
|-------|---------|
| `manifest_version` | Envelope format for this YAML file |
| `memory_schema_version` | Expected `memory.sqlite` table generation; reject or migrate if mismatch |
| `den_min_version` | Minimum Den semver that understands this package's profiles and artifact layout |
| `provisioning_version` | Role-profile compilation generation; triggers recompile when bumped |

There is **no** `manifest.lock`. All compatibility metadata is inline in `manifest.yaml`.

### Prompt policy: source + recompile vs compiled

When **source and target Den versions differ**, prefer:

1. **`prompt_policy.mode: source_recompile`** — ship `context_profile` (or equivalent) under `artifacts/`; target Den recompiles managed prompt policy on import.
2. **`compiled`** — only when source and target share the same `provisioning_version` and compiler; otherwise treat as best-effort and recompile anyway if validation fails.

Compiled output is a convenience; **source + recompile** is the portable default.

### Host bindings and secrets

Historical runtime bindings/stance settings are not live authority on import. Native initialization never creates/refreshes a profile registry or fabricates a default hat. Ordinary conversation/Job/run admission requires a real Bear-owned hat even on zero-hat Bears; imported records do not acquire owners or get automatically promoted into one. Do **not** copy membership, users, OAuth tokens, API keys, or webhook signing secrets — operators re-attach those on the target host. See [current WIP and rollout limits](../topics/bear-memory-hats.md).

### SQLite import mechanics

1. Validate `memory_schema_version` against importer support.
2. If using new `bear_id`, rebase owning `bear_id` columns, including personal candidates/settings/reviews/publications/retractions/erasure-ledger ownership. Do not rewrite portable person/candidate/review/fact IDs, review sequences/latest review IDs, prior-version links, source/origin/recording/decision Bear IDs or historical actor/source/audit qualifiers; those are preserved identity/provenance, not destination grants. Import's capture reset quarantines unpublished Pending/derived Deferred without retracting published facts; retain Rejected/Expired/Erased terminal states, absent erased bodies and immutable review/publication/retraction/erasure history. Preserve the ledger's recorded-host Bear/actor qualifiers: source pending cleanup is not a destination cleanup grant.
3. Place file at the target Den's per-Bear SQLite path (lifecycle defined by Den deployment; see ADR-0031 follow-up).
4. Register Bear row in Den Postgres from `manifest.yaml` (identity + slug + charter).
5. Initialize memory/runtime-plan/managed bound configuration and remap Bear-wide models; do not provision stance bindings or use historical profile model/loop rows as live overrides.
6. Rebuild derived indexes (semantic retrieval, if enabled) from canonical SQLite — never treat derivatives as source of truth.
7. General re-linking of entity `canonical_ref`s against destination registries via strong handles remains the target ([ADR-0042](../decisions/adr-0042-memory-entity-relationships-and-bear-entity-layer.md) §12). Current browser import quarantines external bindings. For authenticated-user identities, only the separate explicit human reconnection workflow above may establish destination authority; matching refs/handles/IDs never reactivate source grants.

## What stays on Den (reference)

For operators restoring **forensics** or **live operations**, use Den Postgres backups separately:

- `conversations`, messages, compaction state
- Tool audit and transcript tables
- Docket jobs, tasks, runs
- Reflection **scheduler/queue** rows (outcomes remain in SQLite)
- Approvals, ACP session state, role-runtime registry

See [reflection-run split](../architecture/den-runtime.md#the-reflection-run-split): queue in Postgres, outcomes in SQLite (outcomes ship in the package; queue does not).

## Rules of thumb

1. **Package = cognition + config**, not Den's project tracker or chat history.
2. **`memory.sqlite`** is the canonical memory graph; **`manifest.yaml`** is the portable control spec.
3. **No secrets** in the package; **no `manifest.lock`** — version fields live in the manifest.
4. **Default import** assigns a **new `bear_id`** and remaps **models** to the target Den.
5. **Ship source prompt context** when Den versions may differ; recompile beats stale compiled blobs.
6. **Forensics** are a Den operator concern, not a Bear package tier.

## Where implementation will live

Export/import APIs and CLI are not fixed in this guide. Expected touchpoints:

- Memory store: `services/den/src/core/memory/store/` (`schema.sql`, migrations)
- Bear provisioning and role profiles: Den core provisioning modules
- Artifact layout: aligned with git-retained human-authored trees per [ADR-0031](../decisions/adr-0031-sqlite-first-canonical-store-for-bear-agent-memory-and-tasks.md)

Track implementation status in the Den native runtime migration plan when export/import milestones are scheduled.
