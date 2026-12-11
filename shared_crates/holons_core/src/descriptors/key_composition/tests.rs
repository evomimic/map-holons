use std::collections::HashMap;
use std::sync::Arc;

use base_types::{MapBoolean, MapInteger};
use core_types::{HolonId, LocalId, PropertyMap};
use serde_json::Value;

use super::*;
use crate::core_shared_objects::{holon::SavedHolon, transactions::TransactionContext};
use crate::descriptors::test_support::{
    build_context_with_saved_holons, new_descriptor_holon, new_test_holon,
};
use crate::{TransientReference, WritableHolon};

/// Projects the generated declarations into the in-memory descriptor service.
/// The snapshots supply the descriptor defaults needed by the composer.
fn corpus() -> Arc<TransactionContext> {
    const IMPORTS: &[&str] = &[
        include_str!("../../../../../generated/json-imports/core/root.json"),
        include_str!("../../../../../generated/json-imports/core/keyrules.json"),
        include_str!("../../../../../generated/json-imports/core/property-types.json"),
        include_str!("../../../../../generated/json-imports/core/relationship-types.json"),
        include_str!("../../../../../generated/json-imports/core/abstract-value-types.json"),
        include_str!("../../../../../generated/json-imports/core/concrete-value-types.json"),
        include_str!("../../../../../generated/json-imports/descriptor-runtime/schema.json"),
        include_str!("../../../../../generated/json-imports/theme/schema.json"),
    ];
    let mut records = Vec::new();
    for source in IMPORTS {
        let doc: Value = serde_json::from_str(source).unwrap();
        records.extend(
            doc["holons"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|record| {
                    // The descriptor test service supplies these two carrier types.
                    !matches!(
                        record["key"].as_str(),
                        Some(
                            "EffectiveHolonDescriptorRegistry.HolonType"
                                | "DerivedDescriptor.HolonType"
                        )
                    )
                })
                .cloned(),
        );
    }
    let ids: HashMap<_, _> = records
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let mut bytes = vec![0; 39];
            bytes[..4].copy_from_slice(&(index as u32).to_le_bytes());
            (record["key"].as_str().unwrap(), HolonId::Local(LocalId(bytes)))
        })
        .collect();
    let mut saved = Vec::new();
    let mut relationships = HashMap::new();
    for record in &records {
        let key = record["key"].as_str().unwrap();
        let id = &ids[key];
        let mut props =
            PropertyMap::from([(P::Key.as_property_name(), BaseValue::StringValue(key.into()))]);
        if let Some(properties) = record["properties"].as_object() {
            for (name, value) in properties {
                let value = match value {
                    Value::String(text) => BaseValue::StringValue(text.as_str().into()),
                    Value::Bool(flag) => BaseValue::BooleanValue(MapBoolean(*flag)),
                    Value::Number(number) => {
                        BaseValue::IntegerValue(MapInteger(number.as_i64().unwrap()))
                    }
                    Value::Object(_) => serde_json::from_value(value.clone()).unwrap(),
                    _ => continue,
                };
                props.insert(PropertyName(name.as_str().into()), value);
            }
        }
        // Supply the defaults that the loader normally materializes before composition.
        if key.starts_with('(') {
            props
                .entry(P::IsDefinitional.as_property_name())
                .or_insert_with(|| BaseValue::BooleanValue(MapBoolean(false)));
            props.entry(P::TargetBinding.as_property_name()).or_insert_with(|| {
                BaseValue::EnumValue(base_types::MapEnumValue("Version".into()))
            });
        }
        for field in [P::IsAbstractType, P::DefinesInstanceTypeKind] {
            props
                .entry(field.as_property_name())
                .or_insert_with(|| BaseValue::BooleanValue(MapBoolean(false)));
        }
        saved.push(SavedHolon::new(id.local_id().clone(), props, None, MapInteger(1)));
        if let Some(describing_key) = record["type"].as_str() {
            if let Some(describing_id) = ids.get(describing_key) {
                relationships.insert(
                    (id.clone(), R::DescribedBy.as_relationship_name()),
                    vec![describing_id.clone()],
                );
            }
        }
        if let Some(edges) = record["relationships"].as_array() {
            for edge in edges {
                let name = edge["name"].as_str().unwrap().to_relationship_name();
                let targets: Vec<_> = edge["target"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|target| ids.get(target["$ref"].as_str()?).cloned())
                    .collect();
                if !targets.is_empty() {
                    relationships.insert((id.clone(), name), targets);
                }
            }
        }
    }
    build_context_with_saved_holons(saved, relationships)
}

