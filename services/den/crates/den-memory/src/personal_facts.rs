//! Owner-approved, atomic personal fact publication. Not a model tool or automatic Curate lane.
//!
//! Canonical bodies live in `memory_records`; every version is permanently classified and
//! created together with its subject, audience, and immutable publication decision. Generic
//! readers must use `generic_memory_records`, never infer access from Bear-admin membership.

mod read;
mod retract;
mod types;
mod write;

pub use read::{
    classify_personal_fact_dependencies, current_preferred_name, current_preferred_name_version,
    lock_personal_fact_dependencies_for_output,
};
pub use retract::retract_preferred_name;
pub use types::{
    PersonalFactClassification, PersonalFactHead, PersonalFactId, PersonalFactOutputFence,
    PersonalFactState, PersonalFactVersion, PublicationReceipt,
};
pub use write::publish_preferred_name;

pub(crate) use read::{ensure_generic_mutation_allowed, publication, publication_access};
pub(crate) use retract::retract_for_capture_disable;

/// The v4/v5 canonical definition is accepted only by the read-only import gate;
/// migration replaces it before the imported store becomes available to readers.
pub(crate) const LEGACY_GENERIC_MEMORY_RECORDS_VIEW_SQL: &str = r"
CREATE VIEW IF NOT EXISTS generic_memory_records AS
    SELECT r.* FROM memory_records r
    WHERE NOT EXISTS (
        SELECT 1 FROM memory_access_rules a
        WHERE a.bear_id = r.bear_id AND a.src_memory_id = r.memory_id
    ) AND NOT EXISTS (
        SELECT 1 FROM personal_memory_publications p
        WHERE p.bear_id = r.bear_id AND p.memory_id = r.memory_id
    )
";

/// V6 protects erased source evidence but not dependency-marked derived notes.
/// Accept only at the read-only import gate; migration replaces it with the v7 definition.
pub(crate) const V6_GENERIC_MEMORY_RECORDS_VIEW_SQL: &str = r"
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
    )
";

/// V7 excludes every dependency declaration from generic reads, including empty/invalid ones.
pub(crate) const GENERIC_MEMORY_RECORDS_VIEW_SQL: &str = r"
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
        ELSE 0 END
";

/// Current-only, body-free dependency check on the caller's existing transaction.
/// Preferred-name v1 has exactly one current eligible fact per owner: every dependency
/// must name that same active head. No raw locator can establish ownership or generation.
pub(crate) async fn require_current_context_dependencies_on(
    connection: &mut sqlx::SqliteConnection,
    store: &crate::BearMemoryStore,
    binding: &crate::AuthenticatedUserEntity,
    expected_head: Option<PersonalFactVersion>,
    dependencies: &den_core::context_dependencies::ContextDependencies,
) -> Result<(), den_core::DenError> {
    crate::personal_candidates::ensure_current(connection, store, binding).await?;
    let bear_id = store.bear_id().to_string();
    let current = publication(connection, &bear_id, Some(binding.entity_id()), None, None)
        .await?
        .map(|row| {
            Ok::<_, den_core::DenError>(PersonalFactVersion {
                fact_id: PersonalFactId(
                    uuid::Uuid::parse_str(&row.memory_id).map_err(|_| read::invalid())?,
                ),
                state: if row.retracted {
                    PersonalFactState::Retracted
                } else if row.eligible {
                    PersonalFactState::Active
                } else {
                    PersonalFactState::Suppressed
                },
            })
        })
        .transpose()?;
    if current != expected_head {
        return Err(read::invalid());
    }
    for (bear, fact_id) in dependencies.personal_facts() {
        if bear != binding.bear_id()
            || current
                != Some(PersonalFactVersion {
                    fact_id,
                    state: PersonalFactState::Active,
                })
        {
            return Err(read::invalid());
        }
    }
    Ok(())
}

pub(crate) async fn recreate_generic_view(
    pool: &sqlx::SqlitePool,
) -> Result<(), den_core::DenError> {
    let mut tx = pool.begin().await?;
    sqlx::query!("DROP VIEW IF EXISTS generic_memory_records")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        r"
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
                ELSE 0 END
        ",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests;
