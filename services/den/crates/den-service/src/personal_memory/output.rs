//! Revocable output authority. Database fences cover local writes, never provider I/O.
use std::{fmt, future::Future, pin::Pin};

use den_core::{
    context_dependencies::ContextDependencies, tools::memory::RoleMemoryEntryWrite, DenError,
};
use den_memory::{
    personal_facts::{self, PersonalFactVersion},
    tools::SqliteMemoryEntryWrite,
    AccessContext, AuthenticatedUserEntity, MemoryRecordRow, MemorySource, MemoryStoreManager,
};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use super::context::{self, PersonalContextMode, PersonalContextReference, PersonalContextSource};

#[cfg(test)]
#[path = "tests/memory_output.rs"]
mod memory_tests;
#[cfg(test)]
use super::tests::support as test_support;
#[cfg(test)]
#[path = "tests/output.rs"]
mod tests;

#[derive(Clone)]
pub struct PersonalOutputAuthority {
    mode: PersonalContextMode,
    source: PersonalContextSource,
    reference: PersonalContextReference,
    stores: MemoryStoreManager,
    dependencies: ContextDependencies,
}

pub fn output_authorization_denied() -> DenError {
    DenError::Authorization(
        "Protected output persistence is unavailable or no longer authorized.".into(),
    )
}

impl fmt::Debug for PersonalOutputAuthority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PersonalOutputAuthority([redacted])")
    }
}

impl PersonalOutputAuthority {
    pub fn new(
        mode: PersonalContextMode,
        source: PersonalContextSource,
        reference: PersonalContextReference,
        stores: MemoryStoreManager,
        dependencies: ContextDependencies,
    ) -> Self {
        Self {
            mode,
            source,
            reference,
            stores,
            dependencies,
        }
    }

    pub fn dependencies(&self) -> &ContextDependencies {
        &self.dependencies
    }

    /// Expands the set to validate, never the rights granted by the retained reference.
    pub fn with_context_dependencies(mut self, dependencies: &ContextDependencies) -> Self {
        self.dependencies.union_from(dependencies);
        self
    }

    pub fn require_conversation(&self, conversation_id: Uuid) -> Result<(), DenError> {
        if self.source.conversation_id != conversation_id {
            return Err(output_authorization_denied());
        }
        Ok(())
    }

    pub fn require_destination(
        &self,
        bear_id: Uuid,
        user_id: Option<i32>,
        conversation_id: Option<Uuid>,
    ) -> Result<(), DenError> {
        if self.source.bear_id.as_uuid() != bear_id
            || user_id != Some(self.source.user_id.get())
            || conversation_id.is_some_and(|id| id != self.source.conversation_id)
        {
            return Err(output_authorization_denied());
        }
        Ok(())
    }

    /// Retained snapshot only, never a new identity resolution or a standalone access grant.
    pub fn retained_binding(&self) -> &AuthenticatedUserEntity {
        &self.reference.binding
    }

    pub fn expected_head(&self) -> Option<PersonalFactVersion> {
        self.reference
            .expected
            .map(|(fact_id, state)| PersonalFactVersion { fact_id, state })
    }

    fn require_memory_source(&self, source: MemorySource) -> Result<(), DenError> {
        if self.mode == PersonalContextMode::DefaultDisabled
            || !matches!(source, MemorySource::Conversation(id) if id == self.source.conversation_id)
        {
            return Err(output_authorization_denied());
        }
        context::require_reference_source(self.source, &self.reference)
    }

    /// Check current source rights and return access built from the OLD retained binding.
    /// Per-record dependency checks remain in den-memory; this does not create a read lease.
    pub async fn memory_access_context(
        &self,
        pool: &PgPool,
        source: MemorySource,
    ) -> Result<AccessContext, DenError> {
        self.require_memory_source(source)?;
        context::authorize_personal_context_dependencies(
            pool,
            &self.stores,
            self.mode,
            self.source,
            &self.reference,
            &self.dependencies,
        )
        .await?;
        Ok(AccessContext::for_authenticated_user(
            self.retained_binding(),
        ))
    }

    /// The memory append owns its SQLite writer transaction: do NOT nest this in `with_pg`.
    /// PG source rights remain locked through the append, including caller cancellation.
    pub async fn append_personal_context_record(
        &self,
        pool: &PgPool,
        source: MemorySource,
        author_profile: &str,
        entry: RoleMemoryEntryWrite,
    ) -> Result<MemoryRecordRow, DenError> {
        self.require_memory_source(source)?;
        let authority = self.clone();
        let pool = pool.clone();
        let author_profile = author_profile.to_owned();
        tokio::spawn(async move {
            let locked = context::lock_context_rights(&pool, authority.source).await?;
            let store = authority
                .stores
                .store_for_bear(authority.source.bear_id.as_uuid())
                .await?;
            let row = store
                .append_personal_context_record(
                    authority.retained_binding(),
                    authority.expected_head(),
                    authority.source.conversation_id,
                    &author_profile,
                    SqliteMemoryEntryWrite {
                        kind: &entry.kind,
                        title: &entry.title,
                        body: &entry.body,
                        tags: &entry.tags,
                        refs: entry.refs,
                        lifecycle: entry.lifecycle,
                        source: entry.source,
                        author: entry.author,
                    },
                    &authority.dependencies,
                )
                .await;
            drop(locked);
            row
        })
        .await
        .map_err(|_| {
            DenError::System(
                "Protected memory append did not finish; inspect the owned source before retrying."
                    .into(),
            )
        })?
    }

    pub async fn with_pg<T, F>(&self, pool: &PgPool, callback: F) -> Result<T, DenError>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(
                &'a mut PgConnection,
            )
                -> Pin<Box<dyn Future<Output = Result<T, DenError>> + Send + 'a>>
            + Send
            + 'static,
    {
        let authority = self.clone();
        let pool = pool.clone();
        // Cancellation must not release SQLite before a possibly committed PG write settles.
        tokio::spawn(async move {
            if authority.mode == PersonalContextMode::DefaultDisabled {
                return Err(output_authorization_denied());
            }
            context::require_reference_source(authority.source, &authority.reference)?;
            let mut fact_ids = Vec::new();
            for (bear_id, fact_id) in authority.dependencies.personal_facts() {
                if bear_id != authority.source.bear_id {
                    return Err(output_authorization_denied());
                }
                fact_ids.push(fact_id);
            }
            let mut locked = context::lock_context_rights(&pool, authority.source).await?;
            let store = authority
                .stores
                .store_for_bear(authority.source.bear_id.as_uuid())
                .await?;
            let expected = authority
                .reference
                .expected
                .map(|(fact_id, state)| PersonalFactVersion { fact_id, state });
            let fence = personal_facts::lock_personal_fact_dependencies_for_output(
                &store,
                &authority.reference.binding,
                expected,
                &fact_ids,
            )
            .await?;
            let result = callback(locked.connection()).await;
            match result {
                Ok(value) => {
                    let committed = locked.commit().await;
                    let finished = fence.finish().await;
                    committed?;
                    finished?;
                    Ok(value)
                }
                Err(error) => {
                    drop(locked);
                    fence.finish().await?;
                    Err(error)
                }
            }
        })
        .await
        .map_err(|_| {
            DenError::System("Protected output persistence did not finish; retry safely.".into())
        })?
    }
}