fn saved(context: &Arc<TransactionContext>, key: &str) -> Result<HolonReference, HolonError> {
    Ok(context.lookup().get_saved_holon_by_key(&key.into())?.into())
}

fn keyed(expected: &str) -> KeyComposition {
    KeyComposition::Keyed(expected.into())
}

fn input(name: &str, defect: KeyInputDefect) -> KeyComposition {
    KeyComposition::Failed(KeyCompositionFailure::Input {
        role: KeyInputRole::Subject,
        name: name.into(),
        defect,
    })
}

fn typed(
    context: &Arc<TransactionContext>,
    key: &str,
    descriptor: &str,
) -> Result<TransientReference, HolonError> {
    let mut holon = new_test_holon(context, key)?;
    holon.with_descriptor(saved(context, descriptor)?)?;
    Ok(holon)
}

#[test]
fn composition_reuses_the_registered_effective_descriptor() -> Result<(), HolonError> {
    use crate::core_shared_objects::{
        descriptor_registry::EffectiveHolonDescriptorRegistry, read_observations::DerivationProbe,
    };

    let context = corpus();
    let target = saved(&context, "Schema.HolonType")?;
    let registry = Arc::new(EffectiveHolonDescriptorRegistry::new(&context.space_manager()));
    context.space_manager().attach_descriptor_registry(&registry);
    let prepared = ComputedEffectiveSchema::resolve(&target)?.materialize(&registry.context()?)?;
    registry.publish(target.holon_id()?, &prepared)?;

    let mut subject = typed(&context, "schema", "Schema.HolonType")?;
    subject.with_property_value(P::SchemaName, "Example Schema")?;
    let saved_schema = saved(&context, "MAP Core Schema-v0.0.12")?;
    let probe = DerivationProbe::start(true);
    assert_eq!(compose_key(&subject.into())?, keyed("Example Schema"));
    assert_eq!(compose_key(&saved_schema)?, keyed("MAP Core Schema-v0.0.12"));
    let counters = probe.finish().0;
    assert_eq!(counters["saved_restoration_successes"], 2);
    assert!(!counters.contains_key("schema_resolution_requests"));
    Ok(())
}

#[test]
fn type_name_failures_identify_the_holon_supplying_the_name() -> Result<(), HolonError> {
    let context = corpus();
    let mut descriptor = typed(&context, "descriptor", "MetaHolonType.MetaTypeDescriptor")?;
    let parent = new_test_holon(&context, "nameless-parent")?;
    descriptor.add_related_holons(R::Extends, vec![parent.into()])?;
    assert_eq!(compose_key(&(&descriptor).into())?, input("TypeName", KeyInputDefect::Missing));
    descriptor.with_property_value(P::TypeName, "Descriptor")?;
    assert_eq!(
        compose_key(&descriptor.into())?,
        KeyComposition::Failed(KeyCompositionFailure::Input {
            role: KeyInputRole::Parent,
            name: "TypeName".into(),
            defect: KeyInputDefect::Missing,
        })
    );

    let mut describing_type = new_test_holon(&context, "nameless-describing-type")?;
    describing_type
        .add_related_holons(R::Extends, vec![saved(&context, "DescribedTypeRule.KeyRuleType")?])?;
    let mut subject = new_test_holon(&context, "subject")?;
    subject.with_descriptor(describing_type.into())?;
    subject.with_property_value(P::TypeName, "Subject")?;
    assert_eq!(
        compose_key(&subject.into())?,
        KeyComposition::Failed(KeyCompositionFailure::Input {
            role: KeyInputRole::DescribingType,
            name: "TypeName".into(),
            defect: KeyInputDefect::Missing,
        })
    );
    Ok(())
}

