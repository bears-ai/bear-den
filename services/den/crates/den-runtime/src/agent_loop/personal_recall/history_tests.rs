use super::super::{orphan_tool_call_ids_from_rows, transcript_grouping_rows_from_history};
use super::*;
use den_core::ids::PersonalFactId;
use serde_json::json;

fn row(
    sequence: i64,
    kind: ConversationMessageType,
    text: &str,
    metadata: Value,
) -> TranscriptHistoryRow {
    TranscriptHistoryRow {
        message_id: sequence.to_string(),
        sequence_no: sequence,
        message_type: kind,
        visibility: ConversationMessageVisibility::Default,
        content_text: text.into(),
        content_json: metadata,
        tool_call_id: None,
    }
}

fn protect(mut metadata: Value) -> Value {
    ContextDependencies::personal_fact(Uuid::new_v4().into(), PersonalFactId(Uuid::new_v4()))
        .attach_to_metadata(&mut metadata)
        .unwrap();
    metadata
}

#[tokio::test]
async fn disabled_human_replay_omits_whole_rows_and_both_tool_peers_without_io() {
    let history = admit_human_history(vec![
        row(1, ConversationMessageType::User, "ordinary human", json!({})),
        row(2, ConversationMessageType::Assistant, "private assistant body", protect(json!({}))),
        row(3, ConversationMessageType::ToolCall, "private arguments", json!({
            "event": "tool_request", "tool_call_id": "private-call", "tool_name": "fs_read_file", "args": {},
        })),
        row(4, ConversationMessageType::ToolResult, "private result", protect(json!({
            "event": "tool_result", "tool_call_id": "private-call", "status": "ok", "content": "private result",
        }))),
        row(5, ConversationMessageType::Assistant, "ordinary reply", json!({})),
    ], None).await.unwrap();
    assert!(history.protected_history);
    assert_eq!(history.rows.len(), 2);
    assert!(history
        .rows
        .iter()
        .all(|(_, dependencies)| dependencies.is_empty()));
    assert!(history.protected_tool_ids.contains("private-call"));
    let rows = history
        .rows
        .iter()
        .map(|(row, _)| row.clone())
        .collect::<Vec<_>>();
    let transcript = transcript_rows_from_grouping_rows(&rows);
    assert!(orphan_tool_call_ids_from_rows(&transcript).is_empty());
    let messages = repair_tool_call_message_chain(reconstruct_transcript_messages(transcript));
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].content.as_deref(), Some("ordinary human"));
    assert_eq!(messages[1].content.as_deref(), Some("ordinary reply"));
    assert!(!serde_json::to_string(&messages)
        .unwrap()
        .contains("private"));
}

#[tokio::test]
async fn human_replay_validates_hidden_malformed_metadata_before_any_omission() {
    let mut malformed = row(
        1,
        ConversationMessageType::WorkflowEvent,
        "hidden",
        json!({
            "den_context_dependencies": {"version": 2, "personal_facts": []},
        }),
    );
    malformed.visibility = ConversationMessageVisibility::DiagnosticOnly;
    let result = admit_human_history(
        vec![
            row(
                0,
                ConversationMessageType::Assistant,
                "omit",
                protect(json!({})),
            ),
            malformed,
            row(100, ConversationMessageType::User, "visible", json!({})),
        ],
        None,
    )
    .await;
    assert!(matches!(result, Err(DenError::Authorization(_))));
}

#[tokio::test]
async fn human_unannotated_projection_matches_strict_baseline() {
    let history = vec![
        row(1, ConversationMessageType::User, "hello", Value::Null),
        row(2, ConversationMessageType::Assistant, "hi", json!({})),
        row(
            3,
            ConversationMessageType::ToolCall,
            "",
            json!({
                "event": "tool_request", "tool_call_id": "ordinary", "tool_name": "fs_read_file", "args": {},
            }),
        ),
        row(
            4,
            ConversationMessageType::ToolResult,
            "",
            json!({
                "event": "tool_result", "tool_call_id": "ordinary", "status": "ok", "content": "ordinary output",
            }),
        ),
    ];
    let baseline = transcript_grouping_rows_from_history(history.clone()).unwrap();
    let human = admit_human_history(history, None).await.unwrap();
    assert!(!human.protected_history);
    let human = human
        .rows
        .into_iter()
        .map(|(row, _)| row)
        .collect::<Vec<_>>();
    assert_eq!(
        serde_json::to_value(reconstruct_transcript_messages(
            transcript_rows_from_grouping_rows(&baseline)
        ))
        .unwrap(),
        serde_json::to_value(reconstruct_transcript_messages(
            transcript_rows_from_grouping_rows(&human)
        ))
        .unwrap(),
    );
}
