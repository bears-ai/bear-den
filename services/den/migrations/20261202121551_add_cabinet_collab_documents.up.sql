-- Collaborative page bodies (ADR-0057). The Yjs update log is the canonical live body of a page
-- that has a document here; cabinet_item_versions rows remain the immutable history and are
-- derived checkpoints of it. Pages without a row keep the original single-writer behavior.
CREATE TABLE cabinet_collab_documents (
    item_id UUID PRIMARY KEY REFERENCES cabinet_items(id) ON DELETE RESTRICT,
    -- A compacted Yjs update that already contains every log row with id <= snapshot_through.
    snapshot BYTEA NOT NULL,
    snapshot_through BIGINT NOT NULL DEFAULT 0 CHECK (snapshot_through >= 0),
    -- Bumped whenever content must be removed (purge/erasure compaction). A client holding an
    -- older epoch must discard its local replica instead of resurrecting removed text.
    epoch INTEGER NOT NULL DEFAULT 1 CHECK (epoch >= 1),
    -- Version of the node/attribute layout shared by the editor and the server mapper.
    schema_version SMALLINT NOT NULL CHECK (schema_version >= 1),
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE cabinet_collab_updates (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    item_id UUID NOT NULL REFERENCES cabinet_collab_documents(item_id) ON DELETE RESTRICT,
    update_v1 BYTEA NOT NULL CHECK (octet_length(update_v1) BETWEEN 1 AND 1048576),
    authored_by JSONB NOT NULL CHECK (jsonb_typeof(authored_by) = 'object'),
    authored_by_user_id INTEGER NULL REFERENCES users(id) ON DELETE SET NULL,
    authored_by_bear_id UUID NULL REFERENCES bears(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

CREATE INDEX cabinet_collab_updates_item_position ON cabinet_collab_updates(item_id, id);

COMMENT ON TABLE cabinet_collab_documents IS
    'Live collaborative body of a page: compacted Yjs snapshot plus cabinet_collab_updates after it.';
COMMENT ON TABLE cabinet_collab_updates IS
    'Append-only Yjs update log. Deleted text stays recoverable here until compaction, so erasure must compact and bump the document epoch.';

-- Where a version's content came from. collab_* versions are derived by Den from the Yjs state
-- and record the update-log position they cover.
ALTER TABLE cabinet_item_versions
    ADD COLUMN origin TEXT NOT NULL DEFAULT 'write',
    ADD COLUMN collab_log_position BIGINT NULL,
    ADD CONSTRAINT cabinet_item_versions_origin_check
        CHECK (origin IN ('write', 'collab_checkpoint', 'collab_write')),
    ADD CONSTRAINT cabinet_item_versions_collab_position_check
        CHECK ((origin = 'write') = (collab_log_position IS NULL));
