use super::support::emit_descriptor_product_rule;
use super::support::{readiness_fixture, Fixture};
use crate::{
    assess_commit_candidates, validate_commit_candidates, DescriptorRuleProducts,
    ValidationCollector,
};
use base_types::{BaseValue, MapBoolean, MapInteger, MapString};
use core_types::{CommitValidationViolationKind, HolonError, ValidationSubjectPath};
use holons_core::{HolonReference, WritableHolon};
use type_names::{CoreRelationshipTypeName, CoreValidationRuleName};

use holons_core::{
    descriptors::{same_definition, ConstraintContributions},
    ExtendsLineageDiagnosis, ReadableHolon,
};

const NUMERIC_RANGE: &str = "NumericRangeConstraint.ConstraintType";

const BOUNDED: [&str; 4] = [
    "StringLengthConstraint.ConstraintType",
    "BytesLengthConstraint.ConstraintType",
    NUMERIC_RANGE,
    "ItemCountConstraint.ConstraintType",
];
const CARDINALITY: &str = "CardinalityConstraint.ConstraintType";
const UNIQUE: &str = "UniqueItemsConstraint.ConstraintType";
const TEMPLATE_SYNTAX: &str = "PositionalStringTemplateSyntaxConstraint.ConstraintType";

fn fixture() -> Result<Fixture, HolonError> {
    add_constraint_definitions(Fixture::new()?)
}

fn fixture_with_commit_roots() -> Result<Fixture, HolonError> {
    add_constraint_definitions(readiness_fixture()?)
}

fn add_constraint_definitions(mut fixture: Fixture) -> Result<Fixture, HolonError> {
    fixture.node("ConstraintType.HolonType")?;
    fixture.link(
        "ConstraintType.HolonType",
        CoreRelationshipTypeName::Extends,
        "HolonType.TypeDescriptor",
    )?;
    for key in BOUNDED.into_iter().chain([CARDINALITY, UNIQUE, TEMPLATE_SYNTAX]) {
        fixture.node(key)?;
        fixture.link(key, CoreRelationshipTypeName::Extends, "ConstraintType.HolonType")?;
        fixture.link(
            key,
            CoreRelationshipTypeName::ApplicableToDescriptorTypes,
            "StringValueType.ValueType",
        )?;
    }
    fixture.complete_versioning(&["ConstraintType.HolonType", CARDINALITY])?;
    fixture.node("Schema.HolonType")?;
    declare_relationship(&mut fixture, "ConstraintType.HolonType", "RuleOf", "Schema.HolonType")?;
    // Fixture metadata belongs to its explicit describing contract as well.
    for name in [
        "Key",
        "TypeName",
        "IsAbstractType",
        "IsValueRequired",
        "ConstraintName",
        "ValidationActivation",
        "Minimum",
        "Maximum",
        "MinimumIsInclusive",
        "MaximumIsInclusive",
    ] {
        let key = format!("{name}.ConfigurationProperty");
        fixture.node(&key)?;
        fixture.nodes.get_mut(&key).unwrap().with_property_value("TypeName", name)?;
        if ["Minimum", "Maximum", "MinimumIsInclusive", "MaximumIsInclusive"].contains(&name) {
            for family in BOUNDED {
                fixture.link(family, CoreRelationshipTypeName::InstanceProperties, &key)?;
            }
            if ["Minimum", "Maximum"].contains(&name) {
                fixture.link(CARDINALITY, CoreRelationshipTypeName::InstanceProperties, &key)?;
            }
        } else {
            fixture.link(
                "ConstraintType.HolonType",
                CoreRelationshipTypeName::InstanceProperties,
                &key,
            )?;
        }
    }
    Ok(fixture)
}

/// Complete the relationship policy read by governed staged mutation.
fn declare_relationship(
    fixture: &mut Fixture,
    owner: &str,
    name: &str,
    target: &str,
) -> Result<(), HolonError> {
    let key = format!("{name}.ConstraintFixtureRelationship");
    let mut relationship = fixture.node(&key)?;
    relationship
        .with_property_value("TypeName", name)?
        .with_property_value("AllowsDuplicates", false)?
        .with_property_value("IsOrdered", false)?
        .with_property_value("IsDefinitional", true)?
        .with_property_value("MembershipFixedAtFirstCommit", false)?;
    fixture.link(&key, CoreRelationshipTypeName::Extends, "DeclaredRelationshipType")?;
    fixture.link(&key, CoreRelationshipTypeName::SourceType, owner)?;
    fixture.link(&key, CoreRelationshipTypeName::TargetType, target)?;
    fixture.link(owner, CoreRelationshipTypeName::InstanceRelationships, &key)
}

fn configured(
    fixture: &mut Fixture,
    key: &str,
    family: &str,
) -> Result<HolonReference, HolonError> {
    let mut constraint = fixture.node(key)?;
    constraint
        .with_property_value("ValidationActivation", super::support::activation("Enabled"))?;
    fixture.link(key, CoreRelationshipTypeName::DescribedBy, family)?;
    Ok(constraint)
}

