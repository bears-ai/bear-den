PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
PRAGMA busy_timeout=5000;

CREATE TABLE IF NOT EXISTS bear_sequence (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    next_sequence INTEGER NOT NULL DEFAULT 1
);
INSERT OR IGNORE INTO bear_sequence (id, next_sequence) VALUES (1, 1);

CREATE TABLE IF NOT EXISTS memory_records (
    memory_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    scope_type TEXT NOT NULL CHECK (scope_type IN ('profile_local', 'source_local', 'hat', 'shared')),
    scope_profile TEXT NULL,
    scope_source_kind TEXT NULL,
    scope_source_id TEXT NULL,
    scope_hat_id TEXT NULL,
    kind TEXT NOT NULL,
    author_profile TEXT NOT NULL,
    author_agent_id TEXT NULL,
    created_at TEXT NOT NULL,
    content_text TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    supersedes_memory_id TEXT NULL,
    visibility TEXT NOT NULL DEFAULT 'normal',
    logical_path TEXT NULL,
    work_surface_ref TEXT NULL,
    -- Bi-temporal event time (ADR-0041 / DERIVED_RECALL Phase 3.5): when the asserted fact became
    -- true or ceased to be true. created_at remains transaction time. Recall reads
    -- COALESCE(valid_from, created_at). invalid_at is forward-looking (set on supersession).
    valid_from TEXT NULL,
    invalid_at TEXT NULL,
    salience TEXT NOT NULL DEFAULT 'normal' CHECK (salience IN ('low', 'normal', 'high', 'critical')),
    CHECK (
        (scope_type = 'source_local' AND scope_source_kind IN ('conversation', 'work_run', 'intake')
         AND scope_source_id IS NOT NULL AND scope_hat_id IS NULL AND scope_profile IS NULL)
        OR (scope_type = 'hat' AND scope_hat_id IS NOT NULL AND scope_source_kind IS NULL
            AND scope_source_id IS NULL AND scope_profile IS NULL)
        OR (scope_type IN ('profile_local', 'shared') AND scope_source_kind IS NULL
            AND scope_source_id IS NULL AND scope_hat_id IS NULL)
    )
);
CREATE INDEX IF NOT EXISTS idx_memory_records_bear_sequence
    ON memory_records (bear_id, sequence_no);
CREATE INDEX IF NOT EXISTS idx_memory_records_logical_path
    ON memory_records (bear_id, logical_path);

