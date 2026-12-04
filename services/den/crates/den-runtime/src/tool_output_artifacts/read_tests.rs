use super::*;
use den_core::ids::PersonalFactId;
use serde_json::json;

fn row(
    content_text: Option<&str>,
    content_json: Value,
    metadata: Value,
) -> ToolOutputArtifactSelectRow {
    ToolOutputArtifactSelectRow {
        id: Uuid::new_v4(),
        tool_call_id: "call-json".into(),
        tool_name: Some("fs_read_text_file".into()),
        source: "bearwire_client".into(),
        content_text: content_text.map(str::to_owned),
        content_json: Some(content_json),
        metadata,
    }
}

#[test]
fn json_only_projection_removes_private_fields_without_discarding_internal_dependencies() {
    let dependencies =
        ContextDependencies::personal_fact(Uuid::new_v4().into(), PersonalFactId(Uuid::new_v4()));
    let public = json!({"result":"é🦀", "metadata":{"public":true}});
    let mut stored = public.clone();
    dependencies.attach_to_metadata(&mut stored).unwrap();
    stored["den_tool_output_owner"] = json!({"user_id":7});
    let metadata = stored.clone();
    let read = render_tool_output(row(None, stored, metadata.clone()), 0, 1000).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&read.content).unwrap(),
        public
    );
    assert_eq!(read.metadata, metadata);
    assert_eq!(
        ContextDependencies::from_metadata(&read.metadata).unwrap(),
        dependencies
    );
}

#[test]
fn json_only_offsets_lengths_and_truncation_are_computed_after_projection() {
    let public = json!({"result":"é🦀 continuation"});
    let mut stored = public.clone();
    ContextDependencies::personal_fact(Uuid::new_v4().into(), PersonalFactId(Uuid::new_v4()))
        .attach_to_metadata(&mut stored)
        .unwrap();
    stored["den_tool_output_owner"] = json!({"user_id":7});
    let expected = serde_json::to_string_pretty(&public).unwrap();
    let read = render_tool_output(row(None, stored.clone(), json!({})), 3, 12).unwrap();
    assert_eq!(
        read.content,
        expected.chars().skip(3).take(12).collect::<String>()
    );
    assert_eq!(read.total_chars, expected.chars().count());
    assert_eq!(read.offset, 3);
    assert_eq!(read.limit_chars, 12);
    assert!(read.truncated);
    let tail = render_tool_output(row(None, stored, json!({})), usize::MAX, 12).unwrap();
    assert_eq!(tail.offset, expected.chars().count());
    assert!(tail.content.is_empty());
    assert!(!tail.truncated);
}

#[test]
fn public_json_plain_text_and_nested_user_content_are_not_rewritten() {
    let public = json!({"result":{"den_context_dependencies":"ordinary nested user content"}});
    let read = render_tool_output(row(None, public.clone(), json!({})), 0, 1000).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&read.content).unwrap(),
        public
    );
    let text = "den_context_dependencies is literal file content";
    let read = render_tool_output(
        row(
            Some(text),
            json!({"den_context_dependencies":null}),
            json!({}),
        ),
        0,
        1000,
    )
    .unwrap();
    assert_eq!(read.content, text);
    let scalar = json!(text);
    let read = render_tool_output(row(None, scalar.clone(), json!({})), 0, 1000).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&read.content).unwrap(),
        scalar
    );
}
