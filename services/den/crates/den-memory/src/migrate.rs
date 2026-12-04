use sqlx::{SqliteConnection, SqlitePool};

use den_core::DenError;

/// Upgrade per-Bear SQLite files created before profile and source/hat scope changes.
pub async fn migrate_bear_sqlite_schema(pool: &SqlitePool) -> Result<(), DenError> {
    let columns =
        sqlx::query_scalar::<_, String>("SELECT name FROM pragma_table_info('memory_records')")
            .fetch_all(pool)
            .await
            .map_err(|e| DenError::System(format!("bear sqlite pragma failed: {e}")))?;
    if columns.iter().any(|c| c == "scope_role") && !columns.iter().any(|c| c == "scope_profile") {
        sqlx::query("ALTER TABLE memory_records RENAME COLUMN scope_role TO scope_profile")
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("rename scope_role failed: {e}")))?;
    }
    if columns.iter().any(|c| c == "author_role") && !columns.iter().any(|c| c == "author_profile")
    {
        sqlx::query("ALTER TABLE memory_records RENAME COLUMN author_role TO author_profile")
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("rename author_role failed: {e}")))?;
    }

    // Additive bi-temporal event-time columns (ADR-0041 / DERIVED_RECALL Phase 3.5).
    add_adr0041_record_columns_if_missing(pool, &columns).await?;
    add_verified_proposal_hat_column_if_missing(pool).await?;
    ensure_memory_harvest_marks(pool).await?;
    upgrade_personal_candidate_sources(pool).await?;

    // Retire the legacy record→record `memory_links` base table; relations now live in
    // `memory_relations`/`memory_access_rules` with `memory_links` as a read view (ADR-0042 §7).
    retire_legacy_memory_links_table(pool).await?;

    let table_sql: Option<String> = sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'memory_records'",
    )
    .fetch_optional(pool)
    .await
    .map_err(|e| DenError::System(format!("bear sqlite table info failed: {e}")))?;

    let needs_scope_vocab_rebuild = table_sql
        .as_deref()
        .map(|sql| sql.contains("'role_local'") || !sql.contains("'source_local'"))
        .unwrap_or(false);

    if needs_scope_vocab_rebuild {
        // A dependent SELECT-* view must not strand ALTER TABLE while the legacy table
        // is replaced. Recreate its canonical definition after the rebuild.
        sqlx::query!("DROP VIEW IF EXISTS generic_memory_records")
            .execute(pool)
            .await?;
        rebuild_memory_records_scope_vocab(pool).await?;
        crate::personal_facts::recreate_generic_view(pool).await?;
        normalize_legacy_import_hashed_kinds(pool).await?;
        return Ok(());
    }

    sqlx::query(
        "UPDATE memory_records SET scope_type = 'profile_local' WHERE scope_type = 'role_local'",
    )
    .execute(pool)
    .await
    .map_err(|e| DenError::System(format!("migrate scope_type values failed: {e}")))?;

    // Retire the vestigial `entity_ref` column (never populated); relations carry aboutness now.
    drop_entity_ref_column_if_present(pool, &columns).await?;

    // Early legacy imports used the hashed filename stem (`mem_...`) as `kind` for
    // generic role-local entries. Normalize those to `note`; directory-specific
    // imports such as `summaries/`, `logs/`, and `decisions/` keep their richer kind.
    normalize_legacy_import_hashed_kinds(pool).await?;

    // IF NOT EXISTS at bootstrap cannot replace the previous canonical view. Refresh it
    // atomically so erased source evidence and dependency-marked derived notes stay nongeneric.
    crate::personal_facts::recreate_generic_view(pool).await?;
    Ok(())
}