-- Bear entity layer (ADR-0042 §2): the Bear's portable awareness/resolution of entities.
CREATE TABLE IF NOT EXISTS entities (
    entity_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    type TEXT NOT NULL,
    display_name TEXT NULL,
    resolution TEXT NOT NULL DEFAULT 'observed',
    trust TEXT NOT NULL DEFAULT 'inferred',
    canonical_ref TEXT NULL,
    superseded_by_entity_id TEXT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_entities_bear_sequence ON entities (bear_id, sequence_no);
CREATE INDEX IF NOT EXISTS idx_entities_bear_type ON entities (bear_id, type);

-- Permanent user-identity classification, never inferred from portable refs or handles.
-- Quarantine revokes authority without turning a former user identity into a generic entity.
CREATE TABLE IF NOT EXISTS authenticated_user_entities (
    bear_id TEXT NOT NULL,
    user_id INTEGER NOT NULL,
    entity_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('active', 'quarantined')),
    PRIMARY KEY (bear_id, entity_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_authenticated_user_entities_active_user
    ON authenticated_user_entities (bear_id, user_id) WHERE state = 'active';

-- Canonical revocation epoch, separate from portable entity lifecycle. Increment on every
-- authority change so an old context cannot revive after revoke/reconnect to the same account.
CREATE TABLE IF NOT EXISTS user_identity_generations (
    bear_id TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation > 0),
    PRIMARY KEY (bear_id, entity_id)
);
INSERT OR IGNORE INTO user_identity_generations (bear_id, entity_id, generation)
    SELECT bear_id, entity_id, 1 FROM authenticated_user_entities;

-- Informational source-qualified labels, never destination authentication authority.
CREATE TABLE IF NOT EXISTS user_identity_origins (
    origin_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    source_host TEXT NOT NULL,
    source_bear_id TEXT NOT NULL,
    source_user_id INTEGER NOT NULL,
    username TEXT NULL,
    display_name TEXT NULL,
    was_exporter INTEGER NOT NULL,
    recorded_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_user_identity_origins_entity
    ON user_identity_origins (bear_id, entity_id);

-- Append-only authoritative receipts. Imported receipts are history, never current grants.
CREATE TABLE IF NOT EXISTS user_identity_receipts (
    receipt_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    recorded_bear_id TEXT NOT NULL,
    actor_user_id INTEGER NOT NULL,
    entity_id TEXT NOT NULL,
    destination_user_id INTEGER NULL,
    previous_user_id INTEGER NOT NULL,
    displaced_entity_id TEXT NULL,
    prior_generation INTEGER NOT NULL,
    resulting_generation INTEGER NOT NULL,
    recorded_at TEXT NOT NULL
);

-- Personal candidate bodies never enter generic proposal, observation, or recall queues.
-- Capture is opt-in and local to the current host attachment, not imported authority.
CREATE TABLE IF NOT EXISTS personal_memory_settings (
    bear_id TEXT NOT NULL,
    person_entity_id TEXT NOT NULL,
    capture_enabled INTEGER NOT NULL CHECK (capture_enabled IN (0, 1)),
    capture_revision INTEGER NOT NULL DEFAULT 0 CHECK (capture_revision >= 0),
    authority_generation INTEGER NOT NULL CHECK (authority_generation > 0),
    updated_at TEXT NOT NULL,
    updated_on_bear_id TEXT NOT NULL,
    updated_by_user_id INTEGER NULL,
    PRIMARY KEY (bear_id, person_entity_id)
);
CREATE TABLE IF NOT EXISTS personal_memory_candidates (
    candidate_id TEXT NOT NULL PRIMARY KEY,
    bear_id TEXT NOT NULL,
    person_entity_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    fact_type TEXT NOT NULL CHECK (fact_type = 'preferred_name'),
    value_text TEXT NOT NULL,
    evidence_kind TEXT NOT NULL CHECK (evidence_kind = 'explicit_user_request'),
    retention TEXT NOT NULL CHECK (retention = 'durable'),
    source_kind TEXT NOT NULL DEFAULT 'conversation' CHECK (source_kind IN ('conversation', 'owner_request')),
    source_conversation_id TEXT NULL,
    source_memory_id TEXT NULL,
    source_request_id TEXT NULL,
    source_bear_id TEXT NOT NULL,
    source_user_id INTEGER NOT NULL,
    source_binding_generation INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'withdrawn', 'quarantined')),
    created_at TEXT NOT NULL,
    withdrawn_at TEXT NULL,
    withdrawn_on_bear_id TEXT NULL,
    withdrawn_by_user_id INTEGER NULL,
    CHECK (
        (source_kind = 'conversation' AND source_conversation_id IS NOT NULL
         AND source_memory_id IS NOT NULL AND source_request_id IS NULL)
        OR (source_kind = 'owner_request' AND source_conversation_id IS NULL
            AND source_memory_id IS NULL AND source_request_id IS NOT NULL)
    ),
    UNIQUE (bear_id, source_request_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_personal_memory_candidates_pending
    ON personal_memory_candidates (bear_id, person_entity_id, source_conversation_id, source_memory_id, fact_type, value_text)
    WHERE state = 'pending';
CREATE INDEX IF NOT EXISTS idx_personal_memory_candidates_owner
    ON personal_memory_candidates (bear_id, person_entity_id, sequence_no);

-- Private immutable owner reviews retain references/audit only, never another candidate body.
CREATE TABLE IF NOT EXISTS personal_memory_candidate_reviews (
    id TEXT NOT NULL PRIMARY KEY,
    bear_id TEXT NOT NULL,
    person_entity_id TEXT NOT NULL,
    candidate_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('reject', 'defer', 'expire', 'resume')),
    recorded_on_bear_id TEXT NOT NULL,
    actor_user_id INTEGER NOT NULL,
    authority_generation INTEGER NOT NULL CHECK (authority_generation > 0),
    created_at TEXT NOT NULL,
    UNIQUE (bear_id, candidate_id, sequence_no)
);
CREATE INDEX IF NOT EXISTS idx_personal_memory_candidate_reviews_owner
    ON personal_memory_candidate_reviews (bear_id, person_entity_id, candidate_id, sequence_no);

-- Immutable personal publication decisions also permanently classify their canonical records.
CREATE TABLE IF NOT EXISTS personal_memory_publications (
    memory_id TEXT NOT NULL PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    person_entity_id TEXT NOT NULL,
    candidate_id TEXT NOT NULL,
    fact_type TEXT NOT NULL CHECK (fact_type = 'preferred_name'),
    previous_memory_id TEXT NULL,
    published_on_bear_id TEXT NOT NULL,
    published_by_user_id INTEGER NOT NULL,
    authority_generation INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE (bear_id, candidate_id)
);
CREATE INDEX IF NOT EXISTS idx_personal_memory_publications_owner
    ON personal_memory_publications (bear_id, person_entity_id, fact_type);
CREATE TABLE IF NOT EXISTS personal_memory_retractions (
    memory_id TEXT NOT NULL,
    bear_id TEXT NOT NULL,
    decision_id TEXT NOT NULL UNIQUE,
    recorded_on_bear_id TEXT NOT NULL,
    actor_user_id INTEGER NOT NULL,
    authority_generation INTEGER NOT NULL,
    reason TEXT NOT NULL CHECK (reason IN ('owner_request', 'capture_disabled')),
    created_at TEXT NOT NULL,
    PRIMARY KEY (bear_id, memory_id)
);

-- Content-free all-owner erasure boundary. Owning bear_id may be rebased on import.
-- recorded_on_bear_id/actor/generation remain historical audit, never destination authority.
-- The sequence boundary permanently covers prior candidate/publication IDs and recovers
-- the original affected fact locators without retaining names or independently writable lists.
CREATE TABLE IF NOT EXISTS personal_memory_erasures (
    erasure_id TEXT NOT NULL PRIMARY KEY,
    bear_id TEXT NOT NULL,
    person_entity_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    expected_head_memory_id TEXT NULL,
    expected_latest_candidate_id TEXT NULL,
    expected_capture_revision INTEGER NOT NULL CHECK (expected_capture_revision >= 0),
    cleanup_complete INTEGER NOT NULL DEFAULT 0 CHECK (cleanup_complete IN (0, 1)),
    recorded_on_bear_id TEXT NOT NULL,
    actor_user_id INTEGER NOT NULL,
    authority_generation INTEGER NOT NULL CHECK (authority_generation > 0),
    created_at TEXT NOT NULL,
    UNIQUE (bear_id, request_id)
);
CREATE INDEX IF NOT EXISTS idx_personal_memory_erasures_owner
    ON personal_memory_erasures (bear_id, person_entity_id, sequence_no);

CREATE TABLE IF NOT EXISTS entity_handles (
    handle_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    handle_type TEXT NOT NULL,
    handle_value TEXT NOT NULL,
    source TEXT NULL,
    trust TEXT NOT NULL DEFAULT 'inferred',
    state TEXT NOT NULL DEFAULT 'active',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_entity_handles_entity ON entity_handles (bear_id, entity_id);
CREATE INDEX IF NOT EXISTS idx_entity_handles_lookup
    ON entity_handles (bear_id, handle_type, handle_value);

-- Memory–entity relation layer (ADR-0042 §7): two descriptor-routed tables, same shape.
-- Descriptive relations: filter/boost only, broad write access.
CREATE TABLE IF NOT EXISTS memory_relations (
    link_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    src_memory_id TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    relation TEXT NOT NULL,
    qualifiers_json TEXT NOT NULL DEFAULT '{}',
    author_profile TEXT NOT NULL,
    author_agent_id TEXT NULL,
    confidence TEXT NULL,
    state TEXT NOT NULL DEFAULT 'active',
    supersedes_link_id TEXT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_memory_relations_src ON memory_relations (bear_id, src_memory_id);
CREATE INDEX IF NOT EXISTS idx_memory_relations_entity ON memory_relations (bear_id, entity_id);

-- Access-bearing relations: the ONLY table the recall gate consults (append-only audit surface).
CREATE TABLE IF NOT EXISTS memory_access_rules (
    link_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    src_memory_id TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    relation TEXT NOT NULL,
    qualifiers_json TEXT NOT NULL DEFAULT '{}',
    author_profile TEXT NOT NULL,
    author_agent_id TEXT NULL,
    confidence TEXT NULL,
    state TEXT NOT NULL DEFAULT 'active',
    supersedes_link_id TEXT NULL,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_memory_access_rules_src ON memory_access_rules (bear_id, src_memory_id);
CREATE INDEX IF NOT EXISTS idx_memory_access_rules_entity ON memory_access_rules (bear_id, entity_id);

-- Cross-cutting read view: descriptive ∪ access-bearing, tagged with class.
CREATE VIEW IF NOT EXISTS memory_links AS
    SELECT link_id, bear_id, sequence_no, src_memory_id, entity_id, relation,
           qualifiers_json, author_profile, author_agent_id, confidence, state,
           supersedes_link_id, created_at, 'descriptive' AS class
    FROM memory_relations
    UNION ALL
    SELECT link_id, bear_id, sequence_no, src_memory_id, entity_id, relation,
           qualifiers_json, author_profile, author_agent_id, confidence, state,
           supersedes_link_id, created_at, 'access_bearing' AS class
    FROM memory_access_rules;

-- Unscoped inspection is not a personal-audience override. Lifecycle/scope filtering is
-- still the reader's responsibility. Protection history never becomes a generic grant.
CREATE VIEW IF NOT EXISTS generic_memory_records AS
    SELECT r.* FROM memory_records r
    WHERE NOT EXISTS (
        SELECT 1 FROM memory_access_rules a
        WHERE a.bear_id = r.bear_id AND a.src_memory_id = r.memory_id
    ) AND NOT EXISTS (
        SELECT 1 FROM personal_memory_publications p
        WHERE p.bear_id = r.bear_id AND p.memory_id = r.memory_id
    ) AND NOT EXISTS (
        SELECT 1 FROM personal_memory_candidates c
        JOIN personal_memory_erasures e
          ON e.bear_id = c.bear_id AND e.person_entity_id = c.person_entity_id
            AND c.sequence_no < e.sequence_no
        WHERE c.bear_id = r.bear_id AND c.source_kind = 'conversation'
          AND c.source_memory_id = r.memory_id
    ) AND CASE WHEN json_valid(r.metadata_json)
        THEN json_type(r.metadata_json, '$.den_context_dependencies') IS NULL
        ELSE 0 END;

CREATE TABLE IF NOT EXISTS memory_promotions (
    promotion_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    source_memory_id TEXT NOT NULL,
    target_memory_id TEXT NULL,
    review_agent_id TEXT NULL,
    action TEXT NOT NULL,
    created_at TEXT NOT NULL,
    notes TEXT NULL
);

CREATE TABLE IF NOT EXISTS memory_proposals (
    proposal_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    source_memory_id TEXT NULL,
    target_hat_id TEXT NULL,
    suggested_action TEXT NOT NULL,
    sensitivity TEXT NOT NULL DEFAULT 'normal',
    requires_human INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'pending',
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    reviewed_at TEXT NULL
);

CREATE TABLE IF NOT EXISTS memory_observations (
    observation_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    summary TEXT NOT NULL,
    salience TEXT NOT NULL DEFAULT 'normal',
    payload_ref TEXT NULL,
    source_json TEXT NOT NULL DEFAULT '{}',
    logical_path TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending_review',
    proposal_id TEXT NULL,
    created_at TEXT NOT NULL,
    reviewed_at TEXT NULL
);

CREATE TABLE IF NOT EXISTS memory_harvest_marks (
    mark_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    source_kind TEXT NOT NULL,
    source_ref TEXT NOT NULL,
    source_hash TEXT NULL,
    harvested_at TEXT NOT NULL,
    run_id TEXT NULL,
    proposal_ids_json TEXT NOT NULL DEFAULT '[]'
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_memory_harvest_marks_source
    ON memory_harvest_marks (bear_id, source_kind, source_ref);

CREATE TABLE IF NOT EXISTS reflection_run_outcomes (
    run_id TEXT PRIMARY KEY,
    bear_id TEXT NOT NULL,
    sequence_no INTEGER NOT NULL,
    lane TEXT NOT NULL,
    trigger TEXT NOT NULL,
    status TEXT NOT NULL,
    input_summary TEXT NULL,
    output_summary TEXT NULL,
    proposal_ids_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    completed_at TEXT NULL
);