#[test]
fn bounded_configuration_boundaries_are_declarations_without_evaluators() -> Result<(), HolonError>
{
    for family in BOUNDED {
        for (minimum, maximum, lower, upper, accepted) in [
            (None, None, None, None, false),
            (Some(0), None, Some(true), None, true),
            (None, Some(8), None, Some(false), true),
            (Some(2), Some(8), Some(false), Some(false), true),
            (Some(0), Some(1), Some(false), Some(false), true),
            (Some(2), Some(2), Some(true), Some(true), true),
            (Some(2), Some(2), Some(false), Some(true), false),
            (Some(2), Some(2), Some(true), Some(false), false),
            (Some(8), Some(2), Some(true), Some(true), false),
            (Some(-1), None, Some(true), None, family == NUMERIC_RANGE),
            (None, Some(-1), None, Some(true), family == NUMERIC_RANGE),
            (Some(0), None, None, None, false),
            (None, Some(8), None, None, false),
            (None, Some(8), Some(true), Some(true), false),
            (Some(0), None, Some(true), Some(true), false),
        ] {
            let mut fixture = fixture()?;
            let mut constraint = configured(&mut fixture, "Configured", family)?;
            for (name, value) in [("Minimum", minimum), ("Maximum", maximum)] {
                if let Some(value) = value {
                    constraint.with_property_value(name, value as i64)?;
                }
            }
            for (name, value) in [("MinimumIsInclusive", lower), ("MaximumIsInclusive", upper)] {
                if let Some(value) = value {
                    constraint.with_property_value(name, value)?;
                }
            }

            let packages = fixture.constraint_packages(fixture.diagnoses())?;
            let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
            let mut collector = ValidationCollector::default();
            assert_eq!(
                assessment.assess_constraint(&constraint, &mut collector)?,
                accepted,
                "{family}: {minimum:?} {maximum:?} {lower:?} {upper:?}"
            );
            assert_eq!(collector.observations().effective_constraint_count, 0);
            assert_eq!(collector.observations().constraint_declaration_count, 1);
            let report = collector.into_report();
            assert_eq!(report.is_accepted(), accepted);
            assert!(report.violations.iter().all(|finding| matches!(&finding.kind,
                CommitValidationViolationKind::RuleViolation { code } if code == "DS-CONSTRAINT-003")));
        }
    }
    Ok(())
}

#[test]
fn cardinality_and_presence_only_uniqueness_have_distinct_configuration_contracts(
) -> Result<(), HolonError> {
    for (family, fields, accepted) in [
        (CARDINALITY, vec![], false),
        (CARDINALITY, vec![("Minimum", BaseValue::IntegerValue(MapInteger(0)))], true),
        (
            CARDINALITY,
            vec![
                ("Minimum", BaseValue::IntegerValue(MapInteger(2))),
                ("Maximum", BaseValue::IntegerValue(MapInteger(2))),
            ],
            true,
        ),
        (CARDINALITY, vec![("Minimum", BaseValue::IntegerValue(MapInteger(-1)))], false),
        (
            CARDINALITY,
            vec![
                ("Minimum", BaseValue::IntegerValue(MapInteger(2))),
                ("Maximum", BaseValue::IntegerValue(MapInteger(1))),
            ],
            false,
        ),
        (
            CARDINALITY,
            vec![
                ("Minimum", BaseValue::IntegerValue(MapInteger(0))),
                ("MinimumIsInclusive", BaseValue::BooleanValue(MapBoolean(true))),
            ],
            false,
        ),
        (UNIQUE, vec![], true),
        (UNIQUE, vec![("Enabled", BaseValue::BooleanValue(MapBoolean(false)))], false),
        (UNIQUE, vec![("Enabled", BaseValue::BooleanValue(MapBoolean(true)))], false),
        (UNIQUE, vec![("Minimum", BaseValue::IntegerValue(MapInteger(0)))], false),
        (
            BOUNDED[0],
            vec![
                ("Minimum", BaseValue::StringValue(MapString("0".into()))),
                ("MinimumIsInclusive", BaseValue::BooleanValue(MapBoolean(true))),
            ],
            false,
        ),
        (
            BOUNDED[0],
            vec![
                ("Minimum", BaseValue::IntegerValue(MapInteger(0))),
                ("MinimumIsInclusive", BaseValue::StringValue(MapString("true".into()))),
            ],
            false,
        ),
    ] {
        let mut fixture = fixture()?;
        let mut constraint = configured(&mut fixture, "Configured", family)?;
        for (name, value) in fields {
            constraint.with_property_value(name, value)?;
        }

        let mut collector = ValidationCollector::default();
        let packages = fixture.constraint_packages(fixture.diagnoses())?;
        let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
        assert_eq!(
            assessment.assess_constraint(&constraint, &mut collector)?,
            accepted,
            "{family}"
        );
        assert_eq!(collector.into_report().is_accepted(), accepted);
    }
    Ok(())
}

#[test]
fn broader_local_constraints_preserve_inherited_obligations_and_check_reusable_rules_once(
) -> Result<(), HolonError> {
    let mut fixture = fixture()?;
    let mut inherited = configured(&mut fixture, "Inherited", BOUNDED[0])?;
    inherited
        .with_property_value("Minimum", 3_i64)?
        .with_property_value("Maximum", 80_i64)?
        .with_property_value("MinimumIsInclusive", true)?
        .with_property_value("MaximumIsInclusive", true)?;
    let mut broader = configured(&mut fixture, "Broader", BOUNDED[0])?;
    broader
        .with_property_value("Minimum", 1_i64)?
        .with_property_value("Maximum", 100_i64)?
        .with_property_value("MinimumIsInclusive", true)?
        .with_property_value("MaximumIsInclusive", true)?;
    fixture.link(
        "StringValueType.ValueType",
        CoreRelationshipTypeName::Constraints,
        "Inherited",
    )?;
    fixture.node("Child")?;
    fixture.link("Child", CoreRelationshipTypeName::Extends, "StringValueType.ValueType")?;
    fixture.link("Child", CoreRelationshipTypeName::Constraints, "Broader")?;

    let diagnoses = fixture.diagnoses();
    let packages = fixture.constraint_packages(std::sync::Arc::clone(&diagnoses))?;
    let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
    let mut products = DescriptorRuleProducts::new(std::sync::Arc::clone(&diagnoses));
    let mut collector = ValidationCollector::default();
    let mut attachment_count = 0;
    for key in ["StringValueType.ValueType", "Child"] {
        let diagnosis = ExtendsLineageDiagnosis::assess(&fixture.nodes[key])?;
        let lineage = diagnosis.valid_lineage().unwrap();
        attachment_count += ConstraintContributions::resolve(lineage)?.effective.len();
        assert!(assessment.assess_descriptor(lineage, &mut products, &mut collector)?);
    }
    assert_eq!(collector.observations().constraint_attachment_count, attachment_count);
    assert_eq!(collector.observations().constraint_declaration_count, 2);
    assert_eq!(collector.observations().effective_constraint_count, 0);
    assert!(collector.into_report().is_accepted());
    let subject = fixture.nodes["Child"].clone();
    let findings = emit_descriptor_product_rule(
        &mut fixture,
        CoreValidationRuleName::InheritedValueConstraintNonRelaxation,
        &products,
        &subject,
    )?;
    assert!(findings.is_empty());
    Ok(())
}