fn user_type(
    context: &Arc<TransactionContext>,
    rule: HolonReference,
    properties: Vec<HolonReference>,
    relationships: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    let mut descriptor = new_descriptor_holon(context, "example-type", "Example", "Holon")?;
    descriptor.add_related_holons(R::Extends, vec![saved(context, "HolonType.TypeDescriptor")?])?;
    descriptor.add_related_holons(R::InstanceKeyRule, vec![rule])?;
    descriptor.add_related_holons(R::InstanceProperties, properties)?;
    descriptor.add_related_holons(R::InstanceRelationships, relationships)?;
    Ok(descriptor)
}

#[test]
fn composed_built_in_keys_use_the_generated_descriptors() -> Result<(), HolonError> {
    let context = corpus();
    for key in [
        "MAP Core Schema-v0.0.12",
        "EnumVariantValueType.ValueType",
        "MapEnumVariantValueType.EnumVariantValueType",
        "TypeDescriptor",
        "HolonType.TypeDescriptor",
        "DeclaredRelationshipType.RelationshipType",
        "InverseRelationshipType.RelationshipType",
        "(TypeDescriptor)-[Extends]->(TypeDescriptor)",
        "Canonical.DescribedTypeRule",
        "HolonSpaceNameRule.FormatRule",
        "ThemeTokenAssignmentPairRule.RelationshipPairRule",
        "ExactlyOne.CardinalityConstraint",
    ] {
        assert_eq!(compose_key(&saved(&context, key)?)?, keyed(key), "{key}");
    }
    let mut space = typed(&context, "authored-space", "HolonSpace.HolonType")?;
    space.with_property_value("HolonSpaceName", "Example Space")?;
    assert_eq!(compose_key(&space.into())?, keyed("Example Space"));
    Ok(())
}

#[test]
fn relationship_keys_use_saved_endpoint_records_and_limit_the_anchor_fallback(
) -> Result<(), HolonError> {
    let context = corpus();
    let mut subject = typed(
        &context,
        "authored-relationship",
        "MetaDeclaredRelationshipType.MetaRelationshipType",
    )?;
    subject.with_property_value(P::TypeName, "DeclaredRelationshipType")?;
    assert_eq!(compose_key(&(&subject).into())?, input("SourceType", KeyInputDefect::Missing));
    let source = saved(&context, "HolonType.TypeDescriptor")?;
    let cached = crate::SmartReference::new_with_properties(
        context.space_read_handle(),
        source.holon_id()?,
        PropertyMap::from([(
            P::Key.as_property_name(),
            BaseValue::StringValue("cached-key".into()),
        )]),
    );
    subject.with_property_value(P::TypeName, "ExampleRelationship")?;
    subject.add_related_holons(R::SourceType, vec![cached.into()])?;
    assert_eq!(compose_key(&(&subject).into())?, input("TargetType", KeyInputDefect::Missing));
    subject.add_related_holons(R::TargetType, vec![saved(&context, "Schema.HolonType")?])?;
    assert_eq!(
        compose_key(&subject.into())?,
        keyed("(HolonType.TypeDescriptor)-[ExampleRelationship]->(Schema.HolonType)")
    );
    Ok(())
}

