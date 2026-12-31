//! Which absent members a descriptor or ordinary holon must supply, through Commit assessment.
use core_types::{
    CommitValidationViolation, CommitValidationViolationKind, HolonError, ValidationSubjectPath,
};
use holons_core::{StagedReference, WritableHolon};
use type_names::{CoreRelationshipTypeName as R, CoreValidationRuleName};

use super::{
    subjects::{abstract_subject, declare_abstract_property},
    support::{bounded_constraint, readiness_fixture, Fixture},
};
use crate::{assess_commit_candidates, CommitAssessment};

const META_TYPE: &str = "MetaTypeDescriptor.HolonType";

/// Declares an additional property on a meta-type.
fn declare_property(
    fixture: &mut Fixture,
    name: &str,
    declared_on: &str,
    required: bool,
) -> Result<(), HolonError> {
    let key = format!("{name}.PropertyType");
    fixture
        .node(&key)?
        .with_property_value("TypeName", name)?
        .with_property_value("DefinesInstanceTypeKind", false)?
        .with_property_value("IsValueRequired", required)?;
    fixture.link(&key, R::Extends, "PropertyType.TypeDescriptor")?;
    fixture.link(&key, R::ValueType, "StringValueType.ValueType")?;
    fixture.link(declared_on, R::InstanceProperties, &key)
}

pub(super) fn abstract_meta_type() -> Result<Fixture, HolonError> {
    let mut fixture = readiness_fixture()?;
    declare_abstract_property(&mut fixture)?;
    Ok(fixture)
}

/// An ordinary holon governed by the same meta-type, with a misleading Boolean.
fn ordinary_subject(fixture: &Fixture) -> Result<StagedReference, HolonError> {
    let input = fixture.context.mutation().new_holon(Some("ordinary-subject".into()))?;
    let mut subject = fixture.context.mutation().stage_new_holon(input)?;
    subject.with_descriptor(fixture.nodes["AbstractMetaType"].clone())?;
    subject
        .with_property_value("IsAbstractType", true)?
        .with_property_value("DefinesInstanceTypeKind", false)?;
    Ok(subject)
}

fn assess(fixture: &Fixture, subject: &StagedReference) -> Result<CommitAssessment, HolonError> {
    assess_commit_candidates(&fixture.context, std::slice::from_ref(subject))
}

/// Property names reported as missing required values.
fn missing(assessment: &CommitAssessment) -> Vec<&str> {
    let mut names: Vec<_> = assessment
        .report
        .violations
        .iter()
        .filter(|finding| {
            matches!(&finding.kind, CommitValidationViolationKind::RuleViolation { code } if code == "DS-PROP-001")
        })
        .map(|finding| match &finding.subject {
            ValidationSubjectPath::Property { name, .. } => name.as_str(),
            other => panic!("presence belongs to a property: {other:?}"),
        })
        .collect();
    names.sort();
    names
}

fn has_rule(assessment: &CommitAssessment, rule: CoreValidationRuleName) -> bool {
    assessment
        .report
        .violations
        .iter()
        .any(|finding| finding.rule_key.as_deref() == Some(rule.as_str()))
}

pub(super) fn unestablished(assessment: &CommitAssessment) -> Vec<&CommitValidationViolation> {
    let rule = CoreValidationRuleName::AbstractMemberMinimumEnforcement;
    assessment
        .report
        .violations
        .iter()
        .filter(|finding| finding.rule_key.as_deref() == Some(rule.as_str()))
        .collect()
}

#[test]
fn minimums_apply_by_subject_and_exact_membership() -> Result<(), HolonError> {
    let mut fixture = abstract_meta_type()?;
    // Title is a required category member of the fixture's own meta-type.
    declare_property(&mut fixture, "CategoryOptional", "AbstractMetaType", false)?;
    declare_property(&mut fixture, "UniversalRequired", META_TYPE, true)?;
    declare_property(&mut fixture, "UniversalOptional", META_TYPE, false)?;

    let abstract_descriptor = abstract_subject(&fixture)?;
    assert_eq!(missing(&assess(&fixture, &abstract_descriptor)?), ["UniversalRequired"]);

    let mut concrete_descriptor = abstract_subject(&fixture)?;
    concrete_descriptor.with_property_value("IsAbstractType", false)?;
    assert_eq!(missing(&assess(&fixture, &concrete_descriptor)?), ["Title", "UniversalRequired"]);

    let ordinary = assess(&fixture, &ordinary_subject(&fixture)?)?;
    assert_eq!(missing(&ordinary), ["Title", "UniversalRequired"]);
    Ok(())
}

#[test]
fn abstractness_is_evaluated_once_and_only_when_it_decides_a_minimum() -> Result<(), HolonError> {
    let mut fixture = abstract_meta_type()?;
    let evaluations = |fixture: &Fixture, subject: &StagedReference| {
        Ok::<_, HolonError>(assess(fixture, subject)?.observations.abstractness_evaluations)
    };
    assert_eq!(evaluations(&fixture, &ordinary_subject(&fixture)?)?, 0, "ordinary holon");
    let mut subject = abstract_subject(&fixture)?;
    subject.with_property_value("Title", "present")?;
    assert_eq!(evaluations(&fixture, &subject)?, 0, "every member populated");
    declare_property(&mut fixture, "UniversalOne", META_TYPE, true)?;
    declare_property(&mut fixture, "UniversalTwo", META_TYPE, false)?;
    assert_eq!(evaluations(&fixture, &subject)?, 0, "only universal members absent");
    declare_property(&mut fixture, "CategoryOne", "AbstractMetaType", true)?;
    declare_property(&mut fixture, "CategoryTwo", "AbstractMetaType", false)?;
    subject.remove_property_value("Title")?;
    assert_eq!(evaluations(&fixture, &subject)?, 1, "several category members absent");
    let second = abstract_subject(&fixture)?;
    let both = assess_commit_candidates(&fixture.context, &[subject, second])?;
    assert_eq!(both.observations.abstractness_evaluations, 2, "once for each subject");
    Ok(())
}

