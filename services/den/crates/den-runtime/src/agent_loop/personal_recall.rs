//! Request-local preferred-name context. Retained state contains locators, never name bodies.

use std::{fmt, future::Future, pin::Pin, sync::Arc};

use den_core::{
    context_dependencies::ContextDependencies, ids::UserId, DenError, TurnExecutionOrigin,
};
use den_llm::{LlmSendAuthorizer, LlmSendPolicy};
use den_memory::MemoryStoreManager;
use den_service::{
    bears::hats::turn_binding::NativeTurnSource,
    personal_memory::{
        authorize_personal_context_dependencies, authorize_personal_context_replay,
        prepare_personal_context, render_personal_context, revalidate_personal_context_reference,
        PersonalContextMode, PersonalContextReference, PersonalContextSource,
        PersonalOutputAuthority, PersonalReplayDisposition, RenderedPersonalContext,
    },
};
use sqlx::PgPool;

use super::{
    source_admission::{require_ordinary_session_source, OrdinarySessionSource},
    AgentLoopSession,
};

#[derive(Clone)]
pub struct RuntimePersonalRecall(Arc<PersonalRecallInner>);

#[derive(Clone)]
struct PersonalRecallInner {
    pool: PgPool,
    stores: MemoryStoreManager,
    source: PersonalContextSource,
    external_conversation_id: String,
    client_session_id: String,
    reference: PersonalContextReference,
    mode: PersonalContextMode,
    dependencies: ContextDependencies,
}

impl fmt::Debug for RuntimePersonalRecall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RuntimePersonalRecall([redacted])")
    }
}

pub(crate) fn is_human_origin(origin: TurnExecutionOrigin) -> bool {
    matches!(
        origin,
        TurnExecutionOrigin::ChannelConversation
            | TurnExecutionOrigin::BrowserTaskSession
            | TurnExecutionOrigin::ArmatureConversation(_)
    )
}

fn denied() -> DenError {
    DenError::Authorization(
        "Personal recall no longer matches its authorized runtime source.".into(),
    )
}

impl RuntimePersonalRecall {
    /// Resolve the canonical source before allocating or retaining a personal binding.
    pub(crate) async fn prepare(
        pool: &PgPool,
        stores: &MemoryStoreManager,
        mode: PersonalContextMode,
        session: OrdinarySessionSource<'_>,
    ) -> Result<Option<Self>, DenError> {
        if mode == PersonalContextMode::DefaultDisabled || !is_human_origin(session.origin) {
            return Ok(None);
        }
        let NativeTurnSource::Conversation(conversation_id) =
            require_ordinary_session_source(pool, session).await?
        else {
            return Err(denied());
        };
        let source = PersonalContextSource {
            bear_id: session.bear_id.into(),
            user_id: UserId::new(session.user_id.ok_or_else(denied)?),
            conversation_id,
            origin: session.origin,
        };
        let reference = prepare_personal_context(pool, stores, mode, source)
            .await?
            .ok_or_else(denied)?;
        let dependencies = reference
            .active_fact_id()
            .map(|fact_id| ContextDependencies::personal_fact(source.bear_id, fact_id))
            .unwrap_or_default();
        Ok(Some(Self(Arc::new(PersonalRecallInner {
            pool: pool.clone(),
            stores: stores.clone(),
            source,
            external_conversation_id: session.conversation_id.to_owned(),
            client_session_id: session.client_session_id.to_owned(),
            reference,
            mode,
            dependencies,
        }))))
    }

    pub fn dependencies(&self) -> &ContextDependencies {
        &self.0.dependencies
    }

    pub(crate) fn with_dependencies(&self, dependencies: &ContextDependencies) -> Self {
        let mut inner = (*self.0).clone();
        inner.dependencies.union_from(dependencies);
        Self(Arc::new(inner))
    }

    pub(crate) fn require_matches(
        &self,
        session: OrdinarySessionSource<'_>,
    ) -> Result<(), DenError> {
        if self.0.source.bear_id.as_uuid() != session.bear_id
            || Some(self.0.source.user_id.get()) != session.user_id
            || self.0.source.origin != session.origin
            || self.0.external_conversation_id != session.conversation_id
            || self.0.client_session_id != session.client_session_id
            || session.work_run_id.is_some()
        {
            return Err(denied());
        }
        Ok(())
    }