#[test]
fn type_name_and_none_have_explicit_outcomes_and_do_not_write() -> Result<(), HolonError> {
    let context = corpus();
    let descriptor = user_type(
        &context,
        saved(&context, "Canonical.TypeNameRule")?,
        vec![saved(&context, "TypeName.PropertyType")?],
        vec![],
    )?;
    let mut named = new_test_holon(&context, "authored")?;
    named.with_descriptor(descriptor.into())?;
    assert_eq!(compose_key(&(&named).into())?, input("TypeName", KeyInputDefect::Missing));
    named.with_property_value(P::TypeName, "LocalName")?;
    assert_eq!(compose_key(&(&named).into())?, keyed("LocalName"));
    assert_eq!(named.key()?, Some("authored".into()));
    for key in [None, Some("authored".into())] {
        let mut subject = context.mutation().new_holon(key.clone())?;
        subject.with_descriptor(saved(&context, "HolonType.TypeDescriptor")?)?;
        assert_eq!(compose_key(&(&subject).into())?, KeyComposition::Keyless);
        assert_eq!(subject.key()?, key);
    }
    Ok(())
}

#[test]
fn abstract_variants_require_a_unique_parent_and_concrete_variants_require_owner_evidence(
) -> Result<(), HolonError> {
    let context = corpus();
    let mut variant = typed(&context, "authored", "MetaEnumVariantValueType.MetaValueType")?;
    variant.with_property_value(P::TypeName, "Example")?;
    variant.with_property_value(P::IsAbstractType, false)?;
    assert_eq!(
        compose_key(&(&variant).into())?,
        KeyComposition::Failed(KeyCompositionFailure::NotPublicationCandidate)
    );
    variant.with_property_value(P::IsAbstractType, true)?;
    assert_eq!(compose_key(&(&variant).into())?, input("Extends", KeyInputDefect::Missing));
    variant.add_related_holons(
        R::Extends,
        vec![
            saved(&context, "EnumVariantValueType.ValueType")?,
            saved(&context, "ValueType.TypeDescriptor")?,
        ],
    )?;
    assert_eq!(
        compose_key(&variant.into())?,
        input("Extends", KeyInputDefect::Ambiguous { count: 2 })
    );
    Ok(())
}

#[test]
fn constraint_names_are_preserved_and_incomplete_constraints_fail() -> Result<(), HolonError> {
    let context = corpus();
    let mut subject = typed(&context, "authored", "CardinalityConstraint.ConstraintType")?;
    assert_eq!(compose_key(&(&subject).into())?, input("ConstraintName", KeyInputDefect::Missing));
    for invalid in ["", "name\0suffix"] {
        subject.with_property_value(P::ConstraintName, invalid)?;
        assert_eq!(
            compose_key(&(&subject).into())?,
            input("ConstraintName", KeyInputDefect::Invalid)
        );
    }
    subject.with_property_value(P::ConstraintName, " Name.With Spaces ")?;
    assert_eq!(compose_key(&(&subject).into())?, keyed(" Name.With Spaces .CardinalityConstraint"));
    subject
        .add_related_holons(R::DescribedBy, vec![saved(&context, "ConstraintType.HolonType")?])?;
    assert_eq!(
        compose_key(&subject.into())?,
        input("DescribedBy", KeyInputDefect::Ambiguous { count: 2 })
    );

    let mut wrong_type = new_descriptor_holon(&context, "wrong-type", "NotAConstraint", "Holon")?;
    wrong_type.add_related_holons(R::Extends, vec![saved(&context, "Constraint.HolonType")?])?;
    let mut subject = new_test_holon(&context, "wrong")?;
    subject.with_descriptor(wrong_type.into())?;
    subject.with_property_value(P::ConstraintName, "Name")?;
    assert_eq!(compose_key(&subject.into())?, input("DescribedBy", KeyInputDefect::Invalid));

    let mut abstract_type =
        new_descriptor_holon(&context, "abstract-type", "AbstractConstraint", "Holon")?;
    abstract_type.with_property_value(P::IsAbstractType, true)?;
    abstract_type.add_related_holons(
        R::Extends,
        vec![saved(&context, "CardinalityConstraint.ConstraintType")?],
    )?;
    let mut subject = new_test_holon(&context, "abstract-constraint")?;
    subject.with_descriptor(abstract_type.into())?;
    subject.with_property_value(P::ConstraintName, "Name")?;
    assert_eq!(compose_key(&subject.into())?, input("DescribedBy", KeyInputDefect::Invalid));
    Ok(())
}

