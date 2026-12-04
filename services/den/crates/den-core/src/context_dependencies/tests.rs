use super::*;

#[test]
fn typed_iteration_conversion_and_union_preserve_bear_qualified_locators() {
    let first = (
        BearId::new(Uuid::from_u128(1)),
        PersonalFactId(Uuid::from_u128(2)),
    );
    let second = (BearId::new(Uuid::from_u128(3)), first.1);
    let mut dependencies = ContextDependencies::from(first);
    dependencies.union_from(&[second, first].into_iter().collect());
    assert_eq!(
        dependencies.personal_facts().collect::<Vec<_>>(),
        vec![first, second]
    );
    let mut metadata = Value::Null;
    dependencies.attach_to_metadata(&mut metadata).unwrap();
    assert_eq!(
        ContextDependencies::from_metadata(&metadata).unwrap(),
        dependencies
    );
    assert_eq!(
        format!("{dependencies:?}"),
        "ContextDependencies([redacted])"
    );
}

#[test]
fn domain_dependencies_and_fact_ids_have_no_serde_implementation() {
    trait AmbiguousSerialize<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousSerialize<()> for T {}
    enum ImplementsSerialize {}
    impl<T: ?Sized + serde::Serialize> AmbiguousSerialize<ImplementsSerialize> for T {}
    let _ = <ContextDependencies as AmbiguousSerialize<_>>::check;
    let _ = <PersonalFactId as AmbiguousSerialize<_>>::check;

    trait AmbiguousDeserialize<A> {
        fn check() {}
    }
    impl<T: ?Sized> AmbiguousDeserialize<()> for T {}
    enum ImplementsDeserialize {}
    impl<T: serde::Deserialize<'static>> AmbiguousDeserialize<ImplementsDeserialize> for T {}
    let _ = <ContextDependencies as AmbiguousDeserialize<_>>::check;
    let _ = <PersonalFactId as AmbiguousDeserialize<_>>::check;
}
