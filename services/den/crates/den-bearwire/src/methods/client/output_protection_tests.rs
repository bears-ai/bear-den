use super::*;
use den_core::{context_dependencies::ContextDependencies, ids::PersonalFactId};

fn dependencies(id: u128) -> ContextDependencies {
    ContextDependencies::personal_fact(
        Uuid::from_u128(1).into(),
        PersonalFactId(Uuid::from_u128(id)),
    )
}

#[test]
fn client_settlement_retains_request_and_prior_result_dependencies() {
    let mut request = json!({"arguments":{"path":"file"}});
    let mut result = json!({"status":"granted"});
    dependencies(2).attach_to_metadata(&mut request).unwrap();
    dependencies(3).attach_to_metadata(&mut result).unwrap();
    let actual = client_output_dependencies(&request, Some(&result)).unwrap();
    let mut expected = dependencies(2);
    expected.union_from(&dependencies(3));
    assert_eq!(actual, expected);
    let protection = ConversationOutputProtection::new(actual, None);
    assert!(matches!(
        protection.authority_for_write(),
        Err(DenError::Authorization(_))
    ));
}

#[test]
fn malformed_stored_dependency_envelopes_cannot_be_ignored_by_settlement() {
    let malformed = json!({"den_context_dependencies":null});
    assert!(client_output_dependencies(&malformed, None).is_err());
    assert!(client_output_dependencies(&json!({}), Some(&malformed)).is_err());
}

#[test]
fn ordinary_settlement_keeps_legacy_unannotated_result_shapes() {
    for result in [
        None,
        Some(Value::Null),
        Some(json!("legacy result")),
        Some(json!({"status":"ok"})),
    ] {
        let dependencies = client_output_dependencies(&json!({}), result.as_ref()).unwrap();
        assert!(dependencies.is_empty());
        assert!(ConversationOutputProtection::new(dependencies, None)
            .authority_for_write()
            .unwrap()
            .is_none());
    }
}