#[test]
fn effective_selection_defects_are_outcomes_and_failed_reads_remain_errors(
) -> Result<(), HolonError> {
    let context = corpus();
    let mut unsupported = new_descriptor_holon(&context, "unsupported", "Unsupported", "Holon")?;
    unsupported.add_related_holons(R::Extends, vec![saved(&context, "KeyRuleType.HolonType")?])?;
    let mut rule = new_test_holon(&context, "rule")?;
    rule.with_descriptor(unsupported.into())?;
    let mut subject = new_test_holon(&context, "subject")?;
    assert_eq!(compose_key(&(&subject).into())?, input("DescribedBy", KeyInputDefect::Missing));

    let descriptor = user_type(&context, rule.into(), vec![], vec![])?;
    subject.with_descriptor(descriptor.into())?;
    assert_eq!(
        compose_key(&subject.into())?,
        KeyComposition::Failed(KeyCompositionFailure::Selection(
            KeyRuleSelectionDefect::UnsupportedStrategy
        ))
    );

    let missing = crate::SmartReference::new_from_id(
        context.space_read_handle(),
        HolonId::Local(LocalId(vec![254; 39])),
    );
    assert!(matches!(compose_key(&missing.into()), Err(HolonError::HolonNotFound(_))));
    Ok(())
}

fn format_rule(
    context: &Arc<TransactionContext>,
    template: &str,
    parameters: Vec<HolonReference>,
) -> Result<TransientReference, HolonError> {
    let mut rule = typed(context, "format-rule", "FormatRule.KeyRuleType")?;
    rule.with_property_value(P::TemplateString, template)?;
    rule.add_related_holons(R::TemplateParameters, parameters)?;
    Ok(rule)
}

#[test]
fn format_reads_ordered_explicit_values_and_checks_key_shape() -> Result<(), HolonError> {
    let context = corpus();
    let name = saved(&context, "TypeName.PropertyType")?;
    let display = saved(&context, "DisplayName.PropertyType")?;
    let mut rule = format_rule(&context, "{1}[.{0}]", vec![display.clone(), name.clone()])?;
    let descriptor = user_type(&context, (&rule).into(), vec![name, display], vec![])?;
    let mut subject = new_test_holon(&context, "authored")?;
    subject.with_descriptor(descriptor.into())?;
    assert_eq!(
        compose_key(&(&subject).into())?,
        KeyComposition::Failed(KeyCompositionFailure::MissingTemplateInput { position: 1 })
    );
    subject.with_property_value(P::TypeName, "Required")?;
    assert_eq!(compose_key(&(&subject).into())?, keyed("Required"));
    assert_eq!(subject.property_value(P::DisplayName)?, None);
    subject.with_property_value(P::DisplayName, "Optional")?;
    assert_eq!(compose_key(&(&subject).into())?, keyed("Required.Optional"));
    subject.with_property_value(P::DisplayName, 7)?;
    assert_eq!(
        compose_key(&(&subject).into())?,
        KeyComposition::Failed(KeyCompositionFailure::InvalidTemplateInput {
            position: 0,
            kind: BaseValueKind::Integer
        })
    );
    subject.remove_property_value(P::DisplayName)?;
    rule.with_property_value(P::TemplateString, "[0][1]")?;
    subject.remove_property_value(P::TypeName)?;
    assert_eq!(
        compose_key(&(&subject).into())?,
        KeyComposition::Failed(KeyCompositionFailure::EmptyKey)
    );
    subject.with_property_value(P::TypeName, "é".repeat(MAX_CANONICAL_KEY_BYTES / 2))?;
    assert!(
        matches!(compose_key(&(&subject).into())?, KeyComposition::Keyed(key) if key.0.len() == MAX_CANONICAL_KEY_BYTES)
    );
    subject.with_property_value(P::TypeName, "é".repeat(MAX_CANONICAL_KEY_BYTES / 2 + 1))?;
    assert_eq!(
        compose_key(&(&subject).into())?,
        KeyComposition::Failed(KeyCompositionFailure::OversizedKey {
            max_bytes: MAX_CANONICAL_KEY_BYTES
        })
    );
    subject.with_property_value(P::TypeName, "contains\0nul")?;
    assert_eq!(
        compose_key(&subject.into())?,
        KeyComposition::Failed(KeyCompositionFailure::NulInKey)
    );
    Ok(())
}