    pub(crate) async fn authorize_source(
        &self,
        source: NativeTurnSource,
        dependencies: &ContextDependencies,
    ) -> Result<(), DenError> {
        if !matches!(source, NativeTurnSource::Conversation(id) if id == self.0.source.conversation_id)
        {
            return Err(denied());
        }
        let inner = &self.0;
        // Empty/inactive snapshots must also detect head and identity-generation changes.
        revalidate_personal_context_reference(
            &inner.pool,
            &inner.stores,
            inner.mode,
            inner.source,
            &inner.reference,
        )
        .await?;
        let mut dependencies = dependencies.clone();
        dependencies.union_from(&inner.dependencies);
        authorize_personal_context_dependencies(
            &inner.pool,
            &inner.stores,
            inner.mode,
            inner.source,
            &inner.reference,
            &dependencies,
        )
        .await
    }

    pub(crate) async fn authorize_replay(
        &self,
        dependencies: &ContextDependencies,
    ) -> Result<PersonalReplayDisposition, DenError> {
        let inner = &self.0;
        authorize_personal_context_replay(
            &inner.pool,
            &inner.stores,
            inner.mode,
            inner.source,
            &inner.reference,
            dependencies,
        )
        .await
    }

    pub(crate) async fn render(&self) -> Result<Option<RenderedPersonalContext>, DenError> {
        let inner = &self.0;
        render_personal_context(
            &inner.pool,
            &inner.stores,
            inner.mode,
            inner.source,
            &inner.reference,
        )
        .await
    }

    pub fn output_authority(&self) -> Option<PersonalOutputAuthority> {
        let inner = &self.0;
        (!inner.dependencies.is_empty()).then(|| {
            PersonalOutputAuthority::new(
                inner.mode,
                inner.source,
                inner.reference.clone(),
                inner.stores.clone(),
                inner.dependencies.clone(),
            )
        })
    }
}

#[derive(Debug)]
struct PersonalSendGuard {
    recall: RuntimePersonalRecall,
    profile: den_core::execution_context::RuntimeContextLabel,
    dependencies: ContextDependencies,
}

impl LlmSendAuthorizer for PersonalSendGuard {
    fn authorize(&self) -> Pin<Box<dyn Future<Output = Result<(), DenError>> + Send + '_>> {
        Box::pin(async move {
            let inner = &self.recall.0;
            // Deliberately empty: avoid recursive personal admission while resolving live source.
            let empty = ContextDependencies::default();
            let source = require_ordinary_session_source(
                &inner.pool,
                OrdinarySessionSource {
                    bear_id: inner.source.bear_id.as_uuid(),
                    user_id: Some(inner.source.user_id.get()),
                    origin: inner.source.origin,
                    profile: self.profile,
                    conversation_id: &inner.external_conversation_id,
                    client_session_id: &inner.client_session_id,
                    work_run_id: None,
                    context_dependencies: &empty,
                    personal_recall: None,
                },
            )
            .await?;
            self.recall
                .authorize_source(source, &self.dependencies)
                .await
        })
    }
}

pub(crate) fn send_policy(session: &AgentLoopSession) -> LlmSendPolicy {
    match session.personal_recall.as_ref() {
        Some(recall) => LlmSendPolicy::Authorized(Arc::new(PersonalSendGuard {
            recall: recall.clone(),
            profile: session.profile,
            dependencies: session.context_dependencies.clone(),
        })),
        None => LlmSendPolicy::Standard,
    }
}

/// Private text belongs only to a newly built request, never the reusable session prompt.
pub(crate) async fn request_messages(
    session: &AgentLoopSession,
    mut messages: Vec<crate::llm::ChatMessage>,
) -> Result<(Vec<crate::llm::ChatMessage>, u32), DenError> {
    let rendered = match session.personal_recall.as_ref() {
        Some(recall) => recall.render().await?,
        None => None,
    };
    let chars = rendered.as_ref().map_or(0, |text| text.char_count() as u32);
    if let Some(rendered) = rendered {
        messages.insert(
            0,
            crate::llm::ChatMessage {
                role: "system".into(),
                content: Some(rendered.as_str().to_owned()),
                tool_call_id: None,
                name: None,
                tool_calls: None,
            },
        );
    }
    Ok((messages, chars))
}

pub(crate) fn bypass_compaction(session: &AgentLoopSession) -> bool {
    session.protected_history
        || !session.context_dependencies.is_empty()
        || session
            .personal_recall
            .as_ref()
            .is_some_and(|recall| !recall.dependencies().is_empty())
}

#[cfg(test)]
mod tests;
