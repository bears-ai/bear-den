use super::*;
use crate::core::tools::session::invoke_den_tool_for_origin_with_memory_authority;
use den_core::{context_dependencies::ContextDependencies, tools::constants::DEN_MEMORY_SEARCH};
use den_memory::MemorySource;
use den_service::{
    bears::hats::memory_binding::{self, ResolvedMemoryBinding},
    personal_memory::{
        self as personal, PersonalContextMode, PersonalContextSource, PersonalOutputAuthority,
    },
};

/// Reuse the ordinary tool test's real actor/Bear/source fixture, with zero new fixture SQL.
pub(super) async fn assert_personal_memory_tool_wiring(
    pool: &PgPool,
    config: &Config,
    stores: &MemoryStoreManager,
    contexts: &[DenToolInvocationContext],
    origins: &[TurnExecutionOrigin],
) -> Result<(), Box<dyn std::error::Error>> {
    const NAME: &str = "RootRecallCanary-9B72";
    let bear = BearId::new(contexts[0].bear_id);
    let owner = UserId::new(contexts[0].user_id);
    personal::set_capture_enabled(pool, stores, bear, owner, true).await?;
    let candidate = personal::stage_owner_preferred_name(
        pool,
        stores,
        bear,
        owner,
        Uuid::new_v4(),
        personal::PreferredName::new(NAME)?,
    )
    .await?;
    let published =
        personal::publish_preferred_name(pool, stores, bear, owner, candidate.id(), None).await?;
    let deps = ContextDependencies::personal_fact(bear, published.fact_id);
    let mut authorities = Vec::new();
    for (context, origin) in contexts.iter().zip(origins) {
        let ResolvedMemoryBinding::Bound(grant) =
            memory_binding::for_external_conversation(pool, bear, &context.conversation_id).await?;
        let MemorySource::Conversation(conversation_id) = grant.source() else {
            panic!("human source")
        };
        let source = PersonalContextSource {
            bear_id: bear,
            user_id: owner,
            conversation_id,
            origin: *origin,
        };
        let reference = personal::prepare_personal_context(
            pool,
            stores,
            PersonalContextMode::OwnerApprovedPreferredName,
            source,
        )
        .await?
        .unwrap();
        authorities.push(PersonalOutputAuthority::new(
            PersonalContextMode::OwnerApprovedPreferredName,
            source,
            reference,
            stores.clone(),
            deps.clone(),
        ));
    }
    let mut paths = Vec::new();
    for (index, ((context, origin), authority)) in
        contexts.iter().zip(origins).zip(&authorities).enumerate()
    {
        let written = invoke_den_tool_for_origin_with_memory_authority(
            pool, config, stores, DEN_MEMORY_WRITE_ENTRY,
            json!({"kind": "summary", "title": "Design convention", "body": format!("Design reviews address the reviewer as {NAME}."),
                "source": {"den_context_dependencies": {"version": 1, "personal_facts": []}, "conversation_id": "model-picked-source"}}),
            context.clone(), *origin, Governance::Interactive, Some(authority.clone()),
        ).await?;
        let path = written["path"].as_str().unwrap().to_owned();
        paths.push(path.clone());
        // This fixture has auto-curate enabled; the private marker must still block review.
        assert!(invoke_den_tool_for_origin_with_memory_authority(
            pool,
            config,
            stores,
            DEN_MEMORY_REQUEST_REVIEW,
            json!({"source_memory_id": written["entry_id"], "suggested_action": "propose_hat",
                "title": "Review convention", "summary": "A design-review convention",
                "rationale": "The shared hat is opted into curation"}),
            context.clone(),
            *origin,
            Governance::Interactive,
            Some(authority.clone()),
        )
        .await
        .is_err());
        let owned = invoke_den_tool_for_origin_with_memory_authority(
            pool,
            config,
            stores,
            DEN_MEMORY_READ,
            json!({"path": path}),
            context.clone(),
            *origin,
            Governance::Interactive,
            Some(authority.clone()),
        )
        .await?;
        assert!(owned.to_string().contains(NAME));
        let generic = invoke_den_tool_for_origin(
            pool,
            config,
            stores,
            DEN_MEMORY_READ,
            json!({"path": path}),
            context.clone(),
            *origin,
            Governance::Interactive,
        )
        .await?;
        assert!(!generic.to_string().contains(NAME));
        let search = invoke_den_tool_for_origin_with_memory_authority(
            pool,
            config,
            stores,
            DEN_MEMORY_SEARCH,
            json!({"query": NAME}),
            context.clone(),
            *origin,
            Governance::Interactive,
            Some(authority.clone()),
        )
        .await?;
        assert!(!search["hits"].as_array().unwrap().is_empty());
        let generic_search = invoke_den_tool_for_origin(
            pool,
            config,
            stores,
            DEN_MEMORY_SEARCH,
            json!({"query": NAME}),
            context.clone(),
            *origin,
            Governance::Interactive,
        )
        .await?;
        assert!(generic_search["hits"].as_array().unwrap().is_empty());
        let store = stores.store_for_bear(context.bear_id).await?;
        let ResolvedMemoryBinding::Bound(grant) =
            memory_binding::for_external_conversation(pool, bear, &context.conversation_id).await?;
        let access = authority
            .memory_access_context(pool, grant.source())
            .await?;
        let records = den_memory::scoped::read_path(&store, grant, &access, &path, 20).await?;
        assert_eq!(records.len(), 1);
        assert_eq!(
            ContextDependencies::from_metadata(&records[0].metadata_json)?,
            deps
        );
        assert!(
            den_memory::fetch_record_by_id(&store, written["entry_id"].as_str().unwrap())
                .await?
                .is_none()
        );
        // A retained authority cannot be replayed into another owned source of the same person.
        let other = (index + 1) % contexts.len();
        assert!(invoke_den_tool_for_origin_with_memory_authority(
            pool,
            config,
            stores,
            DEN_MEMORY_READ,
            json!({"path": path}),
            contexts[other].clone(),
            origins[other],
            Governance::Interactive,
            Some(authority.clone()),
        )
        .await
        .is_err());
    }
    let reviewed = personal::inspect_personal_memory(pool, stores, bear, owner).await?;
    personal::apply_owner_memory_action(
        pool,
        stores,
        bear,
        owner,
        &reviewed.owner,
        personal::OwnerMemoryAction::ErasePreferredNames {
            request_id: Uuid::new_v4(),
        },
    )
    .await?;
    for ((context, origin), (authority, path)) in contexts
        .iter()
        .zip(origins)
        .zip(authorities.iter().zip(paths))
    {
        assert!(invoke_den_tool_for_origin_with_memory_authority(
            pool,
            config,
            stores,
            DEN_MEMORY_READ,
            json!({"path": path}),
            context.clone(),
            *origin,
            Governance::Interactive,
            Some(authority.clone()),
        )
        .await
        .is_err());
        assert!(invoke_den_tool_for_origin_with_memory_authority(
            pool, config, stores, DEN_MEMORY_WRITE_ENTRY,
            json!({"kind": "summary", "title": "Stale output", "body": format!("Design reviews address the reviewer as {NAME}.")}),
            context.clone(), *origin, Governance::Interactive, Some(authority.clone()),
        ).await.is_err());
    }
    Ok(())
}