#[test]
fn unused_format_rules_report_syntax_range_coverage_and_kind_defects() -> Result<(), HolonError> {
    use base_types::positional_string_template::TemplateConfigurationDefect as D;
    use KeyRuleConfigurationDefect as C;
    let context = corpus();
    let name = saved(&context, "TypeName.PropertyType")?;
    let mut bytes = new_descriptor_holon(&context, "bytes-property", "Bytes", "Property")?;
    bytes.add_related_holons(R::Extends, vec![saved(&context, "PropertyType.TypeDescriptor")?])?;
    bytes.add_related_holons(R::ValueType, vec![saved(&context, "BytesValueType.ValueType")?])?;
    let rule = format_rule(&context, "{0}[{0}-{9}]", vec![name.clone(), bytes.into()])?;
    let defects = check_key_rule_configuration(&rule.into())?;
    assert!(matches!(
        defects.as_slice(),
        [
            C::Template(D::IndexOutOfRange { .. }),
            C::Template(D::UnusedParameter { position: 1 }),
            C::Template(D::UnsupportedParameterKind { position: 1, kind: BaseValueKind::Bytes }),
        ]
    ));

    let rule = format_rule(&context, "{0}[.{01}]", vec![name.clone()])?;
    assert!(matches!(check_key_rule_configuration(&rule.into())?.as_slice(), [C::Syntax(_)]));

    let rule = format_rule(&context, "literal", vec![])?;
    assert_eq!(check_key_rule_configuration(&rule.into())?, vec![C::MissingTemplateParameters]);

    let rule = format_rule(&context, "{0}", vec![saved(&context, "PropertyType.TypeDescriptor")?])?;
    assert_eq!(
        check_key_rule_configuration(&rule.into())?,
        vec![C::Parameter { position: 0, defect: KeyInputDefect::Missing }]
    );
    let rule = format_rule(&context, "{0}[.{1}]", vec![name.clone()])?;
    let descriptor = user_type(&context, rule.into(), vec![name], vec![])?;
    let mut subject = new_test_holon(&context, "subject")?;
    subject.with_descriptor(descriptor.into())?;
    assert!(matches!(
        compose_key(&subject.into())?,
        KeyComposition::Failed(KeyCompositionFailure::Configuration(defects))
            if matches!(defects.as_slice(), [C::Template(D::IndexOutOfRange { .. })])
    ));
    Ok(())
}

fn relationship(
    context: &Arc<TransactionContext>,
    key: &str,
    name: &str,
    direction: H,
) -> Result<TransientReference, HolonError> {
    let mut relationship = new_descriptor_holon(context, key, name, "Relationship")?;
    relationship.add_related_holons(
        R::Extends,
        vec![saved(context, &direction.descriptor_key(&H::RelationshipType).0)?],
    )?;
    relationship.add_related_holons(
        R::Constraints,
        vec![saved(context, "ExactlyOne.CardinalityConstraint")?],
    )?;
    relationship.with_property_value(P::IsDefinitional, true)?;
    relationship
        .with_property_value(P::TargetBinding, base_types::MapEnumValue("Version".into()))?;
    Ok(relationship)
}