#[test]
fn malformed_effective_state_cannot_remove_or_reattribute_an_inherited_constraint(
) -> Result<(), HolonError> {
    for remove in [true, false] {
        let mut fixture = fixture()?;
        configured(&mut fixture, "Inherited", UNIQUE)?;
        fixture.link(
            "StringValueType.ValueType",
            CoreRelationshipTypeName::Constraints,
            "Inherited",
        )?;
        fixture.node("Child")?;
        fixture.link("Child", CoreRelationshipTypeName::Extends, "StringValueType.ValueType")?;
        let subject = fixture.nodes["Child"].clone();

        let diagnosis = ExtendsLineageDiagnosis::assess(&subject)?;
        let lineage = diagnosis.valid_lineage().unwrap();
        let mut contributions = ConstraintContributions::resolve(lineage)?;
        // Deliberately bypass the kernel's additive construction. Normal authoring
        // cannot express removal or provenance replacement of inherited obligations.
        if remove {
            contributions.effective.clear();
        } else {
            contributions.effective[0].declared_on = subject.clone();
        }
        let diagnoses = fixture.diagnoses();
        let mut products = DescriptorRuleProducts::new(std::sync::Arc::clone(&diagnoses));
        let mut collector = ValidationCollector::default();
        let packages = fixture.constraint_packages(std::sync::Arc::clone(&diagnoses))?;
        let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
        assert!(!assessment.assess_contributions(
            lineage,
            &contributions,
            &mut products,
            &mut collector
        )?);
        let findings = emit_descriptor_product_rule(
            &mut fixture,
            CoreValidationRuleName::InheritedValueConstraintNonRelaxation,
            &products,
            &subject,
        )?;
        assert_eq!(findings.len(), 1);
        assert!(
            matches!(&findings[0].kind, CommitValidationViolationKind::RuleViolation { code } if code == "DS-CONSTRAINT-001")
        );
        assert!(findings[0].message.contains(&fixture.nodes["Inherited"].reference_id_string()));
    }
    Ok(())
}

#[test]
fn declaration_acceptance_does_not_enable_an_unsupported_subject_evaluator(
) -> Result<(), HolonError> {
    use holons_core::descriptors::value_constraints::{
        interpret_constraint, ConstraintConfiguration, ConstraintInterpretation,
        ConstraintParameters,
    };

    let extension = "Extension.PositionalStringTemplateSyntaxConstraint";
    for (concrete_type, parameters) in [
        (UNIQUE, ConstraintParameters::UniqueItems),
        (extension, ConstraintParameters::PositionalStringTemplateSyntax),
    ] {
        let mut fixture = fixture_with_commit_roots()?;
        if concrete_type == extension {
            fixture.node(extension)?;
            fixture.link(extension, CoreRelationshipTypeName::Extends, TEMPLATE_SYNTAX)?;
            fixture.link(
                extension,
                CoreRelationshipTypeName::ApplicableToDescriptorTypes,
                "StringValueType.ValueType",
            )?;
        }
        let constraint = configured(&mut fixture, "Configured", concrete_type)?;
        fixture.link(
            "StringValueType.ValueType",
            CoreRelationshipTypeName::Constraints,
            "Configured",
        )?;

        let diagnosis = ExtendsLineageDiagnosis::assess(&fixture.nodes[concrete_type])?;
        let authored = ConstraintConfiguration::acquire(&constraint)?;
        assert_eq!(
            interpret_constraint(diagnosis.valid_lineage().unwrap(), &authored),
            ConstraintInterpretation::Parameters(parameters)
        );

        let mut collector = ValidationCollector::default();
        assert!(fixture
            .constraint_packages(fixture.diagnoses())?
            .declarations()
            .assess_constraint(&constraint, &mut collector)?);
        assert_eq!(collector.observations().effective_constraint_count, 0);
        assert!(collector.into_report().is_accepted());
        let mut subject = fixture.staged_subject("configured-value")?;
        subject.with_property_value("Title", "value")?;
        subject.remove_property_value("Key")?;
        let assessment =
            assess_commit_candidates(&fixture.context, std::slice::from_ref(&subject))?;
        assert_eq!(assessment.observations.effective_constraint_count, 1);
        assert_eq!(assessment.observations.constraint_declaration_count, 0);
        assert_eq!(
            assessment.observations.evaluated_value_constraint_count,
            usize::from(concrete_type == UNIQUE)
        );
        if concrete_type == UNIQUE {
            assert!(assessment.report.violations.iter().any(|finding| matches!(
                finding.kind,
                CommitValidationViolationKind::UnresolvedLocalDependency
            )));
            continue;
        }
        assert!(assessment.report.violations.iter().any(|finding| matches!(
            &finding.kind,
            CommitValidationViolationKind::UnsupportedConstraintType {
                constraint_identity,
                constraint_type_identity,
            } if constraint_identity == &constraint.reference_id_string()
                && constraint_type_identity == &fixture.nodes[concrete_type].reference_id_string()
        )), "{:?}", assessment.report.violations);
    }
    Ok(())
}