/// Add the zero baseline without changing historical consent/audit. Rebuilding through a
/// transaction-local shadow keeps every statement SQLx-checkable against the final schema;
/// ADD COLUMN cannot be prepared against a schema where the column already exists.
async fn upgrade_personal_capture_revision(
    connection: &mut SqliteConnection,
) -> Result<(), DenError> {
    let columns = sqlx::query_scalar!(
        r#"SELECT CAST(name AS TEXT) AS "name!: String" FROM pragma_table_info('personal_memory_settings')"#,
    )
    .fetch_all(&mut *connection)
    .await?;
    if columns.iter().any(|column| column == "capture_revision") {
        return Ok(());
    }
    sqlx::query!(
        r"CREATE TEMP TABLE personal_memory_settings AS
          SELECT bear_id, person_entity_id, capture_enabled, authority_generation,
                 updated_at, updated_on_bear_id, updated_by_user_id
          FROM main.personal_memory_settings",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query!("DROP TABLE main.personal_memory_settings")
        .execute(&mut *connection)
        .await?;
    sqlx::query!(
        r"CREATE TABLE IF NOT EXISTS main.personal_memory_settings (
            bear_id TEXT NOT NULL,
            person_entity_id TEXT NOT NULL,
            capture_enabled INTEGER NOT NULL CHECK (capture_enabled IN (0, 1)),
            capture_revision INTEGER NOT NULL DEFAULT 0 CHECK (capture_revision >= 0),
            authority_generation INTEGER NOT NULL CHECK (authority_generation > 0),
            updated_at TEXT NOT NULL,
            updated_on_bear_id TEXT NOT NULL,
            updated_by_user_id INTEGER NULL,
            PRIMARY KEY (bear_id, person_entity_id)
        )",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query!(
        r"INSERT INTO main.personal_memory_settings (
            bear_id, person_entity_id, capture_enabled, authority_generation,
            updated_at, updated_on_bear_id, updated_by_user_id
        ) SELECT bear_id, person_entity_id, capture_enabled, authority_generation,
                 updated_at, updated_on_bear_id, updated_by_user_id
          FROM personal_memory_settings",
    )
    .execute(&mut *connection)
    .await?;
    sqlx::query!("DROP TABLE IF EXISTS temp.personal_memory_settings")
        .execute(connection)
        .await?;
    Ok(())
}