#[test]
fn pair_strategy_uses_exact_staged_targets_and_does_not_recurse_through_cycles(
) -> Result<(), HolonError> {
    let context = corpus();
    let mutation = context.mutation();
    let first = mutation.stage_new_holon(relationship(
        &context,
        "first",
        "First",
        H::DeclaredRelationshipType,
    )?)?;
    let second = mutation.stage_new_holon(relationship(
        &context,
        "second",
        "Second",
        H::DeclaredRelationshipType,
    )?)?;
    let mut rule = typed(&context, "pair", "RelationshipPairRule.KeyRuleType")?;
    rule.with_property_value(P::TemplateString, "{1}.{0}.{1}")?;
    rule.add_related_holons(R::FirstKeyRelationship, vec![(&first).into()])?;
    rule.add_related_holons(R::SecondKeyRelationship, vec![(&second).into()])?;
    assert_eq!(check_key_rule_configuration(&(&rule).into())?, vec![]);
    let rule = mutation.stage_new_holon(rule)?;
    let descriptor = mutation.stage_new_holon(user_type(
        &context,
        rule.into(),
        vec![],
        vec![first.into(), second.into()],
    )?)?;

    let mut participant = new_test_holon(&context, "stored-first")?;
    participant.with_descriptor((&descriptor).into())?;
    let mut subject = new_test_holon(&context, "stored-subject")?;
    subject.with_descriptor(descriptor.into())?;
    assert_eq!(compose_key(&(&subject).into())?, input("First", KeyInputDefect::Missing));

    let mut participant: crate::StagedReference =
        context.mutation().stage_new_holon(participant)?;
    let mut subject = context.mutation().stage_new_holon(subject)?;
    subject.add_related_holons_ungoverned("First", vec![(&participant).into()])?;
    subject.add_related_holons_ungoverned("Second", vec![(&subject).into()])?;
    assert_eq!(
        compose_key(&(&subject).into())?,
        keyed("stored-subject.stored-first.stored-subject")
    );

    participant.add_related_holons_ungoverned("First", vec![(&subject).into()])?;
    participant.add_related_holons_ungoverned("Second", vec![(&participant).into()])?;
    assert_eq!(
        compose_key(&(&participant).into())?,
        keyed("stored-first.stored-subject.stored-first")
    );
    subject.add_related_holons_ungoverned("First", vec![(&subject).into()])?;
    assert_eq!(
        compose_key(&subject.into())?,
        input("First", KeyInputDefect::Ambiguous { count: 2 })
    );
    Ok(())
}

#[test]
fn pair_configuration_reports_theme_selectors_and_rejects_ineligible_relationships(
) -> Result<(), HolonError> {
    use KeyRuleConfigurationDefect as C;
    let context = corpus();
    let theme = saved(&context, "ThemeTokenAssignmentPairRule.RelationshipPairRule")?;
    assert_eq!(
        check_key_rule_configuration(&theme)?,
        vec![
            C::Selector { position: 0, defect: KeyInputDefect::Missing },
            C::Selector { position: 1, defect: KeyInputDefect::Missing },
        ]
    );

    let mut first = relationship(&context, "first", "First", H::DeclaredRelationshipType)?;
    first.with_property_value(P::TargetBinding, base_types::MapEnumValue("Lineage".into()))?;
    let mut second = relationship(&context, "second", "Second", H::DeclaredRelationshipType)?;
    second.with_property_value(P::IsDefinitional, false)?;
    let mut rule = typed(&context, "pair", "RelationshipPairRule.KeyRuleType")?;
    rule.with_property_value(P::TemplateString, "{0}.{1}")?;
    rule.add_related_holons(R::FirstKeyRelationship, vec![first.into()])?;
    rule.add_related_holons(R::SecondKeyRelationship, vec![second.into()])?;
    assert_eq!(
        check_key_rule_configuration(&rule.into())?,
        vec![
            C::Selector { position: 0, defect: KeyInputDefect::Invalid },
            C::Selector { position: 1, defect: KeyInputDefect::Invalid },
        ]
    );
    Ok(())
}