#[test]
fn extension_owned_constraint_and_dependency_owned_reuse_do_not_change_ownership(
) -> Result<(), HolonError> {
    let mut fixture = fixture()?;
    fixture.node("CoreSchema")?;
    fixture.node("ExtensionSchema")?;
    fixture.node("Extension.ConstraintType")?;
    fixture.link(
        "Extension.ConstraintType",
        CoreRelationshipTypeName::Extends,
        "ConstraintType.HolonType",
    )?;
    fixture.link(
        "Extension.ConstraintType",
        CoreRelationshipTypeName::ApplicableToDescriptorTypes,
        "StringValueType.ValueType",
    )?;
    fixture.link(
        "Extension.ConstraintType",
        CoreRelationshipTypeName::ComponentOf,
        "ExtensionSchema",
    )?;
    configured(&mut fixture, "ExtensionRule", "Extension.ConstraintType")?;
    configured(&mut fixture, "ReusableRule", UNIQUE)?;
    fixture.link("ExtensionRule", CoreRelationshipTypeName::RuleOf, "ExtensionSchema")?;
    fixture.link("ReusableRule", CoreRelationshipTypeName::RuleOf, "CoreSchema")?;
    fixture.link(
        "StringValueType.ValueType",
        CoreRelationshipTypeName::Constraints,
        "ReusableRule",
    )?;
    fixture.node("ExtensionDescriptor")?;
    fixture.link(
        "ExtensionDescriptor",
        CoreRelationshipTypeName::Extends,
        "StringValueType.ValueType",
    )?;
    fixture.link("ExtensionDescriptor", CoreRelationshipTypeName::Constraints, "ExtensionRule")?;
    fixture.link(
        "ExtensionDescriptor",
        CoreRelationshipTypeName::ComponentOf,
        "ExtensionSchema",
    )?;

    let diagnosis = ExtendsLineageDiagnosis::assess(&fixture.nodes["ExtensionDescriptor"])?;
    let mut collector = ValidationCollector::default();
    let diagnoses = fixture.diagnoses();
    let mut products = DescriptorRuleProducts::new(std::sync::Arc::clone(&diagnoses));
    let packages = fixture.constraint_packages(std::sync::Arc::clone(&diagnoses))?;
    let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
    assert!(assessment.assess_descriptor(
        diagnosis.valid_lineage().unwrap(),
        &mut products,
        &mut collector
    )?);
    assert_eq!(collector.observations().constraint_declaration_count, 2);
    assert_eq!(collector.observations().effective_constraint_count, 0);
    assert!(collector.into_report().is_accepted());
    let owners = fixture.nodes["ReusableRule"].related_holons(CoreRelationshipTypeName::RuleOf)?;
    let owners = owners.read().unwrap();
    assert_eq!(owners.get_members().len(), 1);
    assert!(same_definition(&owners.get_members()[0], &fixture.nodes["CoreSchema"])?);
    Ok(())
}

#[test]
fn invalid_declarations_accumulate_attachment_findings_and_fresh_assessment_accepts_correction(
) -> Result<(), HolonError> {
    let mut fixture = fixture()?;
    let mut constraint = configured(&mut fixture, "BadConfiguration", BOUNDED[0])?;
    // No bounds; the type is also initially inapplicable to this descriptor.
    fixture.link(
        "IntegerValueType.ValueType",
        CoreRelationshipTypeName::Constraints,
        "BadConfiguration",
    )?;

    let subject = fixture.nodes["IntegerValueType.ValueType"].clone();
    let diagnosis = ExtendsLineageDiagnosis::assess(&subject)?;
    let mut collector = ValidationCollector::default();
    let diagnoses = fixture.diagnoses();
    let packages = fixture.constraint_packages(std::sync::Arc::clone(&diagnoses))?;
    let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
    assert!(!assessment.assess_descriptor(
        diagnosis.valid_lineage().unwrap(),
        &mut DescriptorRuleProducts::new(std::sync::Arc::clone(&diagnoses)),
        &mut collector
    )?);
    assert!(!assessment.assess_constraint(&constraint, &mut collector)?);
    assert_eq!(collector.observations().constraint_declaration_count, 1);
    let report = collector.into_report();
    for code in ["DS-CONSTRAINT-002", "DS-CONSTRAINT-003"] {
        assert!(report.violations.iter().any(|finding|
            matches!(&finding.kind, CommitValidationViolationKind::RuleViolation { code: actual } if actual == code)));
    }
    assert!(report.violations.iter().any(|finding| matches!(
        finding.kind,
        CommitValidationViolationKind::UnresolvedLocalDependency
    )));
    drop(assessment);
    constraint
        .with_property_value("Minimum", 0_i64)?
        .with_property_value("MinimumIsInclusive", true)?;
    fixture.link(
        BOUNDED[0],
        CoreRelationshipTypeName::ApplicableToDescriptorTypes,
        "IntegerValueType.ValueType",
    )?;
    let mut collector = ValidationCollector::default();
    assert!(fixture
        .constraint_packages(std::sync::Arc::clone(&diagnoses))?
        .declarations()
        .assess_descriptor(
            diagnosis.valid_lineage().unwrap(),
            &mut DescriptorRuleProducts::new(std::sync::Arc::clone(&diagnoses)),
            &mut collector
        )?);
    assert!(collector.into_report().is_accepted());
    Ok(())
}

#[test]
fn malformed_describing_selections_are_findings() -> Result<(), HolonError> {
    let mut fixture = fixture()?;
    let missing = fixture.node("Missing")?;
    let mut multiple = fixture.node("Multiple")?;
    // Author intentionally ambiguous input in one ungoverned operation, before
    // any describing contract becomes authoritative for later mutations.
    multiple.add_related_holons(
        CoreRelationshipTypeName::DescribedBy,
        vec![fixture.nodes[UNIQUE].clone(), fixture.nodes[CARDINALITY].clone()],
    )?;
    let wrong = configured(&mut fixture, "Wrong", "StringValueType.ValueType")?;

    for key in ["Missing", "Multiple", "Wrong"] {
        fixture.link("StringValueType.ValueType", CoreRelationshipTypeName::Constraints, key)?;
    }
    let mut collector = ValidationCollector::default();
    let packages = fixture.constraint_packages(fixture.diagnoses())?;
    let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
    for constraint in [&missing, &multiple, &wrong] {
        assert!(!assessment.assess_constraint(constraint, &mut collector)?);
    }
    let report = collector.into_report();
    assert_eq!(
        report
            .violations
            .iter()
            .filter(|finding| matches!(finding.kind, CommitValidationViolationKind::NoDescriptor))
            .count(),
        2
    );
    assert!(report.violations.iter().any(|finding| finding.message.contains("MissingDescribedBy")));
    assert!(report
        .violations
        .iter()
        .any(|finding| finding.message.contains("MultipleDescribedBy")));

    Ok(())
}

