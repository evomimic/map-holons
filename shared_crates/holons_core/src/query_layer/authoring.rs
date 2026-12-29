//! Narrow transient constructors for predicate-bearing query definitions.
//!
//! These build the canonical holonic representation of a `LiteralOperand`, a
//! `ComparisonPredicate` (unqualified or variable-qualified), the composites
//! `Not`, `AllOf` and `AnyOf`, a `Filter`, the correlated expressions `Bind` and
//! `ExtendBindings`, and a `Project` with its `ProjectionSpecification` and
//! `ProjectionField`s, each described by its canonical Query Schema descriptor
//! resolved by key. Construction uses descriptor lookups only to produce that
//! representation; it is not a substitute for execution-time validation, which
//! revalidates the whole graph against the input collection's declared
//! `ElementType`, or a qualified leaf's variable type.

use std::sync::Arc;

use base_types::{BaseValue, MapString};
use core_types::HolonError;
use type_names::{
    holon_type_descriptor_key, CoreRelationshipTypeName, QueryHolonTypeName, QueryPropertyTypeName,
    QueryRelationshipTypeName, ToOperatorName, ToPropertyName, ToRelationshipName,
};

use crate::core_shared_objects::transactions::TransactionContext;
use crate::descriptors::{
    require_holon_type, resolve_core_descriptor, Descriptor, HolonDescriptor, ValueDescriptor,
};
use crate::reference_layer::{HolonReference, TransientReference, WritableHolon};

/// Builds a transient `LiteralOperand` declaring `value` as `value_type`.
///
/// Declare the type the operator requires at the operand's position (or a
/// subtype of it), not necessarily the selected property's ValueType.
pub fn new_literal_operand(
    context: &Arc<TransactionContext>,
    value_type: &ValueDescriptor,
    value: BaseValue,
) -> Result<TransientReference, HolonError> {
    let mut operand =
        new_described(context, "literal-operand", QueryHolonTypeName::LiteralOperand)?;
    operand.with_property_value(QueryPropertyTypeName::OperandValue, value)?;
    operand.add_related_holons(
        CoreRelationshipTypeName::ValueType,
        vec![value_type.holon().clone()],
    )?;
    Ok(operand)
}

/// Builds a transient `PropertySelector` naming `property`, qualified by the
/// binding variable `source_binding_name` when one is given.
///
/// Names are stored as written. Execution resolves the property, and decides
/// whether the qualifier names a variable in scope and whether its context
/// admits qualification at all.
pub fn new_property_selector<P: ToPropertyName>(
    context: &Arc<TransactionContext>,
    property: P,
    source_binding_name: Option<&str>,
) -> Result<TransientReference, HolonError> {
    let property_name = property.to_property_name();
    let mut selector = new_described(
        context,
        &format!("property-selector-{property_name}"),
        QueryHolonTypeName::PropertySelector,
    )?;
    selector.with_property_value(QueryPropertyTypeName::PropertyName, property_name.0)?;
    if let Some(source_binding_name) = source_binding_name {
        selector
            .with_property_value(QueryPropertyTypeName::SourceBindingName, source_binding_name)?;
    }
    Ok(selector)
}

/// Builds a transient `ComparisonPredicate` selecting `property` on
/// `element_type` and applying `operator` with `ordered_authored_operands`.
///
/// The operator is resolved by name among the operators the selected
/// property's ValueType affords, so an undeclared property or unafforded
/// operator fails here with the descriptor's own error. Each operand must be a
/// `LiteralOperand` (or an extension of it); their order is preserved.
pub fn new_comparison_predicate<P: ToPropertyName, O: ToOperatorName>(
    context: &Arc<TransactionContext>,
    element_type: &HolonDescriptor,
    property: P,
    operator: O,
    ordered_authored_operands: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    comparison_predicate(context, None, element_type, property, operator, ordered_authored_operands)
}