/// SQLite cannot relax NOT NULL in place. Rebuild only the protected candidate table;
/// immutable reviews/publications and identity/import audit tables are not rewritten.
async fn upgrade_personal_candidate_sources(pool: &SqlitePool) -> Result<(), DenError> {
    let mut tx = pool.begin().await?;
    // Take the writer fence before inspecting: concurrent store openers must not both rebuild.
    sqlx::query!("UPDATE bear_sequence SET next_sequence = next_sequence WHERE id = 1")
        .execute(&mut *tx)
        .await?;
    upgrade_personal_capture_revision(&mut tx).await?;
    // CAST removes virtual-table column origins, which SQLx cannot resolve via table metadata.
    let columns = sqlx::query_scalar!(
        r#"SELECT CAST(name AS TEXT) AS "name!: String" FROM pragma_table_info('personal_memory_candidates')"#,
    )
    .fetch_all(&mut *tx)
    .await?;
    if !columns.iter().any(|column| column == "source_kind") {
        // A transaction-local TEMP table shadows the canonical name only on this pinned
        // connection. The copy uses columns shared by both schemas, so each statement can
        // be SQLx-checked against the canonical schema without a fake migration-time table.
        sqlx::query!(
            r"CREATE TEMP TABLE personal_memory_candidates AS
              SELECT candidate_id, bear_id, person_entity_id, sequence_no, fact_type, value_text,
                  evidence_kind, retention, source_conversation_id, source_memory_id,
                  source_bear_id, source_user_id, source_binding_generation, state, created_at,
                  withdrawn_at, withdrawn_on_bear_id, withdrawn_by_user_id
              FROM main.personal_memory_candidates",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!("DROP TABLE main.personal_memory_candidates")
            .execute(&mut *tx)
            .await?;
        sqlx::query!(
            r"
            CREATE TABLE IF NOT EXISTS main.personal_memory_candidates (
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
            )
            ",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            r"
            INSERT INTO main.personal_memory_candidates (
                candidate_id, bear_id, person_entity_id, sequence_no, fact_type, value_text,
                evidence_kind, retention, source_conversation_id, source_memory_id,
                source_bear_id, source_user_id, source_binding_generation, state, created_at,
                withdrawn_at, withdrawn_on_bear_id, withdrawn_by_user_id
            )
            SELECT candidate_id, bear_id, person_entity_id, sequence_no, fact_type, value_text,
                evidence_kind, retention, source_conversation_id, source_memory_id,
                source_bear_id, source_user_id, source_binding_generation, state, created_at,
                withdrawn_at, withdrawn_on_bear_id, withdrawn_by_user_id
            FROM personal_memory_candidates
            ",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!("DROP TABLE IF EXISTS temp.personal_memory_candidates")
            .execute(&mut *tx)
            .await?;
        sqlx::query!(
            r"CREATE UNIQUE INDEX IF NOT EXISTS idx_personal_memory_candidates_pending
              ON personal_memory_candidates (bear_id, person_entity_id, source_conversation_id, source_memory_id, fact_type, value_text)
              WHERE state = 'pending'",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            r"CREATE INDEX IF NOT EXISTS idx_personal_memory_candidates_owner
              ON personal_memory_candidates (bear_id, person_entity_id, sequence_no)",
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn add_verified_proposal_hat_column_if_missing(pool: &SqlitePool) -> Result<(), DenError> {
    let columns =
        sqlx::query_scalar::<_, String>("SELECT name FROM pragma_table_info('memory_proposals')")
            .fetch_all(pool)
            .await
            .map_err(|err| DenError::System(format!("inspect memory proposal columns: {err}")))?;
    if !columns.iter().any(|column| column == "target_hat_id") {
        sqlx::query("ALTER TABLE memory_proposals ADD COLUMN target_hat_id TEXT NULL")
            .execute(pool)
            .await
            .map_err(|err| DenError::System(format!("add verified proposal hat column: {err}")))?;
    }
    Ok(())
}

async fn normalize_legacy_import_hashed_kinds(pool: &SqlitePool) -> Result<(), DenError> {
    sqlx::query(
        r"
        UPDATE memory_records
        SET kind = 'note'
        WHERE memory_id LIKE 'legacy-memory-import:%'
          AND kind GLOB 'mem_[0-9a-fA-F]*'
        ",
    )
    .execute(pool)
    .await
    .map_err(|e| DenError::System(format!("normalize legacy import hashed kinds failed: {e}")))?;
    Ok(())
}

/// Add the bi-temporal event-time columns (ADR-0041 / DERIVED_RECALL Phase 3.5) to pre-existing
/// per-Bear SQLite files. Additive and idempotent; `valid_from` defaults to `created_at` on write,
/// `invalid_at` is forward-looking (set on supersession). Recall reads COALESCE(valid_from,created_at).
async fn add_adr0041_record_columns_if_missing(
    pool: &SqlitePool,
    record_columns: &[String],
) -> Result<(), DenError> {
    if !record_columns.iter().any(|c| c == "valid_from") {
        sqlx::query("ALTER TABLE memory_records ADD COLUMN valid_from TEXT NULL")
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("add valid_from column failed: {e}")))?;
    }
    if !record_columns.iter().any(|c| c == "invalid_at") {
        sqlx::query("ALTER TABLE memory_records ADD COLUMN invalid_at TEXT NULL")
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("add invalid_at column failed: {e}")))?;
    }
    if !record_columns.iter().any(|c| c == "salience") {
        sqlx::query(
            "ALTER TABLE memory_records ADD COLUMN salience TEXT NOT NULL DEFAULT 'normal'",
        )
        .execute(pool)
        .await
        .map_err(|e| DenError::System(format!("add salience column failed: {e}")))?;
    }
    Ok(())
}

async fn ensure_memory_harvest_marks(pool: &SqlitePool) -> Result<(), DenError> {
    sqlx::query(
        r"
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
        )
        ",
    )
    .execute(pool)
    .await
    .map_err(|e| DenError::System(format!("create memory_harvest_marks failed: {e}")))?;
    sqlx::query(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_memory_harvest_marks_source ON memory_harvest_marks (bear_id, source_kind, source_ref)",
    )
    .execute(pool)
    .await
    .map_err(|e| DenError::System(format!("index memory_harvest_marks failed: {e}")))?;
    Ok(())
}

/// Drop the legacy `memory_links` base table (record→record provenance, already captured in
/// `memory_promotions`) and (re)create the descriptive ∪ access-bearing read view.
async fn retire_legacy_memory_links_table(pool: &SqlitePool) -> Result<(), DenError> {
    let object_type: Option<String> =
        sqlx::query_scalar("SELECT type FROM sqlite_master WHERE name = 'memory_links'")
            .fetch_optional(pool)
            .await
            .map_err(|e| DenError::System(format!("memory_links object lookup failed: {e}")))?;

    if object_type.as_deref() == Some("table") {
        sqlx::query("DROP TABLE memory_links")
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("drop legacy memory_links failed: {e}")))?;
        sqlx::query(MEMORY_LINKS_VIEW_SQL)
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("create memory_links view failed: {e}")))?;
    }
    Ok(())
}

