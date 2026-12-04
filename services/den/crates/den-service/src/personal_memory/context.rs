//! Server-only preferred-name rendering, retained-reference authority and dependency replay.

mod render;
#[cfg(test)]
mod tests;
mod types;

pub use types::{
    PersonalContextMode, PersonalContextReference, PersonalContextSource,
    PersonalReplayDisposition, RenderedPersonalContext,
};

use den_core::{context_dependencies::ContextDependencies, DenError, TurnExecutionOrigin};
use den_memory::{
    personal_facts::{
        self, PersonalFactClassification, PersonalFactId, PersonalFactState, PersonalFactVersion,
    },
    resolve_authenticated_user_entity, MemoryStoreManager,
};
use sqlx::PgPool;

use super::authority;

fn unauthorized() -> DenError {
    DenError::Authorization("Personal-memory context is stale or no longer authorized.".into())
}

fn require_human_conversation(source: PersonalContextSource) -> Result<(), DenError> {
    match source.origin {
        TurnExecutionOrigin::ChannelConversation
        | TurnExecutionOrigin::BrowserTaskSession
        | TurnExecutionOrigin::ArmatureConversation(_) => Ok(()),
        TurnExecutionOrigin::AuthorizedWorkRun(_)
        | TurnExecutionOrigin::InternalCuration
        | TurnExecutionOrigin::InboundObservation => Err(unauthorized()),
    }
}

pub(super) fn require_reference_source(
    source: PersonalContextSource,
    reference: &PersonalContextReference,
) -> Result<(), DenError> {
    require_human_conversation(source)?;
    if source != reference.source
        || reference.binding.bear_id() != source.bear_id
        || reference.binding.user_id() != source.user_id
    {
        return Err(unauthorized());
    }
    Ok(())
}

pub(super) fn require_active_context_head(
    expected: Option<(PersonalFactId, PersonalFactState)>,
) -> Result<(), DenError> {
    match expected {
        Some((_, PersonalFactState::Active)) => Ok(()),
        _ => Err(unauthorized()),
    }
}

pub(super) async fn lock_context_rights(
    pool: &PgPool,
    source: PersonalContextSource,
) -> Result<authority::LockedMember, DenError> {
    let mut locked = authority::lock_member(pool, source.bear_id, source.user_id).await?;
    if let Err(error) = locked.lock_owned_conversation(source.conversation_id).await {
        locked.rollback().await?;
        return Err(error);
    }
    Ok(locked)
}

/// Snapshot only a trusted human's owned active conversation, exact binding and current head.
///
/// Disabled mode returns before any I/O or identity allocation. Enabled preparation resolves
/// the binding once and reads the head with that same binding; no preferred-name value is
/// retained in the reference. Rights locks remain held through completion if the caller
/// cancels, since identity resolution may allocate a binding. This does not enable inference,
/// recall, capture, or publication, and the returned reference is not an access grant.
pub async fn prepare_personal_context(
    pool: &PgPool,
    stores: &MemoryStoreManager,
    mode: PersonalContextMode,
    source: PersonalContextSource,
) -> Result<Option<PersonalContextReference>, DenError> {
    if mode == PersonalContextMode::DefaultDisabled {
        return Ok(None);
    }
    require_human_conversation(source)?;
    let pool = pool.clone();
    let stores = stores.clone();
    tokio::spawn(async move {
        let locked = lock_context_rights(&pool, source).await?;
        let result = async {
            let store = stores.store_for_bear(source.bear_id.as_uuid()).await?;
            let binding = resolve_authenticated_user_entity(&store, source.user_id).await?;
            let head = personal_facts::current_preferred_name(&store, &binding).await?;
            let reference = PersonalContextReference {
                source,
                binding,
                expected: head.as_ref().map(|head| (head.fact_id, head.state)),
            };
            Ok(Some(reference))
        }
        .await;
        locked.finish_read(result).await
    })
    .await
    .map_err(|_| {
        DenError::System(
            "Personal-memory context preparation is unavailable; retry preparation.".into(),
        )
    })?
}

/// Check freshness of an active retained reference without reading a name or rendering text.
///
/// Disabled mode, a source mismatch, a nonhuman origin or an inactive snapshot denies before
/// I/O. Current rights and the OLD binding's generation and exact head ID/state are rechecked;
/// this never prepares a replacement identity or selects a newer fact. All locks are released
/// before returning. Success is an observation, not a provider lease or an in-flight safeguard.
/// No inference or private-context consumer is enabled by this API.
pub async fn revalidate_personal_context(
    pool: &PgPool,
    stores: &MemoryStoreManager,
    mode: PersonalContextMode,
    source: PersonalContextSource,
    reference: &PersonalContextReference,
) -> Result<(), DenError> {
    if mode == PersonalContextMode::DefaultDisabled {
        return Err(unauthorized());
    }
    require_reference_source(source, reference)?;
    require_active_context_head(reference.expected)?;
    revalidate_personal_context_reference(pool, stores, mode, source, reference).await
}

