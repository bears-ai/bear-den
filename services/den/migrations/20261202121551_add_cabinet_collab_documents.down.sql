-- Rollback may remove the empty feature, but must not silently destroy live page bodies.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM cabinet_collab_documents) THEN
        RAISE EXCEPTION 'Cabinet collaborative documents exist; export or compact them before rollback';
    END IF;
    IF EXISTS (SELECT 1 FROM cabinet_item_versions WHERE origin <> 'write') THEN
        RAISE EXCEPTION 'Cabinet versions derived from collaborative documents exist; preserve them before rollback';
    END IF;
END;
$$;

ALTER TABLE cabinet_item_versions
    DROP CONSTRAINT cabinet_item_versions_collab_position_check,
    DROP CONSTRAINT cabinet_item_versions_origin_check,
    DROP COLUMN collab_log_position,
    DROP COLUMN origin;

DROP TABLE cabinet_collab_updates;
DROP TABLE cabinet_collab_documents;