#[test]
fn declaration_reads_exact_configuration_and_deduplicates_each_definition() -> Result<(), HolonError>
{
    let mut fixture = fixture()?;
    let mut constraint = configured(&mut fixture, "Configured", CARDINALITY)?;
    constraint.with_property_value("Minimum", 0_i64)?;
    let mut fixture = fixture.saved_snapshot()?;
    let mut replacement = fixture.stage_update_of("Configured")?;
    replacement.with_property_value("Minimum", -1_i64)?;
    fixture.nodes.insert("Replacement".into(), replacement.clone().into());

    let mut collector = ValidationCollector::default();
    let packages = fixture.constraint_packages(fixture.diagnoses())?;
    let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
    assert!(assessment.assess_constraint(&fixture.nodes["Configured"], &mut collector).unwrap());
    assert!(!assessment.assess_constraint(&replacement.into(), &mut collector).unwrap());
    assert_eq!(collector.observations().constraint_declaration_count, 2);
    assert_eq!(collector.into_report().violation_count(), 1);
    Ok(())
}

#[test]
fn parameter_membership_uses_explicit_staged_constraint_type() -> Result<(), HolonError> {
    let mut fixture = fixture()?;
    fixture.node("Extension.ConstraintType")?;
    fixture.link(
        "Extension.ConstraintType",
        CoreRelationshipTypeName::Extends,
        "ConstraintType.HolonType",
    )?;
    fixture.node("Limit.ConfigurationProperty")?;
    fixture
        .nodes
        .get_mut("Limit.ConfigurationProperty")
        .unwrap()
        .with_property_value("TypeName", "Limit")?;
    let mut constraint = configured(&mut fixture, "Configured", "Extension.ConstraintType")?;
    constraint.with_property_value("Limit", 4_i64)?;
    for (child, parent) in [
        ("MetaTypeDescriptor.HolonType", "HolonType.TypeDescriptor"),
        ("MetaHolonType.MetaTypeDescriptor", "MetaTypeDescriptor.HolonType"),
        ("MetaConstraintType.MetaHolonType", "MetaHolonType.MetaTypeDescriptor"),
    ] {
        fixture.node(child)?;
        fixture.link(child, CoreRelationshipTypeName::Extends, parent)?;
    }
    declare_relationship(
        &mut fixture,
        "MetaConstraintType.MetaHolonType",
        "InstanceProperties",
        "PropertyType.TypeDescriptor",
    )?;
    fixture.link(
        "Extension.ConstraintType",
        CoreRelationshipTypeName::DescribedBy,
        "MetaConstraintType.MetaHolonType",
    )?;
    fixture.complete_versioning(&[
        "MetaHolonType.MetaTypeDescriptor",
        "MetaConstraintType.MetaHolonType",
    ])?;
    fixture
        .node("DeclaredRelationshipType.RelationshipType")?
        .with_property_value("MembershipFixedAtFirstCommit", false)?;
    fixture.link(
        "DeclaredRelationshipType",
        CoreRelationshipTypeName::Extends,
        "DeclaredRelationshipType.RelationshipType",
    )?;
    let mut fixture = fixture.saved_snapshot()?;

    let mut collector = ValidationCollector::default();
    let diagnoses = fixture.diagnoses();
    assert!(!fixture
        .constraint_packages(std::sync::Arc::clone(&diagnoses))?
        .declarations()
        .assess_constraint(&fixture.nodes["Configured"], &mut collector)?);

    let mut replacement = fixture.stage_update_of("Extension.ConstraintType")?;
    replacement.add_related_holons(
        CoreRelationshipTypeName::InstanceProperties,
        vec![fixture.nodes["Limit.ConfigurationProperty"].clone()],
    )?;
    let configured = fixture.stage_update_of_with("Configured", |model| {
        let mut members = holons_core::HolonCollection::new_transient();
        members.add_references(vec![replacement.into()])?;
        super::support::replace_relationship(
            model.relationships.as_mut().unwrap(),
            CoreRelationshipTypeName::DescribedBy.as_relationship_name(),
            members,
        )?;
        Ok(())
    })?;
    fixture.nodes.insert("Replacement".into(), configured.clone().into());
    let mut collector = ValidationCollector::default();
    assert!(fixture
        .constraint_packages(fixture.diagnoses())?
        .declarations()
        .assess_constraint(&configured.into(), &mut collector)?);
    assert!(collector.into_report().is_accepted());
    Ok(())
}

#[test]
fn bound_diagnostics_distinguish_negative_integers_from_wrong_value_kinds() -> Result<(), HolonError>
{
    for (value, detail) in [
        (BaseValue::IntegerValue(MapInteger(-1)), "found integer -1"),
        (BaseValue::StringValue(MapString("abc".into())), "found value kind String"),
    ] {
        let mut fixture = fixture()?;
        let mut constraint = configured(&mut fixture, "Configured", BOUNDED[0])?;
        constraint
            .with_property_value("Minimum", value)?
            .with_property_value("MinimumIsInclusive", true)?;

        let mut collector = ValidationCollector::default();
        assert!(!fixture
            .constraint_packages(fixture.diagnoses())?
            .declarations()
            .assess_constraint(&constraint, &mut collector)?);
        let report = collector.into_report();
        assert_eq!(report.violation_count(), 1);
        assert!(report.violations[0].message.contains("Minimum must"));
        assert!(report.violations[0].message.contains(detail));
    }
    Ok(())
}

#[test]
fn malformed_inclusivity_does_not_invent_an_equal_endpoint_interval_failure(
) -> Result<(), HolonError> {
    let mut fixture = fixture()?;
    let mut constraint = configured(&mut fixture, "Configured", BOUNDED[0])?;
    constraint
        .with_property_value("Minimum", 2_i64)?
        .with_property_value("Maximum", 2_i64)?
        .with_property_value("MinimumIsInclusive", "invalid")?
        .with_property_value("MaximumIsInclusive", true)?;

    let mut collector = ValidationCollector::default();
    assert!(!fixture
        .constraint_packages(fixture.diagnoses())?
        .declarations()
        .assess_constraint(&constraint, &mut collector)?);
    let report = collector.into_report();
    assert_eq!(report.violation_count(), 1);
    assert!(report.violations[0].message.contains("MinimumIsInclusive must be Boolean"));
    Ok(())
}

