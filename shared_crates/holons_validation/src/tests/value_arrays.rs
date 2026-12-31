use super::support::*;
use base_types::{BaseValue, MapEnumValue, ValueArray};
use core_types::{CommitValidationViolationKind as Kind, HolonError, ValidationSubjectPath};
use holons_core::{Descriptor, ReadableHolon, ValueDescriptor, WritableHolon};
use type_names::CoreRelationshipTypeName as R;

pub(super) fn array_fixture(enumerated: bool) -> Result<Fixture, HolonError> {
    let mut fixture = if enumerated {
        super::enum_default_conformance::enum_fixture()?
    } else {
        readiness_fixture()?
    };
    fixture
        .node("DeclaredRelationshipType.RelationshipType")?
        .with_property_value("TypeName", "DeclaredRelationshipType")?;
    fixture.link("ValueArrayValueType.ValueType", R::Extends, "ValueType.TypeDescriptor")?;
    fixture.node("ArrayContract")?.with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link("ArrayContract", R::Extends, "ValueArrayValueType.ValueType")?;
    if !enumerated {
        fixture.node("StringParent")?.with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.link("StringParent", R::Extends, "StringValueType.ValueType")?;
        fixture.node("StringElement")?.with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.link("StringElement", R::Extends, "StringParent")?;
    }
    fixture.link(
        "ArrayContract",
        R::ElementValueType,
        if enumerated { "Color" } else { "StringElement" },
    )?;
    let previous =
        fixture.nodes[if enumerated { "Color" } else { "StringValueType.ValueType" }].clone();
    fixture.node("Title.PropertyType")?.remove_related_holons(R::ValueType, vec![previous])?;
    fixture.link("Title.PropertyType", R::ValueType, "ArrayContract")?;
    Ok(fixture)
}

#[test]
fn enum_array_findings_keep_element_indexes_and_exact_descriptor_provenance(
) -> Result<(), HolonError> {
    let fixture = array_fixture(true)?;
    let mut subject = fixture.staged_subject("array-consumer")?;
    subject.with_property_value(
        "Title",
        ValueArray::Enum(vec![MapEnumValue("Red".into()), MapEnumValue("red".into())]),
    )?;
    let assessment = crate::assess_commit_candidates(&fixture.context, &[subject.clone()])?;
    assert!(!assessment.report.is_accepted(), "{:?}", assessment.report);
    let finding = assessment
        .report
        .violations
        .iter()
        .find(|f| matches!(&f.kind, Kind::RuleViolation { code } if code == "DS-ENUM-002"))
        .expect("invalid token finding");
    assert_eq!(
        finding.subject,
        ValidationSubjectPath::ArrayElement {
            holon_identity: subject.full_reference_id_string(),
            property: "Title".into(),
            index: 1
        }
    );
    assert_eq!(
        finding.descriptor_identity,
        Some(fixture.nodes["EnumValueType.ValueType"].reference_id_string())
    );
    assert!(finding.message.contains(&fixture.nodes["Color"].reference_id_string()));
    subject.with_property_value(
        "Title",
        ValueArray::Enum(vec![MapEnumValue("Red".into()), MapEnumValue("Red".into())]),
    )?;
    assert!(crate::assess_commit_candidates(&fixture.context, &[subject.clone()])?
        .report
        .is_accepted());
    subject.with_property_value("Title", ValueArray::String(vec!["Red".into()]))?;
    assert!(!crate::assess_commit_candidates(&fixture.context, &[subject])?.report.is_accepted());
    Ok(())
}