/// Builds a transient variable-qualified `ComparisonPredicate`: it selects
/// `property` on the holon each binding record binds to the variable
/// `source_binding_name`, and applies `operator` with `ordered_authored_operands`.
///
/// `variable_type` is the declared type the caller expects that variable to
/// have; the operator is resolved among the operators the selected property's
/// ValueType affords there, exactly as for [`new_comparison_predicate`]. The
/// variable name is stored as written; no execution or binding schema is
/// needed. Execution resolves the variable in its input binding schema and
/// revalidates the leaf against that variable's declared type, and refuses it
/// wherever no binding schema is in scope.
pub fn new_qualified_comparison_predicate<P: ToPropertyName, O: ToOperatorName>(
    context: &Arc<TransactionContext>,
    source_binding_name: &str,
    variable_type: &HolonDescriptor,
    property: P,
    operator: O,
    ordered_authored_operands: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    comparison_predicate(
        context,
        Some(source_binding_name),
        variable_type,
        property,
        operator,
        ordered_authored_operands,
    )
}

/// A `ComparisonPredicate` selecting `property` on `selected_type`, qualified by
/// `source_binding_name` when one is given.
fn comparison_predicate<P: ToPropertyName, O: ToOperatorName>(
    context: &Arc<TransactionContext>,
    source_binding_name: Option<&str>,
    selected_type: &HolonDescriptor,
    property: P,
    operator: O,
    ordered_authored_operands: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    let property_name = property.to_property_name();
    let operator =
        crate::descriptors::EffectiveHolonDescriptor::acquire(selected_type.holon().clone())?
            .get_property_by_name(property_name.clone())?
            .value_type()?
            .get_operator_by_name(operator)?;
    for operand in &ordered_authored_operands {
        require_holon_type(operand, &QueryHolonTypeName::LiteralOperand.as_holon_name())?;
    }

    let selector = new_property_selector(context, property_name.clone(), source_binding_name)?;
    let mut predicate = new_described(
        context,
        &format!("comparison-predicate-{property_name}"),
        QueryHolonTypeName::ComparisonPredicate,
    )?;
    predicate.add_related_holons(QueryRelationshipTypeName::Selector, vec![selector.into()])?;
    predicate
        .add_related_holons(QueryRelationshipTypeName::Operator, vec![operator.holon().clone()])?;
    if !ordered_authored_operands.is_empty() {
        predicate
            .add_related_holons(QueryRelationshipTypeName::Operands, ordered_authored_operands)?;
    }
    Ok(predicate)
}

/// Builds a transient `Not` negating `predicate`.
///
/// The child must be a `QueryPredicate` (or an extension of it).
pub fn new_not(
    context: &Arc<TransactionContext>,
    predicate: HolonReference,
) -> Result<TransientReference, HolonError> {
    require_predicates(std::slice::from_ref(&predicate))?;
    let mut not = new_described(context, "not", QueryHolonTypeName::Not)?;
    not.add_related_holons(QueryRelationshipTypeName::Predicate, vec![predicate])?;
    Ok(not)
}

/// Builds a transient `AllOf` over `predicates`, in order.
///
/// An empty group is refused: the absence of a filter is expressed by omitting
/// the filter, never by an empty conjunction. Each child must be a
/// `QueryPredicate` (or an extension of it).
pub fn new_all_of(
    context: &Arc<TransactionContext>,
    predicates: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    new_group(context, "all-of", QueryHolonTypeName::AllOf, predicates)
}

/// Builds a transient `AnyOf` over `predicates`, in order.
///
/// An empty group is refused: the absence of a filter is expressed by omitting
/// the filter, never by an empty disjunction. Each child must be a
/// `QueryPredicate` (or an extension of it).
pub fn new_any_of(
    context: &Arc<TransactionContext>,
    predicates: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    new_group(context, "any-of", QueryHolonTypeName::AnyOf, predicates)
}

/// Builds a transient `Filter` expression applying `predicate`.
pub fn new_filter(
    context: &Arc<TransactionContext>,
    predicate: HolonReference,
) -> Result<TransientReference, HolonError> {
    let mut filter = new_described(context, "filter", QueryHolonTypeName::Filter)?;
    filter.add_related_holons(QueryRelationshipTypeName::Predicate, vec![predicate])?;
    Ok(filter)
}

