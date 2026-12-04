use super::{
    backfill_incomplete_tool_results, load_raw_transcript_history, reconstruct_transcript_messages,
    repair_tool_call_message_chain, transcript_rows_from_grouping_rows, TranscriptHistoryRow,
};
use crate::{
    agent_loop::RuntimePersonalRecall, llm::ChatMessage, runtime::compaction::TranscriptGroupingRow,
};
use den_core::{context_dependencies::ContextDependencies, DenError};
use den_service::{
    conversation::message_types::{ConversationMessageType, ConversationMessageVisibility},
    personal_memory::PersonalReplayDisposition,
};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// A human-only replay projection. Generic loaders above deliberately remain deny-first.
pub(crate) struct HumanTranscript {
    rows: Vec<(TranscriptGroupingRow, ContextDependencies)>,
    protected_tool_ids: std::collections::HashSet<String>,
    pub protected_history: bool,
}

pub(crate) struct AdmittedHumanTranscript {
    pub messages: Vec<ChatMessage>,
    pub context_dependencies: ContextDependencies,
}

pub(crate) async fn load_human_transcript(
    pool: &PgPool,
    bear_id: Uuid,
    conversation_id: &str,
    recall: Option<&RuntimePersonalRecall>,
) -> Result<HumanTranscript, DenError> {
    admit_human_history(
        load_raw_transcript_history(pool, bear_id, conversation_id).await?,
        recall,
    )
    .await
}

async fn admit_human_history(
    history: Vec<TranscriptHistoryRow>,
    recall: Option<&RuntimePersonalRecall>,
) -> Result<HumanTranscript, DenError> {
    // Decode the entire raw batch before visibility, cutoff, omission or orphan writes.
    let history = history
        .into_iter()
        .map(|row| {
            let dependencies = ContextDependencies::from_metadata(&row.content_json)?;
            Ok((row, dependencies))
        })
        .collect::<Result<Vec<_>, DenError>>()?;
    let mut admitted = Vec::new();
    let mut protected_history = false;
    let mut omitted_tool_ids = std::collections::HashSet::new();
    let mut protected_tool_ids = std::collections::HashSet::new();
    for (row, dependencies) in history {
        let protected = !dependencies.is_empty();
        protected_history |= protected;
        let tool_id = row
            .tool_call_id
            .as_deref()
            .or_else(|| row.content_json.get("tool_call_id").and_then(Value::as_str))
            .map(str::to_owned);
        if protected {
            protected_tool_ids.extend(tool_id.iter().cloned());
        }
        let disposition = match recall {
            Some(recall) => recall.authorize_replay(&dependencies).await?,
            None if protected => PersonalReplayDisposition::OmitObsolete,
            None => PersonalReplayDisposition::Replay,
        };
        if disposition == PersonalReplayDisposition::OmitObsolete {
            omitted_tool_ids.extend(tool_id);
            continue;
        }
        admitted.push((row, dependencies));
    }
    let rows = admitted
        .into_iter()
        .filter(|(row, _)| {
            let id = row
                .tool_call_id
                .as_deref()
                .or_else(|| row.content_json.get("tool_call_id").and_then(Value::as_str));
            !id.is_some_and(|id| omitted_tool_ids.contains(id))
        })
        .filter(|(row, _)| match (row.visibility, row.message_type) {
            (
                ConversationMessageVisibility::DiagnosticOnly,
                ConversationMessageType::ToolCall | ConversationMessageType::ToolResult,
            ) => true,
            (ConversationMessageVisibility::DiagnosticOnly, _) => false,
            _ => true,
        })
        .map(|(row, dependencies)| {
            (
                TranscriptGroupingRow {
                    message_id: Some(row.message_id),
                    sequence_no: Some(row.sequence_no),
                    message_type: row.message_type.as_str().to_owned(),
                    content_text: row.content_text,
                    content_json: row.content_json,
                    tool_call_id: row.tool_call_id,
                },
                dependencies,
            )
        })
        .collect();
    Ok(HumanTranscript {
        rows,
        protected_tool_ids,
        protected_history,
    })
}

impl HumanTranscript {
    pub(crate) fn messages_after_seq(
        self,
        pool: &PgPool,
        bear_id: Uuid,
        conversation_id: &str,
        cutoff: Option<i64>,
    ) -> AdmittedHumanTranscript {
        let mut context_dependencies = ContextDependencies::default();
        let rows: Vec<_> = self
            .rows
            .into_iter()
            .filter(|(row, _)| cutoff.is_none_or(|cutoff| row.sequence_no.unwrap_or(0) > cutoff))
            .map(|(row, dependencies)| {
                context_dependencies.union_from(&dependencies);
                row
            })
            .collect();
        // Never manufacture an unclassified result for a protected request or an omitted peer.
        let backfill_rows: Vec<_> = rows
            .iter()
            .filter(|row| {
                let id = row
                    .tool_call_id
                    .as_deref()
                    .or_else(|| row.content_json.get("tool_call_id").and_then(Value::as_str));
                !id.is_some_and(|id| self.protected_tool_ids.contains(id))
            })
            .cloned()
            .collect();
        backfill_incomplete_tool_results(
            pool,
            bear_id,
            conversation_id,
            &transcript_rows_from_grouping_rows(&backfill_rows),
        );
        let messages = reconstruct_transcript_messages(transcript_rows_from_grouping_rows(&rows));
        AdmittedHumanTranscript {
            messages: if self.protected_history {
                repair_tool_call_message_chain(messages)
            } else {
                messages
            },
            context_dependencies,
        }
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