#[test]
fn inherited_array_and_element_constraints_are_mandatory() -> Result<(), HolonError> {
    let mut fixture = array_fixture(false)?;
    bounded_constraint(
        &mut fixture,
        "ItemBounds",
        "ItemCountConstraint.ConstraintType",
        "ValueArrayValueType.ValueType",
        Some(1),
        Some(3),
    )?;
    bounded_constraint(
        &mut fixture,
        "ElementBounds",
        "StringLengthConstraint.ConstraintType",
        "StringParent",
        None,
        Some(2),
    )?;
    bounded_constraint(
        &mut fixture,
        "Distinct",
        "UniqueItemsConstraint.ConstraintType",
        "ArrayContract",
        None,
        None,
    )?;
    let descriptor = ValueDescriptor::from_holon(fixture.nodes["ArrayContract"].clone());
    let mut subject = fixture.staged_subject("array-consumer")?;
    for (items, expected) in [
        (vec!["a", "b"], None),
        (vec!["a", "a"], Some("DuplicateArrayItems")),
        (vec!["a", "bbb"], Some("StringLengthOutOfRange")),
        (vec!["a", "b", "c", "d"], Some("ItemCountOutOfRange")),
    ] {
        let value =
            BaseValue::ArrayValue(ValueArray::String(items.into_iter().map(Into::into).collect()));
        subject.with_property_value("Title", value.clone())?;
        let assessment = crate::assess_commit_candidates(&fixture.context, &[subject.clone()])?;
        if let Some(code) = expected {
            let finding = assessment.report.violations.iter().find(|f| matches!(&f.kind, Kind::ConstraintViolation { code: actual, .. } if actual == code)).expect("mandatory constraint finding");
            if code == "StringLengthOutOfRange" {
                assert_eq!(
                    finding.subject,
                    ValidationSubjectPath::ArrayElement {
                        holon_identity: subject.full_reference_id_string(),
                        property: "Title".into(),
                        index: 1
                    }
                );
                assert_eq!(
                    finding.descriptor_identity,
                    Some(fixture.nodes["StringParent"].reference_id_string())
                );
                assert!(finding
                    .message
                    .contains(&fixture.nodes["StringElement"].reference_id_string()));
            } else {
                assert!(
                    matches!(&finding.subject, ValidationSubjectPath::Value { property, .. } if property == "Title")
                );
            }
        } else {
            assert!(assessment.report.is_accepted(), "{:?}", assessment.report);
        }
    }
    assert_eq!(descriptor.holon(), &fixture.nodes["ArrayContract"]);
    Ok(())
}

#[test]
fn array_assessment_uses_prepared_element_facts_without_reads_or_derivation(
) -> Result<(), HolonError> {
    for (saved, enumerated) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut fixture = array_fixture(enumerated)?;
        if !enumerated {
            bounded_constraint(
                &mut fixture,
                "Elements",
                "StringLengthConstraint.ConstraintType",
                "StringParent",
                None,
                Some(2),
            )?;
        }
        bounded_constraint(
            &mut fixture,
            "Items",
            "ItemCountConstraint.ConstraintType",
            "ArrayContract",
            None,
            Some(4),
        )?;
        let fixture = if saved { fixture.saved_snapshot()? } else { fixture };
        let mut subject = fixture.staged_subject("prepared-array")?;
        subject.with_property_value(
            "Title",
            if enumerated {
                ValueArray::Enum(vec![MapEnumValue("Red".into()); 3])
            } else {
                ValueArray::String(vec!["a".into(), "b".into(), "c".into()])
            },
        )?;
        let candidates = [subject];
        let constructed = crate::assessment::commit::construct_assessment(
            &fixture.context,
            &candidates,
            crate::ValidationCollector::default(),
        )?;
        let reads = (fixture.backend_node_reads(), fixture.backend_relationship_reads());
        let probe =
            holons_core::core_shared_objects::read_observations::DerivationProbe::start(true);
        let (assessment, _) = constructed.assess(|_| {})?;
        let report = assessment.into_report();
        assert!(report.is_accepted(), "{report:?}");
        assert_eq!(reads, (fixture.backend_node_reads(), fixture.backend_relationship_reads()));
        assert!(probe.finish().0.values().all(|count| *count == 0));
    }
    Ok(())
}

#[test]
fn programmatic_empty_arrays_remain_present_but_cannot_pass_commit_assessment(
) -> Result<(), HolonError> {
    for (required, token) in [(false, "Enabled"), (true, "Enabled"), (false, "Disabled")] {
        let mut fixture = array_fixture(false)?;
        fixture
            .node(type_names::CoreValidationRuleName::PropertyValueConformance.as_str())?
            .with_property_value("ValidationActivation", activation(token))?;
        fixture.node("Title.PropertyType")?.with_property_value("IsValueRequired", required)?;
        let mut subject = fixture.staged_subject("empty-array")?;
        subject.with_property_value("Title", ValueArray::String(vec!["kept".into()]))?;
        subject.with_property_value("Title", ValueArray::String(vec![]))?;
        assert_eq!(
            subject.property_value("Title")?,
            Some(BaseValue::ArrayValue(ValueArray::String(vec![])))
        );
        let report = crate::assess_commit_candidates(&fixture.context, &[subject.clone()])?.report;
        assert!(!report.is_accepted());
        assert!(report.violations.iter().any(|f| matches!(&f.kind,Kind::RuleViolation { code } if code == "EmptyArrayValue") && matches!(&f.subject,ValidationSubjectPath::Value { property, .. } if property == "Title")));
        subject.remove_property_value("Title")?;
        assert_eq!(
            crate::assess_commit_candidates(&fixture.context, &[subject])?.report.is_accepted(),
            !required
        );
    }
    Ok(())
}