#[test]
fn a_selected_descriptor_cannot_bind_to_an_unrelated_declaration_with_the_same_name(
) -> Result<(), HolonError> {
    let context = corpus();
    let first = relationship(&context, "first", "First", H::DeclaredRelationshipType)?;
    let second = relationship(&context, "second", "Second", H::DeclaredRelationshipType)?;
    let impostor = relationship(&context, "impostor", "First", H::DeclaredRelationshipType)?;
    let mut rule = typed(&context, "pair", "RelationshipPairRule.KeyRuleType")?;
    rule.with_property_value(P::TemplateString, "{0}.{1}")?;
    rule.add_related_holons(R::FirstKeyRelationship, vec![first.into()])?;
    rule.add_related_holons(R::SecondKeyRelationship, vec![(&second).into()])?;
    let descriptor =
        user_type(&context, rule.into(), vec![], vec![impostor.into(), second.into()])?;
    let mut subject = new_test_holon(&context, "subject")?;
    subject.with_descriptor(descriptor.into())?;
    assert_eq!(compose_key(&subject.into())?, input("First", KeyInputDefect::NotLicensed));
    Ok(())
}

#[test]
fn inverse_selector_is_bound_through_its_exact_declared_partner() -> Result<(), HolonError> {
    let context = corpus();
    let mut owner_type = new_descriptor_holon(&context, "owner-type", "Owner", "Holon")?;
    let mut inverse =
        relationship(&context, "inverse", "OwnerOfAssignment", H::InverseRelationshipType)?;
    inverse.add_related_holons(R::TargetType, vec![(&owner_type).into()])?;
    inverse.with_property_value(P::TargetBinding, base_types::MapEnumValue("Lineage".into()))?;
    let mut forward =
        relationship(&context, "forward", "Assignments", H::DeclaredRelationshipType)?;
    forward.remove_related_holons(
        R::Constraints,
        vec![saved(&context, "ExactlyOne.CardinalityConstraint")?],
    )?;
    forward.add_related_holons(
        R::Constraints,
        vec![saved(&context, "ZeroOrMore.CardinalityConstraint")?],
    )?;
    forward.add_related_holons(R::HasInverse, vec![(&inverse).into()])?;
    owner_type.add_related_holons(R::InstanceRelationships, vec![(&forward).into()])?;
    let token = relationship(&context, "token", "Token", H::DeclaredRelationshipType)?;

    let mut rule = typed(&context, "pair", "RelationshipPairRule.KeyRuleType")?;
    rule.with_property_value(P::TemplateString, "{0}.{1}.Assignment")?;
    rule.add_related_holons(R::FirstKeyRelationship, vec![(&inverse).into()])?;
    rule.add_related_holons(R::SecondKeyRelationship, vec![(&token).into()])?;
    let rule: HolonReference = rule.into();
    assert_eq!(check_key_rule_configuration(&rule)?, vec![]);
    let descriptor = user_type(&context, rule.clone(), vec![], vec![token.into()])?;
    let mut subject = new_test_holon(&context, "assignment")?;
    subject.with_descriptor(descriptor.into())?;
    assert_eq!(
        compose_key(&subject.into())?,
        KeyComposition::Failed(KeyCompositionFailure::NotPublicationCandidate)
    );

    let impostor =
        relationship(&context, "impostor", "OwnerOfAssignment", H::InverseRelationshipType)?;
    forward.remove_related_holons(R::HasInverse, vec![inverse.into()])?;
    forward.add_related_holons(R::HasInverse, vec![impostor.into()])?;
    assert_eq!(
        check_key_rule_configuration(&rule)?,
        vec![KeyRuleConfigurationDefect::Selector { position: 0, defect: KeyInputDefect::Missing }]
    );
    Ok(())
}