#[test]
fn shared_invalid_constraint_findings_keep_their_subject_in_either_candidate_order(
) -> Result<(), HolonError> {
    for order in [["First", "Second"], ["Second", "First"]] {
        let mut fixture = fixture()?;
        let constraint = configured(&mut fixture, "SharedInvalid", BOUNDED[0])?;
        for key in order {
            fixture.node(key)?;
            fixture.link(key, CoreRelationshipTypeName::Extends, "StringValueType.ValueType")?;
            fixture.link(key, CoreRelationshipTypeName::Constraints, "SharedInvalid")?;
        }

        let diagnoses = fixture.diagnoses();
        let packages = fixture.constraint_packages(std::sync::Arc::clone(&diagnoses))?;
        let mut assessment = crate::ConstraintDeclarationAssessment::new(&packages);
        let mut collector = ValidationCollector::default();
        for key in order {
            let diagnosis = ExtendsLineageDiagnosis::assess(&fixture.nodes[key])?;
            assert!(!assessment.assess_descriptor(
                diagnosis.valid_lineage().unwrap(),
                &mut DescriptorRuleProducts::new(std::sync::Arc::clone(&diagnoses)),
                &mut collector
            )?);
        }
        let report = collector.into_report();
        let configuration_findings: Vec<_> = report.violations.iter().filter(|finding|
            matches!(&finding.kind, CommitValidationViolationKind::RuleViolation { code } if code == "DS-CONSTRAINT-003")).collect();
        assert_eq!(configuration_findings.len(), 1);
        assert_eq!(
            configuration_findings[0].subject,
            ValidationSubjectPath::Holon { holon_identity: constraint.full_reference_id_string() }
        );
    }
    Ok(())
}

#[test]
fn declaration_backend_errors_remain_operational_through_plain_references() -> Result<(), HolonError>
{
    let mut fixture = fixture()?;
    let mut constraint = configured(&mut fixture, "Unreadable", CARDINALITY)?;
    constraint.with_property_value("Minimum", 0_i64)?;
    let fixture = fixture.saved_snapshot_with_read_errors(&[(
        "Unreadable",
        HolonError::EmptyField("injected backend failure".into()),
    )])?;
    assert!(
        matches!(fixture.constraint_packages(fixture.diagnoses()), Err(HolonError::EmptyField(message)) if message == "injected backend failure")
    );
    Ok(())
}

#[test]
fn saved_constraint_declaration_findings_reach_the_update_candidate() -> Result<(), HolonError> {
    let mut fixture = fixture_with_commit_roots()?;
    let mut constraint = configured(&mut fixture, "SharedInvalid", CARDINALITY)?;
    constraint.with_property_value("Minimum", -1_i64)?;
    let fixture = fixture.saved_snapshot()?;
    let candidate = fixture.stage_update_of("SharedInvalid")?;
    assert!(!validate_commit_candidates(&fixture.context, std::slice::from_ref(&candidate))?
        .is_accepted());
    assert!(candidate.validation_findings()?.iter().any(|finding| matches!(&finding.kind, CommitValidationViolationKind::RuleViolation { code } if code == "DS-CONSTRAINT-003")));
    Ok(())
}

#[test]
fn staged_schema_member_keeps_declaration_checks_without_scanning_saved_members(
) -> Result<(), HolonError> {
    let mut fixture = fixture_with_commit_roots()?;
    for key in ["SavedOwner", "SavedMemberV1", "SavedMemberV3", "SavedRule"] {
        fixture.node(key)?;
    }
    fixture.link("SavedOwner", CoreRelationshipTypeName::Components, "SavedMemberV1")?;
    fixture.link("SavedOwner", CoreRelationshipTypeName::Rules, "SavedRule")?;
    fixture.link("SavedMemberV3", CoreRelationshipTypeName::Predecessor, "SavedMemberV1")?;
    fixture.link("SavedOwner", CoreRelationshipTypeName::DescribedBy, "Schema.HolonType")?;
    let fixture = fixture.saved_snapshot_with_read_errors(&[
        ("SavedMemberV1", HolonError::InvalidState("unstaged membership is not a subject".into())),
        ("SavedMemberV3", HolonError::InvalidState("membership does not select a head".into())),
        ("SavedRule", HolonError::InvalidState("unstaged rule is not a subject".into())),
    ])?;
    // A staged component schedules its exact saved owner. That must not expand
    // declaration assessment to the owner's saved Components or Rules.
    let mut descriptor = fixture.context.mutation().stage_new_holon(
        fixture.context.mutation().new_holon(Some(MapString("NewDescriptor".into())))?,
    )?;
    descriptor.with_property_value("DefinesInstanceTypeKind", false)?;
    descriptor.add_related_holons(
        CoreRelationshipTypeName::Extends,
        vec![fixture.nodes["StringValueType.ValueType"].clone()],
    )?;
    descriptor.add_related_holons(
        CoreRelationshipTypeName::ComponentOf,
        vec![fixture.nodes["SavedOwner"].clone()],
    )?;
    let mut invalid = fixture.context.mutation().stage_new_holon(
        fixture.context.mutation().new_holon(Some(MapString("InvalidConstraint".into())))?,
    )?;
    invalid.with_property_value("Minimum", -1_i64)?;
    invalid.with_descriptor(fixture.nodes[CARDINALITY].clone())?;
    descriptor
        .add_related_holons(CoreRelationshipTypeName::Constraints, vec![invalid.clone().into()])?;
    descriptor.with_descriptor(fixture.nodes["MetaHolonType.MetaTypeDescriptor"].clone())?;
    let assessment = assess_commit_candidates(&fixture.context, &[descriptor])?;
    assert!(assessment.report.violations.iter().any(
        |finding| matches!(&finding.kind, CommitValidationViolationKind::RuleViolation { code }
            if code == "DS-CONSTRAINT-003")
            && finding.subject == crate::assessment::support::path(&invalid.clone().into())
    ));
    for edge in [CoreRelationshipTypeName::Components, CoreRelationshipTypeName::Rules] {
        assert_eq!(fixture.backend_reads_for(&edge), 0, "unexpected {edge:?} scan");
    }
    Ok(())
}