/// Builds a transient `Bind` expression introducing the variable `binding_name`.
///
/// The name is stored as written; execution checks the variable-name rules.
pub fn new_bind(
    context: &Arc<TransactionContext>,
    binding_name: &str,
) -> Result<TransientReference, HolonError> {
    let mut bind = new_described(context, "bind", QueryHolonTypeName::Bind)?;
    bind.with_property_value(QueryPropertyTypeName::BindingName, binding_name)?;
    Ok(bind)
}

/// Builds a transient `ExtendBindings` expression navigating from the variable
/// `source_binding_name` over `relationship_name` and binding each qualifying
/// target to `target_binding_name`, optionally filtered by the target-local
/// `expansion_predicate`.
///
/// Names are stored as written; execution resolves the source variable and the
/// relationship and checks the variable-name rules.
pub fn new_extend_bindings(
    context: &Arc<TransactionContext>,
    source_binding_name: &str,
    relationship_name: &str,
    target_binding_name: &str,
    expansion_predicate: Option<HolonReference>,
) -> Result<TransientReference, HolonError> {
    let mut extend = new_described(context, "extend-bindings", QueryHolonTypeName::ExtendBindings)?;
    extend
        .with_property_value(QueryPropertyTypeName::SourceBindingName, source_binding_name)?
        .with_property_value(QueryPropertyTypeName::ExpansionRelationshipName, relationship_name)?
        .with_property_value(QueryPropertyTypeName::TargetBindingName, target_binding_name)?;
    if let Some(predicate) = expansion_predicate {
        extend
            .add_related_holons(QueryRelationshipTypeName::ExpansionPredicate, vec![predicate])?;
    }
    Ok(extend)
}

/// Builds a transient `ProjectionField` whose new, unqualified
/// `PropertySelector` names the source property `property_name`.
///
/// Only supplied overrides are written, so an absent `output_name` or
/// `output_is_required` stays absent and resolves from the source at execution;
/// `Some(false)` is an explicit override. Names are stored as written; execution
/// resolves the source property and checks the output name.
pub fn new_projection_field(
    context: &Arc<TransactionContext>,
    property_name: &str,
    output_name: Option<&str>,
    output_is_required: Option<bool>,
) -> Result<TransientReference, HolonError> {
    let selector = new_property_selector(context, property_name, None)?;
    let mut field =
        new_described(context, "projection-field", QueryHolonTypeName::ProjectionField)?;
    field.add_related_holons(QueryRelationshipTypeName::Selector, vec![selector.into()])?;
    if let Some(output_name) = output_name {
        field.with_property_value(QueryPropertyTypeName::OutputName, output_name)?;
    }
    if let Some(output_is_required) = output_is_required {
        field.with_property_value(QueryPropertyTypeName::OutputIsRequired, output_is_required)?;
    }
    Ok(field)
}

/// Builds a transient `ProjectionSpecification` over one or more `fields`, kept
/// in the given order with one occurrence identity per field.
pub fn new_projection_specification(
    context: &Arc<TransactionContext>,
    fields: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    if fields.is_empty() {
        return Err(HolonError::InvalidParameter(format!(
            "{} requires one or more ProjectionFields",
            QueryHolonTypeName::ProjectionSpecification.as_holon_name()
        )));
    }
    for field in &fields {
        require_holon_type(field, &QueryHolonTypeName::ProjectionField.as_holon_name())?;
    }
    let mut specification = new_described(
        context,
        "projection-specification",
        QueryHolonTypeName::ProjectionSpecification,
    )?;
    specification.prepare_relationship_occurrence_identity(
        &QueryRelationshipTypeName::ProjectionFields.to_relationship_name(),
    )?;
    specification.add_related_holons(QueryRelationshipTypeName::ProjectionFields, fields)?;
    Ok(specification)
}

/// Builds a transient `Project` expression materializing `specification`.
pub fn new_project(
    context: &Arc<TransactionContext>,
    specification: HolonReference,
) -> Result<TransientReference, HolonError> {
    let mut project = new_described(context, "project", QueryHolonTypeName::Project)?;
    project.add_related_holons(
        QueryRelationshipTypeName::ProjectionSpecification,
        vec![specification],
    )?;
    Ok(project)
}

