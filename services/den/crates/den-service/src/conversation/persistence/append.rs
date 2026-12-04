use den_core::{context_dependencies::ContextDependencies, DenError};
use sqlx::{Acquire, PgConnection, PgPool};
use uuid::Uuid;

use super::{AppendedConversationMessage, ConversationMessageWrite};

struct ExistingMessage {
    id: Uuid,
    sequence_no: i64,
    message_type: String,
    role: Option<String>,
    visibility: String,
    content_text: String,
    content_json: serde_json::Value,
    provider_message_id: Option<String>,
}

fn conflict() -> DenError {
    DenError::Authorization("Canonical output conflicts with its existing protected record.".into())
}

fn existing_message(
    existing: ExistingMessage,
    message: &ConversationMessageWrite,
) -> Result<AppendedConversationMessage, DenError> {
    let previous = ContextDependencies::from_metadata(&existing.content_json)?;
    let incoming = ContextDependencies::from_metadata(&message.content_json)?;
    if (!previous.is_empty() || !incoming.is_empty())
        && (previous != incoming
            || existing.message_type != message.message_type.as_str()
            || existing.role.as_deref() != message.role.map(|role| role.as_str())
            || existing.visibility != message.visibility.as_str()
            || existing.content_text != message.content_text
            || existing.content_json != message.content_json
            || existing.provider_message_id != message.provider_message_id)
    {
        return Err(conflict());
    }
    Ok(AppendedConversationMessage {
        id: existing.id,
        sequence_no: existing.sequence_no,
    })
}

async fn find_existing(
    connection: &mut PgConnection,
    conversation_id: Uuid,
    source_event_id: &str,
) -> Result<Option<ExistingMessage>, DenError> {
    Ok(sqlx::query_as!(
        ExistingMessage,
        r#"SELECT id, sequence_no, message_type, role, visibility, content_text,
                  content_json AS "content_json!: serde_json::Value", provider_message_id
           FROM conversation_messages
           WHERE conversation_id = $1 AND source_event_id = $2 LIMIT 1"#,
        conversation_id,
        source_event_id,
    )
    .fetch_optional(connection)
    .await?)
}

pub async fn append_message(
    pool: &PgPool,
    conversation_id: Uuid,
    message: &ConversationMessageWrite,
) -> Result<AppendedConversationMessage, DenError> {
    let mut transaction = pool.begin().await?;
    let appended = append_message_on(&mut transaction, conversation_id, message).await?;
    transaction.commit().await?;
    Ok(appended)
}

/// Reuses the caller's connection and authority transaction. The savepoint makes a
/// unique-key race recoverable without borrowing a second connection or aborting its fence.
pub async fn append_message_on(
    connection: &mut PgConnection,
    conversation_id: Uuid,
    message: &ConversationMessageWrite,
) -> Result<AppendedConversationMessage, DenError> {
    let mut savepoint = (&mut *connection).begin().await?;
    let result = append_inner(&mut savepoint, conversation_id, message).await;
    match result {
        Ok(appended) => {
            savepoint.commit().await?;
            Ok(appended)
        }
        Err(error) => {
            savepoint.rollback().await?;
            if let Some(source_event_id) = message.source_event_id.as_deref() {
                if let Some(existing) =
                    find_existing(connection, conversation_id, source_event_id).await?
                {
                    return existing_message(existing, message);
                }
            }
            Err(error)
        }
    }
}

async fn append_inner(
    connection: &mut PgConnection,
    conversation_id: Uuid,
    message: &ConversationMessageWrite,
) -> Result<AppendedConversationMessage, DenError> {
    if let Some(source_event_id) = message.source_event_id.as_deref() {
        if let Some(existing) = find_existing(connection, conversation_id, source_event_id).await? {
            return existing_message(existing, message);
        }
    }
    let sequence_no = sqlx::query_scalar!(
        r#"UPDATE conversations SET next_message_sequence = next_message_sequence + 1,
           updated_at = NOW() WHERE id = $1
           RETURNING next_message_sequence - 1 AS "sequence_no!""#,
        conversation_id,
    )
    .fetch_one(&mut *connection)
    .await?;
    let id = sqlx::query_scalar!(
        r"INSERT INTO conversation_messages (
             conversation_id, sequence_no, message_type, role, visibility,
             content_text, content_json, source_event_id, provider_message_id, created_at
           ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, COALESCE($10::text::timestamptz, NOW()))
           RETURNING id",
        conversation_id,
        sequence_no,
        message.message_type.as_str(),
        message.role.map(|role| role.as_str()),
        message.visibility.as_str(),
        message.content_text,
        message.content_json,
        message.source_event_id,
        message.provider_message_id,
        message.created_at,
    )
    .fetch_one(connection)
    .await
    .map_err(|_| {
        DenError::Database("Canonical conversation output could not be appended.".into())
    })?;
    Ok(AppendedConversationMessage { id, sequence_no })
}

#[cfg(test)]
#[path = "append_tests.rs"]
mod tests;