#[test]
fn unused_staged_constraint_and_rule_keep_independent_declaration_coverage(
) -> Result<(), HolonError> {
    let mut fixture = fixture_with_commit_roots()?;
    let mut constraint = configured(&mut fixture, "UnusedInvalidConstraint", CARDINALITY)?;
    constraint.with_property_value("Minimum", -1_i64)?;
    let rule_type = type_names::CoreDefinitionRole::Rule.key();
    fixture.node(rule_type)?;
    fixture.link(rule_type, CoreRelationshipTypeName::Extends, "HolonType.TypeDescriptor")?;
    fixture.node("UnusedRule")?;
    fixture.link("UnusedRule", CoreRelationshipTypeName::DescribedBy, rule_type)?;
    let HolonReference::Staged(constraint) = constraint else { unreachable!() };
    let HolonReference::Staged(rule) = fixture.nodes["UnusedRule"].clone() else { unreachable!() };
    for candidates in [[constraint.clone(), rule.clone()], [rule.clone(), constraint.clone()]] {
        let report = validate_commit_candidates(&fixture.context, &candidates)?;
        assert!(!report.is_accepted());
        assert!(constraint.validation_findings()?.iter().any(|finding| matches!(
            &finding.kind, CommitValidationViolationKind::RuleViolation { code } if code == "DS-CONSTRAINT-003"
        )));
        assert!(rule.validation_findings()?.iter().any(|finding| matches!(
            &finding.kind, CommitValidationViolationKind::RuleViolation { code } if code == "SchemaOwnership"
        )));
    }
    Ok(())
}

#[test]
fn shared_interpretation_recognizes_extension_families_without_granting_execution(
) -> Result<(), HolonError> {
    use holons_core::descriptors::value_constraints::{
        interpret_constraint, Bound, ConstraintConfiguration, ConstraintInterpretation,
        ConstraintParameters, IntegerInterval, ValueConstraintFamily,
    };

    let mut fixture = fixture()?;
    for (parent, expected) in [
        (
            NUMERIC_RANGE,
            Some(ConstraintParameters::NumericRange(IntegerInterval {
                minimum: Some(Bound { value: i64::MIN, inclusive: true }),
                maximum: Some(Bound { value: -1, inclusive: false }),
            })),
        ),
        ("ConstraintType.HolonType", None),
    ] {
        let key = format!("Extension.{parent}");
        fixture.node(&key)?;
        fixture.link(&key, CoreRelationshipTypeName::Extends, parent)?;
        let mut constraint = configured(&mut fixture, &format!("Configured.{parent}"), &key)?;
        constraint
            .with_property_value("Minimum", i64::MIN)?
            .with_property_value("Maximum", -1_i64)?
            .with_property_value("MinimumIsInclusive", true)?
            .with_property_value("MaximumIsInclusive", false)?;
        let diagnosis = ExtendsLineageDiagnosis::assess(&fixture.nodes[&key])?;
        let authored = ConstraintConfiguration::acquire(&constraint)?;
        let interpretation = interpret_constraint(diagnosis.valid_lineage().unwrap(), &authored);
        assert_eq!(
            interpretation,
            expected
                .map(ConstraintInterpretation::Parameters)
                .unwrap_or(ConstraintInterpretation::UnrecognizedFamily)
        );
        assert_eq!(ValueConstraintFamily::for_concrete_type(&key), None);
        if parent == NUMERIC_RANGE {
            let mut collector = ValidationCollector::default();
            assert!(fixture
                .constraint_packages(fixture.diagnoses())?
                .declarations()
                .assess_constraint(&constraint, &mut collector)?);
            assert!(collector.into_report().is_accepted());
        }
    }
    Ok(())
}

#[test]
fn declaration_accepts_signed_extrema_and_negative_equal_endpoints() -> Result<(), HolonError> {
    for (minimum, maximum, inclusive, accepted) in [
        (i64::MIN, i64::MAX, true, true),
        (i64::MIN, i64::MIN, true, true),
        (-2, -2, true, true),
        (-2, -2, false, false),
        (-2, -1, false, true),
    ] {
        let mut fixture = fixture()?;
        let mut constraint = configured(&mut fixture, "Signed", NUMERIC_RANGE)?;
        constraint
            .with_property_value("Minimum", minimum)?
            .with_property_value("Maximum", maximum)?
            .with_property_value("MinimumIsInclusive", inclusive)?
            .with_property_value("MaximumIsInclusive", inclusive)?;
        let mut collector = ValidationCollector::default();
        assert_eq!(
            fixture
                .constraint_packages(fixture.diagnoses())?
                .declarations()
                .assess_constraint(&constraint, &mut collector)?,
            accepted
        );
        assert_eq!(collector.into_report().is_accepted(), accepted);
    }
    Ok(())
}

