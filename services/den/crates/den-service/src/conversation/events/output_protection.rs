//! A typed output snapshot shared by transcript and transport persistence owners.
use den_core::{context_dependencies::ContextDependencies, DenError};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    conversation::{
        message_types::ConversationMessageWrite,
        persistence::{self, AppendedConversationMessage},
    },
    personal_memory::PersonalOutputAuthority,
};

#[derive(Clone, Debug, Default)]
pub struct ConversationOutputProtection {
    dependencies: ContextDependencies,
    authority: Option<PersonalOutputAuthority>,
    invalid: bool,
}

fn denied() -> DenError {
    DenError::Authorization(
        "Protected output persistence is unavailable or no longer authorized.".into(),
    )
}

impl ConversationOutputProtection {
    pub fn new(
        mut dependencies: ContextDependencies,
        authority: Option<PersonalOutputAuthority>,
    ) -> Self {
        if let Some(authority) = &authority {
            dependencies.union_from(authority.dependencies());
        }
        Self {
            dependencies,
            authority,
            invalid: false,
        }
    }

    pub fn dependencies(&self) -> &ContextDependencies {
        &self.dependencies
    }

    pub fn invalidate(&mut self) {
        self.invalid = true;
    }

    pub fn is_protected(&self) -> bool {
        self.invalid
            || !self.dependencies.is_empty()
            || self
                .authority
                .as_ref()
                .is_some_and(|authority| !authority.dependencies().is_empty())
    }

    pub fn with_context_dependencies(mut self, dependencies: &ContextDependencies) -> Self {
        self.dependencies.union_from(dependencies);
        self
    }

    pub fn with_personal_output_authority(
        mut self,
        authority: Option<PersonalOutputAuthority>,
    ) -> Self {
        if let Some(authority) = &authority {
            self.dependencies.union_from(authority.dependencies());
        }
        self.authority = authority;
        self
    }

    /// Only typed runtime metadata may update this projection. An incomplete update poisons it.
    pub fn observe(
        &mut self,
        dependencies: &ContextDependencies,
        authority: Option<PersonalOutputAuthority>,
    ) -> Result<(), DenError> {
        self.dependencies.union_from(dependencies);
        if !self.dependencies.is_empty() && authority.is_none() {
            self.invalid = true;
        }
        if let Some(authority) = authority {
            self.dependencies.union_from(authority.dependencies());
            self.authority = Some(authority);
        }
        self.authority_for_write().map(|_| ())
    }

    pub fn union_from(&mut self, other: &Self) -> Result<(), DenError> {
        self.invalid |= other.invalid;
        self.observe(&other.dependencies, other.authority.clone())
    }

    pub fn authority_for_write(&self) -> Result<Option<PersonalOutputAuthority>, DenError> {
        if self.invalid {
            return Err(denied());
        }
        match &self.authority {
            Some(authority) => Ok(Some(
                authority
                    .clone()
                    .with_context_dependencies(&self.dependencies),
            )),
            None if self.dependencies.is_empty() => Ok(None),
            None => Err(denied()),
        }
    }

    pub fn effective_dependencies(&self) -> Result<ContextDependencies, DenError> {
        let authority = self.authority_for_write()?;
        let mut known = self.dependencies.clone();
        if let Some(authority) = authority {
            known.union_from(authority.dependencies());
        }
        Ok(known)
    }

    /// Reject caller-provided locators outside the explicit server-owned snapshot.
    pub fn protect_metadata(&self, metadata: &mut serde_json::Value) -> Result<(), DenError> {
        let known = self.effective_dependencies()?;
        let existing = ContextDependencies::from_metadata(metadata)?;
        let mut union = known.clone();
        union.union_from(&existing);
        if union != known {
            return Err(denied());
        }
        if !known.is_empty() {
            known.attach_to_metadata(metadata)?;
        }
        Ok(())
    }

    pub async fn append_message(
        &self,
        pool: &PgPool,
        conversation_id: Uuid,
        message: &ConversationMessageWrite,
    ) -> Result<AppendedConversationMessage, DenError> {
        let mut message = message.clone();
        self.protect_metadata(&mut message.content_json)?;
        match self.authority_for_write()? {
            Some(authority) => {
                // The caller's canonical destination must be the authority's owned conversation.
                authority.require_conversation(conversation_id)?;
                authority
                    .with_pg(pool, move |connection| {
                        Box::pin(async move {
                            persistence::append_message_on(connection, conversation_id, &message)
                                .await
                        })
                    })
                    .await
            }
            None => persistence::append_message(pool, conversation_id, &message).await,
        }
    }
}