/// `memory_links` read view (must mirror `schema.sql`).
pub(crate) const MEMORY_LINKS_VIEW_SQL: &str = r"
CREATE VIEW IF NOT EXISTS memory_links AS
    SELECT link_id, bear_id, sequence_no, src_memory_id, entity_id, relation,
           qualifiers_json, author_profile, author_agent_id, confidence, state,
           supersedes_link_id, created_at, 'descriptive' AS class
    FROM memory_relations
    UNION ALL
    SELECT link_id, bear_id, sequence_no, src_memory_id, entity_id, relation,
           qualifiers_json, author_profile, author_agent_id, confidence, state,
           supersedes_link_id, created_at, 'access_bearing' AS class
    FROM memory_access_rules
";

async fn drop_entity_ref_column_if_present(
    pool: &SqlitePool,
    record_columns: &[String],
) -> Result<(), DenError> {
    if record_columns.iter().any(|c| c == "entity_ref") {
        sqlx::query("ALTER TABLE memory_records DROP COLUMN entity_ref")
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("drop entity_ref column failed: {e}")))?;
    }
    Ok(())
}

async fn rebuild_memory_records_scope_vocab(pool: &SqlitePool) -> Result<(), DenError> {
    sqlx::query("BEGIN IMMEDIATE")
        .execute(pool)
        .await
        .map_err(|e| DenError::System(format!("bear sqlite migration begin failed: {e}")))?;

    let migration = async {
        sqlx::query(
            r"
            CREATE TABLE memory_records_new (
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
                valid_from TEXT NULL,
                invalid_at TEXT NULL,
                salience TEXT NOT NULL DEFAULT 'normal',
                CHECK (
                    (scope_type = 'source_local' AND scope_source_kind IN ('conversation', 'work_run', 'intake')
                     AND scope_source_id IS NOT NULL AND scope_hat_id IS NULL AND scope_profile IS NULL)
                    OR (scope_type = 'hat' AND scope_hat_id IS NOT NULL AND scope_source_kind IS NULL
                        AND scope_source_id IS NULL AND scope_profile IS NULL)
                    OR (scope_type IN ('profile_local', 'shared') AND scope_source_kind IS NULL
                        AND scope_source_id IS NULL AND scope_hat_id IS NULL)
                )
            )
            ",
        )
        .execute(pool)
        .await
        .map_err(|e| DenError::System(format!("create memory_records_new failed: {e}")))?;

        sqlx::query(
            r"
            INSERT INTO memory_records_new (
                memory_id, bear_id, sequence_no, scope_type, scope_profile, kind,
                author_profile, author_agent_id, created_at, content_text, metadata_json,
                supersedes_memory_id, visibility, logical_path, work_surface_ref,
                valid_from, invalid_at, salience
            )
            SELECT
                memory_id,
                bear_id,
                sequence_no,
                CASE scope_type WHEN 'role_local' THEN 'profile_local' ELSE scope_type END,
                scope_profile,
                kind,
                author_profile,
                author_agent_id,
                created_at,
                content_text,
                metadata_json,
                supersedes_memory_id,
                visibility,
                logical_path,
                work_surface_ref,
                valid_from,
                invalid_at,
                COALESCE(salience, 'normal')
            FROM memory_records
            ",
        )
        .execute(pool)
        .await
        .map_err(|e| DenError::System(format!("copy memory_records scope vocab failed: {e}")))?;

        sqlx::query("DROP TABLE memory_records")
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("drop legacy memory_records failed: {e}")))?;

        sqlx::query("ALTER TABLE memory_records_new RENAME TO memory_records")
            .execute(pool)
            .await
            .map_err(|e| DenError::System(format!("rename memory_records_new failed: {e}")))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_memory_records_bear_sequence ON memory_records (bear_id, sequence_no)",
        )
        .execute(pool)
        .await
        .map_err(|e| DenError::System(format!("recreate memory_records index failed: {e}")))?;

        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_memory_records_logical_path ON memory_records (bear_id, logical_path)",
        )
        .execute(pool)
        .await
        .map_err(|e| DenError::System(format!("recreate memory_records logical_path index failed: {e}")))?;

        Ok::<(), DenError>(())
    }
    .await;

    match migration {
        Ok(()) => {
            sqlx::query("COMMIT").execute(pool).await.map_err(|e| {
                DenError::System(format!("bear sqlite migration commit failed: {e}"))
            })?;
        }
        Err(err) => {
            let _ = sqlx::query("ROLLBACK").execute(pool).await;
            return Err(err);
        }
    }

    Ok(())
}