/// Recheck source rights, binding generation and exact head, including empty/inactive snapshots.
/// Success validates only the retained reference; it does not grant active fact reuse.
/// Disabled mode denies before I/O, and stale references are never silently replaced.
pub async fn revalidate_personal_context_reference(
    pool: &PgPool,
    stores: &MemoryStoreManager,
    mode: PersonalContextMode,
    source: PersonalContextSource,
    reference: &PersonalContextReference,
) -> Result<(), DenError> {
    if mode == PersonalContextMode::DefaultDisabled {
        return Err(unauthorized());
    }
    authorize_personal_context_replay(
        pool,
        stores,
        mode,
        source,
        reference,
        &ContextDependencies::default(),
    )
    .await?;
    Ok(())
}

/// Authorize whole-row/tool-chain replay against the current owner and exact retained snapshot.
/// Owned obsolete dependencies omit the artifact; unknown/foreign dependencies always deny,
/// even in a union containing obsolete owned facts. No bodies are read or text scanned.
/// Enabled checks validate even empty dependencies against the retained source/binding/head.
/// Disabled mode permits only unrestricted (empty) dependencies, without I/O.
/// Locks are released before return; this observation is not an inference/revocation lease.
pub async fn authorize_personal_context_replay(
    pool: &PgPool,
    stores: &MemoryStoreManager,
    mode: PersonalContextMode,
    source: PersonalContextSource,
    reference: &PersonalContextReference,
    dependencies: &ContextDependencies,
) -> Result<PersonalReplayDisposition, DenError> {
    if mode == PersonalContextMode::DefaultDisabled {
        dependencies.require_unrestricted_reuse()?;
        return Ok(PersonalReplayDisposition::Replay);
    }
    require_reference_source(source, reference)?;
    let mut fact_ids = Vec::new();
    for (bear_id, fact_id) in dependencies.personal_facts() {
        if bear_id != source.bear_id {
            return Err(unauthorized());
        }
        fact_ids.push(fact_id);
    }
    let pool = pool.clone();
    let stores = stores.clone();
    let reference = reference.clone();
    tokio::spawn(async move {
        let locked = lock_context_rights(&pool, source).await?;
        let result = async {
            let store = stores.store_for_bear(source.bear_id.as_uuid()).await?;
            let expected = reference
                .expected
                .map(|(fact_id, state)| PersonalFactVersion { fact_id, state });
            let classifications = personal_facts::classify_personal_fact_dependencies(
                &store,
                &reference.binding,
                expected,
                &fact_ids,
            )
            .await?;
            let mut disposition = PersonalReplayDisposition::Replay;
            for classification in classifications {
                match classification {
                    PersonalFactClassification::NotOwned => return Err(unauthorized()),
                    PersonalFactClassification::InactiveOwned => {
                        disposition = PersonalReplayDisposition::OmitObsolete;
                    }
                    PersonalFactClassification::CurrentOwned => {}
                }
            }
            Ok(disposition)
        }
        .await;
        locked.finish_read(result).await
    })
    .await
    .map_err(|_| {
        DenError::System(
            "Personal-memory context authorization is unavailable; retry the check.".into(),
        )
    })?
}

/// Final current-use guard: every protected dependency must still be current and owned.
/// Unlike replay, obsolete owned dependencies deny rather than authorize an omission.
/// An empty dependency set validates the enabled reference without claiming an active grant.
pub async fn authorize_personal_context_dependencies(
    pool: &PgPool,
    stores: &MemoryStoreManager,
    mode: PersonalContextMode,
    source: PersonalContextSource,
    reference: &PersonalContextReference,
    dependencies: &ContextDependencies,
) -> Result<(), DenError> {
    match authorize_personal_context_replay(pool, stores, mode, source, reference, dependencies)
        .await?
    {
        PersonalReplayDisposition::Replay => Ok(()),
        PersonalReplayDisposition::OmitObsolete => Err(unauthorized()),
    }
}

/// Revalidate a reference and render only its still-current, eligible active name.
///
/// Disabled mode returns before any I/O, including for an existing reference. Source rights
/// are checked afresh, while SQLite reads use the OLD retained binding so reconnecting the
/// same account/person tuple cannot revive an old-generation reference. Any head ID/state
/// transition requires new preparation, even when the old or new head has no value.
/// The owning task releases all locks before returning: rendered text is not a provider lease
/// and does not address in-flight requests, transcript replay or secondary-output removal.
pub async fn render_personal_context(
    pool: &PgPool,
    stores: &MemoryStoreManager,
    mode: PersonalContextMode,
    source: PersonalContextSource,
    reference: &PersonalContextReference,
) -> Result<Option<RenderedPersonalContext>, DenError> {
    if mode == PersonalContextMode::DefaultDisabled {
        return Ok(None);
    }
    require_reference_source(source, reference)?;
    let pool = pool.clone();
    let stores = stores.clone();
    let reference = reference.clone();
    tokio::spawn(async move {
        let locked = lock_context_rights(&pool, source).await?;
        let result = async {
            let store = stores.store_for_bear(source.bear_id.as_uuid()).await?;
            let head = personal_facts::current_preferred_name(&store, &reference.binding).await?;
            if head.as_ref().map(|head| (head.fact_id, head.state)) != reference.expected {
                return Err(unauthorized());
            }
            let rendered = match head {
                Some(head) if head.state == PersonalFactState::Active => head
                    .preferred_name
                    .as_ref()
                    .map(render::render_name)
                    .transpose(),
                _ => Ok(None),
            };
            rendered
        }
        .await;
        locked.finish_read(result).await
    })
    .await
    .map_err(|_| {
        DenError::System("Personal-memory context rendering is unavailable; retry the read.".into())
    })?
}