/// A transient `AllOf` or `AnyOf` group over one or more `predicates`.
fn new_group(
    context: &Arc<TransactionContext>,
    key: &str,
    type_name: QueryHolonTypeName,
    predicates: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    if predicates.is_empty() {
        return Err(HolonError::InvalidParameter(format!(
            "{} requires one or more Predicates",
            type_name.as_holon_name()
        )));
    }
    require_predicates(&predicates)?;
    let mut group = new_described(context, key, type_name)?;
    group.add_related_holons(QueryRelationshipTypeName::Predicates, predicates)?;
    Ok(group)
}

fn require_predicates(predicates: &[HolonReference]) -> Result<(), HolonError> {
    for predicate in predicates {
        require_holon_type(predicate, &QueryHolonTypeName::QueryPredicate.as_holon_name())?;
    }
    Ok(())
}

/// A transient holon described by the canonical Query Schema type `type_name`.
fn new_described(
    context: &Arc<TransactionContext>,
    key: &str,
    type_name: QueryHolonTypeName,
) -> Result<TransientReference, HolonError> {
    let mut holon = context.mutation().new_holon(Some(MapString(key.to_string())))?;
    holon.with_descriptor(resolve_core_descriptor(
        context,
        &holon_type_descriptor_key(&type_name.as_holon_name()).0,
    )?)?;
    Ok(holon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::accessor_helpers::{related_members, require_single_related};
    use crate::descriptors::test_support::build_context;
    use crate::query_layer::predicate::{filter, validate};
    use crate::query_layer::predicate_test_support::{
        bytes, canonical_type, text, token, PredicateWorld,
    };
    use crate::reference_layer::ReadableHolon;
    use core_types::PropertyName;
    use type_names::{CoreOperatorTypeName, OperatorName};

    fn world() -> PredicateWorld {
        PredicateWorld::new(build_context())
    }

    fn book(world: &PredicateWorld) -> HolonDescriptor {
        PredicateWorld::descriptor(&world.book)
    }

    /// The one selector `owner` relates through `Selector`; the read fails
    /// unless there is exactly one.
    fn selector_of(owner: &HolonReference) -> HolonReference {
        require_single_related(owner, QueryRelationshipTypeName::Selector).unwrap()
    }

    #[test]
    fn builders_attach_one_selector_and_leave_the_owner_nameless() {
        let world = world();
        let predicate: HolonReference = new_comparison_predicate(
            &world.context,
            &book(&world),
            "Title",
            CoreOperatorTypeName::ContainsOperator,
            vec![world.substring("x")],
        )
        .unwrap()
        .into();
        // The predicate world stages only predicate-side types.
        canonical_type(&world.context, "ProjectionField");
        let field: HolonReference =
            new_projection_field(&world.context, "Title", None, None).unwrap().into();
        for owner in [&predicate, &field] {
            let selector = selector_of(owner);
            assert_eq!(
                selector.property_value(QueryPropertyTypeName::PropertyName).unwrap(),
                Some(text("Title"))
            );
            assert_eq!(
                selector.property_value(QueryPropertyTypeName::SourceBindingName).unwrap(),
                None
            );
            for name in
                [QueryPropertyTypeName::PropertyName, QueryPropertyTypeName::SourceBindingName]
            {
                assert_eq!(owner.property_value(name).unwrap(), None);
            }
        }
        let qualified: HolonReference =
            new_property_selector(&world.context, "Title", Some("book")).unwrap().into();
        assert_eq!(
            qualified.property_value(QueryPropertyTypeName::SourceBindingName).unwrap(),
            Some(text("book"))
        );
    }

    #[test]
    fn constructed_definitions_validate_and_execute() {
        let world = world();
        let substring = |value: &str| -> HolonReference {
            new_literal_operand(
                &world.context,
                &ValueDescriptor::from_holon(world.map_string.clone()),
                text(value),
            )
            .unwrap()
            .into()
        };
        let title = new_comparison_predicate(
            &world.context,
            &book(&world),
            "Title",
            CoreOperatorTypeName::ContainsOperator,
            vec![substring("atlas")],
        )
        .unwrap();
        let subtitle = new_comparison_predicate(
            &world.context,
            &book(&world),
            "Subtitle",
            CoreOperatorTypeName::ContainsOperator,
            vec![substring("atlas")],
        )
        .unwrap();
        let any_of = new_any_of(&world.context, vec![title.into(), subtitle.into()]).unwrap();
        let filter_expression = new_filter(&world.context, any_of.into()).unwrap();

        let predicate = validate(
            &require_single_related(
                &filter_expression.into(),
                QueryRelationshipTypeName::Predicate,
            )
            .unwrap(),
            &book(&world),
        )
        .unwrap();
        let by_title = world.member("by-title", &world.book, &[("Title", text("Atlas"))]);
        let by_subtitle = world.member(
            "by-subtitle",
            &world.book,
            &[("Title", text("Maps")), ("Subtitle", text("A world atlas"))],
        );
        let neither = world.member("neither", &world.book, &[("Title", text("Maps"))]);
        assert_eq!(
            filter(&[by_title.clone(), neither, by_subtitle.clone()], &predicate).unwrap(),
            vec![by_title, by_subtitle]
        );
    }

    #[test]
    fn a_qualified_comparison_stores_its_variable_and_validates_only_in_scope() {
        use crate::query_layer::bindings::test_support::{record, schema, stage_binding_types};
        use crate::query_layer::predicate::validate_in_scope;

        let context = build_context();
        stage_binding_types(&context);
        let world = PredicateWorld::new(context);
        let novel = PredicateWorld::descriptor(&world.novel);
        let narrator = |value: &str| -> HolonReference {
            new_literal_operand(
                &world.context,
                &ValueDescriptor::from_holon(world.map_string.clone()),
                text(value),
            )
            .unwrap()
            .into()
        };
        // Narrator is declared on Novel, the type the caller supplies.
        let leaf: HolonReference = new_qualified_comparison_predicate(
            &world.context,
            "story",
            &novel,
            "Narrator",
            CoreOperatorTypeName::ContainsOperator,
            vec![narrator("ish")],
        )
        .unwrap()
        .into();
        assert_eq!(
            selector_of(&leaf).property_value(QueryPropertyTypeName::SourceBindingName).unwrap(),
            Some(text("story"))
        );
        assert!(matches!(
            new_qualified_comparison_predicate(
                &world.context,
                "story",
                &book(&world),
                "Narrator",
                CoreOperatorTypeName::ContainsOperator,
                vec![narrator("ish")],
            ),
            Err(HolonError::DescriptorDeclarationNotFound { .. })
        ));
        // The unqualified builder leaves the qualifier absent.
        let unqualified: HolonReference = new_comparison_predicate(
            &world.context,
            &novel,
            "Narrator",
            CoreOperatorTypeName::ContainsOperator,
            vec![narrator("ish")],
        )
        .unwrap()
        .into();
        assert_eq!(
            selector_of(&unqualified)
                .property_value(QueryPropertyTypeName::SourceBindingName)
                .unwrap(),
            None
        );

        // Execution resolves `story` in its own scope; context-free validation refuses it.
        assert!(matches!(
            validate(&leaf, &novel),
            Err(HolonError::InvalidParameter(m)) if m.contains("SourceBindingName")
        ));
        let scope = schema(&world.context, &[("story", &world.novel)]);
        let predicate = validate_in_scope(&leaf, &book(&world), &scope).unwrap();
        let told = world.member(
            "told",
            &world.novel,
            &[("Title", text("Whale")), ("Narrator", text("Ishmael"))],
        );
        let records = [record(&world.context, &scope, vec![told.clone()])];
        assert_eq!(filter(&records, &predicate).unwrap(), records.to_vec());
    }

    #[test]
    fn constructed_equals_definitions_validate_and_execute() {
        let world = world();
        // An Equals literal can declare the selected property's own ValueType.
        let status_type = book(&world)
            .get_property_by_name(PropertyName(MapString("Status".to_string())))
            .unwrap()
            .value_type()
            .unwrap();
        let operand: HolonReference =
            new_literal_operand(&world.context, &status_type, token("Draft")).unwrap().into();
        let status: HolonReference = new_comparison_predicate(
            &world.context,
            &book(&world),
            "Status",
            CoreOperatorTypeName::EqualsOperator,
            vec![operand.clone()],
        )
        .unwrap()
        .into();
        let title = new_comparison_predicate(
            &world.context,
            &book(&world),
            "Title",
            CoreOperatorTypeName::ContainsOperator,
            vec![world.substring("atlas")],
        )
        .unwrap();
        let any_of: HolonReference =
            new_any_of(&world.context, vec![status.clone(), title.into()]).unwrap().into();
        let snapshot = |holons: &[&HolonReference]| -> Vec<_> {
            holons.iter().map(|holon| holon.into_model().unwrap()).collect()
        };
        let before = snapshot(&[&any_of, &status, &operand]);

        let predicate = validate(&any_of, &book(&world)).unwrap();
        let draft = world.member(
            "draft",
            &world.book,
            &[("Title", text("Maps")), ("Status", token("Draft"))],
        );
        let atlas = world.member(
            "atlas",
            &world.book,
            &[("Title", text("Atlas")), ("Status", token("Published"))],
        );
        let neither = world.member("neither", &world.book, &[("Title", text("Maps"))]);
        assert_eq!(
            filter(&[atlas.clone(), neither, draft.clone()], &predicate).unwrap(),
            vec![atlas, draft]
        );
        assert_eq!(snapshot(&[&any_of, &status, &operand]), before, "definitions are unchanged");
    }

    #[test]
    fn an_unafforded_equals_fails_construction() {
        let world = world();
        let error = new_comparison_predicate(
            &world.context,
            &book(&world),
            "RawDigest",
            CoreOperatorTypeName::EqualsOperator,
            vec![world.literal(&world.raw_digest, bytes(&[1]))],
        )
        .unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { kind, .. } if kind == "operator"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn operator_and_property_input_forms_build_identical_predicates() {
        let world = world();
        let build = |property: PropertyName, operator: OperatorName| -> HolonReference {
            new_comparison_predicate(
                &world.context,
                &book(&world),
                property,
                operator,
                vec![world.substring("x")],
            )
            .unwrap()
            .into()
        };
        let forms = [
            new_comparison_predicate(
                &world.context,
                &book(&world),
                "Title",
                CoreOperatorTypeName::ContainsOperator,
                vec![world.substring("x")],
            )
            .unwrap()
            .into(),
            new_comparison_predicate(
                &world.context,
                &book(&world),
                MapString("Title".to_string()),
                "ContainsOperator",
                vec![world.substring("x")],
            )
            .unwrap()
            .into(),
            build(
                PropertyName(MapString("Title".to_string())),
                OperatorName(MapString("ContainsOperator".to_string())),
            ),
        ];
        for predicate in &forms {
            assert_eq!(
                selector_of(predicate).property_value(QueryPropertyTypeName::PropertyName).unwrap(),
                Some(text("Title"))
            );
            assert_eq!(
                require_single_related(predicate, QueryRelationshipTypeName::Operator).unwrap(),
                world.contains
            );
            assert_eq!(
                related_members(predicate, QueryRelationshipTypeName::Operands).unwrap().len(),
                1
            );
        }
    }

    #[test]
    fn an_unafforded_operator_or_undeclared_property_fails_construction() {
        let world = world();
        let error = new_comparison_predicate(
            &world.context,
            &book(&world),
            "PageCount",
            CoreOperatorTypeName::ContainsOperator,
            vec![world.substring("1")],
        )
        .unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { kind, .. } if kind == "operator"),
            "unexpected error: {error:?}"
        );

        let error = new_comparison_predicate(
            &world.context,
            &book(&world),
            "Narrator",
            CoreOperatorTypeName::ContainsOperator,
            vec![world.substring("x")],
        )
        .unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { kind, .. } if kind == "property"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn operands_must_be_literal_operands() {
        let world = world();
        let not_a_literal = world.contains("Title", "x");
        let error = new_comparison_predicate(
            &world.context,
            &book(&world),
            "Title",
            CoreOperatorTypeName::ContainsOperator,
            vec![not_a_literal],
        )
        .unwrap_err();
        assert!(
            matches!(&error, HolonError::WrongDescriptorKind { expected, .. } if expected == "LiteralOperand"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn an_empty_any_of_is_refused() {
        let world = world();
        assert!(matches!(
            new_any_of(&world.context, Vec::new()),
            Err(HolonError::InvalidParameter(_))
        ));
    }

    #[test]
    fn constructed_nested_definitions_validate_and_execute() {
        let world = world();
        let comparison = |property: &str, operator: CoreOperatorTypeName, operand| {
            HolonReference::from(
                new_comparison_predicate(
                    &world.context,
                    &book(&world),
                    property,
                    operator,
                    vec![operand],
                )
                .unwrap(),
            )
        };
        let status = comparison(
            "Status",
            CoreOperatorTypeName::EqualsOperator,
            world.literal(&world.status, token("Published")),
        );
        let title =
            comparison("Title", CoreOperatorTypeName::ContainsOperator, world.substring("atlas"));
        let subtitle = comparison(
            "Subtitle",
            CoreOperatorTypeName::ContainsOperator,
            world.substring("draft"),
        );
        let not: HolonReference = new_not(&world.context, subtitle.clone()).unwrap().into();
        let any_of: HolonReference =
            new_any_of(&world.context, vec![title.clone(), not.clone()]).unwrap().into();
        let all_of: HolonReference =
            new_all_of(&world.context, vec![status.clone(), any_of.clone()]).unwrap().into();
        let filter_expression: HolonReference =
            new_filter(&world.context, all_of.clone()).unwrap().into();
        let definitions = [&filter_expression, &all_of, &any_of, &not, &status, &title, &subtitle];
        let snapshot =
            || -> Vec<_> { definitions.iter().map(|holon| holon.into_model().unwrap()).collect() };
        let before = snapshot();

        let predicate = validate(
            &require_single_related(&filter_expression, QueryRelationshipTypeName::Predicate)
                .unwrap(),
            &book(&world),
        )
        .unwrap();
        let member = |key: &str, title: &str, subtitle: Option<&str>, status: &str| {
            let mut values = vec![("Title", text(title)), ("Status", token(status))];
            if let Some(subtitle) = subtitle {
                values.push(("Subtitle", text(subtitle)));
            }
            world.member(key, &world.book, &values)
        };
        let atlas_draft = member("atlas-draft", "Atlas", Some("draft"), "Published");
        let roads = member("roads", "Roads", None, "Published");
        let roads_draft = member("roads-draft", "Roads", Some("draft"), "Published");
        let unpublished = member("unpublished", "Atlas", None, "Draft");
        assert_eq!(
            filter(&[roads_draft, atlas_draft.clone(), unpublished, roads.clone()], &predicate)
                .unwrap(),
            vec![atlas_draft, roads]
        );
        assert_eq!(snapshot(), before, "definitions are unchanged");
    }

    #[test]
    fn an_empty_all_of_is_refused() {
        let world = world();
        assert!(matches!(
            new_all_of(&world.context, Vec::new()),
            Err(HolonError::InvalidParameter(detail)) if detail.starts_with("AllOf")
        ));
    }

    #[test]
    fn composite_children_must_be_predicates() {
        let world = world();
        let literal = world.substring("x");
        let wrong_kind = |result: Result<TransientReference, HolonError>| matches!(&result, Err(HolonError::WrongDescriptorKind { expected, .. }) if expected == "QueryPredicate");
        assert!(wrong_kind(new_not(&world.context, literal.clone())));
        assert!(wrong_kind(new_all_of(
            &world.context,
            vec![world.contains("Title", "x"), literal.clone()]
        )));
        assert!(wrong_kind(new_any_of(&world.context, vec![literal])));
    }
}