#[test]
fn unusable_abstractness_blocks_only_undecidable_minimums() -> Result<(), HolonError> {
    for malformed in [false, true] {
        for bound in [true, false] {
            let mut fixture = abstract_meta_type()?;
            declare_property(&mut fixture, "CategoryRequired", "AbstractMetaType", true)?;
            declare_property(&mut fixture, "CategoryOptional", "AbstractMetaType", false)?;
            declare_property(&mut fixture, "UniversalRequired", META_TYPE, true)?;
            if !bound {
                let rule = CoreValidationRuleName::AbstractMemberMinimumEnforcement.as_str();
                let rule = fixture.nodes[rule].clone();
                fixture
                    .node(META_TYPE)?
                    .remove_related_holons(R::ValidationBindings, vec![rule])?;
            }
            let mut subject = abstract_subject(&fixture)?;
            subject.with_property_value("Key", 42_i64)?;
            if malformed {
                subject.with_property_value("IsAbstractType", "yes")?;
            } else {
                subject.remove_property_value("IsAbstractType")?;
            }
            let assessment = assess(&fixture, &subject)?;
            let findings = &assessment.report.violations;
            assert!(has_rule(&assessment, CoreValidationRuleName::BaseValueKindMatchesString));
            // IsAbstractType is also an ordinary required property, assessed on its own.
            let expected: &[_] = if malformed {
                &["UniversalRequired"]
            } else {
                &["IsAbstractType", "UniversalRequired"]
            };
            assert_eq!(missing(&assessment), expected, "{findings:#?}");
            assert_eq!(
                has_rule(&assessment, CoreValidationRuleName::BaseValueKindMatchesBoolean),
                malformed
            );

            // One defect explains every undecidable minimum, and optional members have none.
            let [finding] = unestablished(&assessment)[..] else {
                panic!("one classification finding: {findings:#?}")
            };
            assert_eq!(finding.kind, CommitValidationViolationKind::UnresolvedLocalDependency);
            assert!(matches!(finding.subject, ValidationSubjectPath::Holon { .. }));
            assert_eq!(finding.descriptor_identity.is_some(), bound);
            for name in ["Title", "CategoryRequired"] {
                assert!(finding.message.contains(name), "{finding:#?}");
            }
            for name in ["CategoryOptional", "UniversalRequired"] {
                assert!(!finding.message.contains(name), "{finding:#?}");
            }

            // Supplying the undecidable members leaves nothing for abstractness to explain.
            subject
                .with_property_value("Title", "present")?
                .with_property_value("CategoryRequired", "present")?;
            assert!(unestablished(&assess(&fixture, &subject)?).is_empty());
        }
    }
    Ok(())
}

#[test]
fn unusable_requiredness_keeps_its_finding_beside_unusable_abstractness() -> Result<(), HolonError>
{
    let mut fixture = abstract_meta_type()?;
    // Attaching a descriptor reads requiredness, so the declaration is broken afterwards.
    let mut subject = abstract_subject(&fixture)?;
    fixture.node("Title.PropertyType")?.with_property_value("IsValueRequired", "invalid")?;
    let requiredness = |assessment: &CommitAssessment| {
        assessment
            .report
            .violations
            .iter()
            .filter(|finding| finding.message.contains("Requiredness is unusable"))
            .count()
    };
    assert_eq!(requiredness(&assess(&fixture, &subject)?), 0, "an exempt minimum needs none");
    subject.remove_property_value("IsAbstractType")?;
    let assessment = assess(&fixture, &subject)?;
    assert_eq!(requiredness(&assessment), 1);
    assert_eq!(unestablished(&assessment).len(), 1);
    assert_eq!(missing(&assessment), ["IsAbstractType"]);
    Ok(())
}

#[test]
fn exemption_leaves_other_checks_on_the_same_member() -> Result<(), HolonError> {
    let mut fixture = abstract_meta_type()?;
    let mut subject = abstract_subject(&fixture)?;
    assert!(assess(&fixture, &subject)?.report.is_accepted());

    // A populated value is always assessed.
    subject.with_property_value("Title", 42_i64)?;
    let assessment = assess(&fixture, &subject)?;
    assert!(has_rule(&assessment, CoreValidationRuleName::BaseValueKindMatchesString));
    subject.remove_property_value("Title")?;

    // A constraint on the exempt absent member still needs a supported declaration.
    bounded_constraint(
        &mut fixture,
        "UnsupportedAttachment",
        "Unsupported.ConstraintType",
        "Title.PropertyType",
        None,
        None,
    )?;
    let assessment = assess(&fixture, &subject)?;
    assert!(missing(&assessment).is_empty());
    assert!(!assessment.report.is_accepted(), "attached constraints are not exempt");
    assert!(
        assessment.report.violations.iter().any(|finding| matches!(
            &finding.kind,
            CommitValidationViolationKind::UnsupportedConstraintType { .. }
        )),
        "{:#?}",
        assessment.report
    );
    Ok(())
}