/// Prepared parameters are shared across attachments, refreshed for each assessment, and consumed
/// without schema navigation even when saved content is retained in a small cache.
#[test]
fn prepared_constraint_parameters_are_shared_and_refreshed() -> Result<(), HolonError> {
    use crate::assessment::descriptor_package::{
        AttachmentApplicability, DescriptorPackages, PreparedConstraint,
        PreparedConstraintParameters,
    };
    use crate::assessment::schema_view::SchemaWorkset;
    use holons_core::descriptors::value_constraints::ConstraintParameters;
    for saved in [false, true] {
        let mut fixture = fixture_with_commit_roots()?;
        let mut constraint = configured(&mut fixture, "SharedBound", BOUNDED[0])?;
        constraint
            .with_property_value("Maximum", 5_i64)?
            .with_property_value("MaximumIsInclusive", true)?;
        fixture.link(
            "StringValueType.ValueType",
            CoreRelationshipTypeName::Constraints,
            "SharedBound",
        )?;
        fixture.node("ConstrainedChild")?;
        fixture.link(
            "ConstrainedChild",
            CoreRelationshipTypeName::Extends,
            "StringValueType.ValueType",
        )?;
        fixture
            .node("Second.PropertyType")?
            .with_property_value("TypeName", "Second")?
            .with_property_value("IsValueRequired", false)?;
        fixture.link(
            "Second.PropertyType",
            CoreRelationshipTypeName::Extends,
            "PropertyType.TypeDescriptor",
        )?;
        fixture.link(
            "Second.PropertyType",
            CoreRelationshipTypeName::ValueType,
            "ConstrainedChild",
        )?;
        fixture.link(
            "Contract",
            CoreRelationshipTypeName::InstanceProperties,
            "Second.PropertyType",
        )?;
        let fixture = if saved { fixture.saved_snapshot()? } else { fixture };
        let roots = [
            fixture.nodes["StringValueType.ValueType"].clone(),
            fixture.nodes["ConstrainedChild"].clone(),
        ];
        let construct = || {
            DescriptorPackages::construct(
                &fixture.context,
                &[roots[0].clone(), roots[1].clone(), fixture.nodes["Contract"].clone()],
                &[],
                &SchemaWorkset { schemas: Vec::new() },
            )
        };
        let packages = construct()?;
        packages.diagnoses.seal();
        assert_eq!(packages.preparation_metrics().prepared_constraint_parameters, 1);
        let reads = fixture.backend_relationship_reads();
        let probe =
            holons_core::core_shared_objects::read_observations::DerivationProbe::start(true);
        for root in &roots {
            let contributions = packages.effective_constraints(root)?;
            assert_eq!(contributions.len(), 1);
            assert!(same_definition(&contributions[0].declared_on, &roots[0])?);
            assert_eq!(
                packages.attachment_applicability(root, &fixture.nodes["SharedBound"])?,
                &AttachmentApplicability::Applies
            );
            assert!(
                matches!(&packages.prepared_constraint(&contributions[0].member)?.parameters().unwrap(),
                PreparedConstraintParameters::Valid(ConstraintParameters::StringLength(bounds)) if bounds.maximum.as_ref().unwrap().value == 5)
            );
        }
        let mut declaration = crate::ConstraintDeclarationAssessment::new(&packages);
        assert!(declaration.assess_constraint(
            &fixture.nodes["SharedBound"],
            &mut ValidationCollector::default()
        )?);
        let observations = probe.finish().0;
        assert_eq!(fixture.backend_relationship_reads(), reads);
        for metric in
            ["structural_diagnoses", "derived_projection_attempts", "schema_builder_attempts"]
        {
            assert_eq!(observations.get(metric).copied().unwrap_or(0), 0, "{metric}");
        }
        if !saved {
            let mut constraint = fixture.nodes["SharedBound"].clone();
            constraint.with_property_value("Maximum", 2_i64)?;
            let next = construct()?;
            assert!(matches!(&next.prepared_constraint(&constraint)?.parameters().unwrap(),
                PreparedConstraintParameters::Valid(ConstraintParameters::StringLength(bounds)) if bounds.maximum.as_ref().unwrap().value == 2));
            let mut governor = fixture.nodes[BOUNDED[0]].clone();
            governor.with_property_value("IsAbstractType", true)?;
            let next = construct()?;
            assert!(matches!(
                next.prepared_constraint(&constraint)?,
                PreparedConstraint::Defective { defect: holons_core::descriptors::value_constraints::ConstraintTypeDefect::NotConcreteConstraintType, .. }
            ));
        }
    }
    Ok(())
}

#[test]
fn unusable_attachments_block_subjects_before_support_lookup() -> Result<(), HolonError> {
    for defect in ["configuration", "applicability", "abstract", "multiple"] {
        let mut fixture = fixture_with_commit_roots()?;
        let mut constraint = if defect == "multiple" {
            let mut constraint = fixture.node("Unusable")?;
            constraint.add_related_holons(
                CoreRelationshipTypeName::DescribedBy,
                vec![fixture.nodes[BOUNDED[0]].clone(), fixture.nodes[CARDINALITY].clone()],
            )?;
            constraint
        } else {
            configured(&mut fixture, "Unusable", BOUNDED[0])?
        };
        if defect != "configuration" {
            constraint
                .with_property_value("Maximum", 5_i64)?
                .with_property_value("MaximumIsInclusive", true)?;
        }
        match defect {
            "applicability" => {
                let target = fixture.nodes["StringValueType.ValueType"].clone();
                fixture.nodes.get_mut(BOUNDED[0]).unwrap().remove_related_holons(
                    CoreRelationshipTypeName::ApplicableToDescriptorTypes,
                    vec![target],
                )?;
            }
            "abstract" => {
                fixture
                    .nodes
                    .get_mut(BOUNDED[0])
                    .unwrap()
                    .with_property_value("IsAbstractType", true)?;
            }
            _ => {}
        }
        fixture.link(
            "StringValueType.ValueType",
            CoreRelationshipTypeName::Constraints,
            "Unusable",
        )?;
        let mut subject = fixture.staged_subject("blocked-attachment")?;
        subject.with_property_value("Title", "value")?.remove_property_value("Key")?;
        let assessment = assess_commit_candidates(&fixture.context, &[subject.clone()])?;
        assert!(!assessment.report.is_accepted(), "{defect}");
        let blockers: Vec<_> = assessment
            .report
            .violations
            .iter()
            .filter(|finding| {
                finding.kind == CommitValidationViolationKind::UnresolvedLocalDependency
            })
            .collect();
        assert_eq!(blockers.len(), 1, "{defect}: {:?}", assessment.report);
        assert_eq!(
            blockers[0].subject,
            ValidationSubjectPath::Value {
                holon_identity: subject.full_reference_id_string(),
                property: "Title".into()
            }
        );
        assert_eq!(
            blockers[0].descriptor_identity,
            Some(fixture.nodes["StringValueType.ValueType"].reference_id_string())
        );
        assert!(
            !assessment.report.violations.iter().any(|finding| matches!(
                finding.kind,
                CommitValidationViolationKind::UnsupportedConstraintType { .. }
            )),
            "{defect}"
        );
    }
    Ok(())
}
