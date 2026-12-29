//! Persistent activation evidence, its defects, and how often each defect is reported.
use super::support::{
    activation, bounded_constraint, declare_activation, readiness_fixture, replace_relationship,
    Fixture,
};
use crate::{
    assess_commit_candidates,
    assessment::{
        descriptor_package::DescriptorPackages,
        schema_view::SchemaWorkset,
        subjects::{prepare_bindings, BindingRoleMemo},
        support::path,
    },
    dispatch::SubjectLevel,
    policy::{
        activation_defect, decode_activation, obligation_policy, ActivationDefect,
        EnforcementPolicy::*, ObligationActivation::*,
    },
    validate_commit_candidates, CommitValidationReport, ConstraintDeclarationAssessment,
    ValidationCollector, ValueValidationContext,
};
use core_types::{
    BaseValue, CommitValidationViolation, CommitValidationViolationKind as Kind, HolonError,
    ValidationSubjectPath,
};
use holons_core::{HolonCollection, HolonReference, StagedReference, WritableHolon};
use type_names::{CoreRelationshipTypeName as R, CoreValidationRuleName as Rule};

fn staged(fixture: &Fixture, key: &str) -> StagedReference {
    let HolonReference::Staged(reference) = &fixture.nodes[key] else {
        panic!("{key} must be staged")
    };
    reference.clone()
}

/// Both entry points must report the same findings.
fn assess(
    fixture: &Fixture,
    candidates: &[StagedReference],
) -> Result<CommitValidationReport, HolonError> {
    let assessment = assess_commit_candidates(&fixture.context, candidates)?;
    let report = validate_commit_candidates(&fixture.context, candidates)?;
    assert_eq!(assessment.report, report);
    Ok(report)
}

fn code_count(report: &CommitValidationReport, expected: &str) -> usize {
    report
        .violations
        .iter()
        .filter(|f| matches!(&f.kind, Kind::RuleViolation { code } if code == expected))
        .count()
}

fn blockers(report: &CommitValidationReport) -> Vec<&CommitValidationViolation> {
    report
        .violations
        .iter()
        .filter(|f| {
            f.kind == Kind::UnresolvedLocalDependency && f.message.contains("unusable activation")
        })
        .collect()
}

/// Adds rule, key-rule and constraint definitions that no descriptor attaches.
fn obligations() -> Result<Fixture, HolonError> {
    let mut fixture = readiness_fixture()?;
    fixture.link("Rule.HolonType", R::Extends, "HolonType.TypeDescriptor")?;
    declare_activation(&mut fixture, "Rule.HolonType")?;
    fixture.node("KeyRuleType.HolonType")?;
    for (family, parent) in [
        ("KeyRuleType.HolonType", "Rule.HolonType"),
        ("TypeNameRule.KeyRuleType", "KeyRuleType.HolonType"),
        ("ConstraintType.HolonType", "Rule.HolonType"),
        ("UniqueItemsConstraint.ConstraintType", "ConstraintType.HolonType"),
    ] {
        fixture.node(family)?;
        fixture.link(family, R::Extends, parent)?;
    }
    for (key, family) in [
        ("Extension.ValidationRule", "Rule.HolonType"),
        (Rule::EnumTokenNonRetroactivity.as_str(), "Rule.HolonType"),
        ("Configured.TypeNameRule", "TypeNameRule.KeyRuleType"),
        ("Distinct.UniqueItemsConstraint", "UniqueItemsConstraint.ConstraintType"),
    ] {
        fixture.node(key)?.with_property_value("ValidationActivation", activation("Enabled"))?;
        fixture.link(key, R::DescribedBy, family)?;
    }
    Ok(fixture)
}

#[test]
fn authored_values_decode_without_a_default() {
    assert_eq!(decode_activation(Some(activation("Enabled"))), Ok(Enabled));
    assert_eq!(decode_activation(Some(activation("Disabled"))), Ok(Disabled));
    assert_eq!(decode_activation(None), Err(ActivationDefect::Missing));
    for malformed in [
        activation("enabled"),
        BaseValue::StringValue("Enabled".into()),
        BaseValue::BooleanValue(true.into()),
    ] {
        assert!(matches!(decode_activation(Some(malformed)), Err(ActivationDefect::Malformed(_))));
    }
}

#[test]
fn only_always_on_policy_prohibits_disabled() {
    for policy in [AlwaysOn, Switchable] {
        assert_eq!(activation_defect(policy, &Ok(Enabled)), None);
        assert_eq!(
            activation_defect(policy, &Err(ActivationDefect::Missing)),
            Some(ActivationDefect::Missing)
        );
    }
    assert_eq!(activation_defect(Switchable, &Ok(Disabled)), None);
    assert_eq!(
        activation_defect(AlwaysOn, &Ok(Disabled)),
        Some(ActivationDefect::DisabledAlwaysOn)
    );
    assert_eq!(obligation_policy(Some(Rule::AcyclicExtendsLineage.as_str())), AlwaysOn);
    for key in [
        Some(Rule::KeyUniqueness.as_str()),
        Some("KeyPresenceAndValue.ValidationRule"),
        Some("Extension.ValidationRule"),
        None,
    ] {
        assert_eq!(obligation_policy(key), Switchable, "{key:?}");
    }
}

#[test]
fn unattached_staged_obligations_check_their_own_activation() -> Result<(), HolonError> {
    let always_on = Rule::EnumTokenNonRetroactivity.as_str();
    for key in [
        "Extension.ValidationRule",
        always_on,
        "Configured.TypeNameRule",
        "Distinct.UniqueItemsConstraint",
    ] {
        for (value, valid) in [
            (Some(activation("Enabled")), true),
            (Some(activation("Disabled")), key != always_on),
            (Some(activation("Paused")), false),
            (Some(BaseValue::StringValue("Enabled".into())), false),
            (None, false),
        ] {
            let mut fixture = obligations()?;
            let node = fixture.nodes.get_mut(key).unwrap();
            match &value {
                Some(value) => node.with_property_value("ValidationActivation", value.clone())?,
                None => node.remove_property_value("ValidationActivation")?,
            };
            let candidate = staged(&fixture, key);
            let report = assess(&fixture, std::slice::from_ref(&candidate))?;
            assert_eq!(
                code_count(&report, "InvalidObligationActivation"),
                usize::from(!valid),
                "{key} {value:?}: {report:?}"
            );
            if !valid {
                assert!(candidate.validation_findings()?.iter().any(|f| {
                    f.subject == path(&fixture.nodes[key])
                        && matches!(&f.kind, Kind::RuleViolation { code } if code == "InvalidObligationActivation")
                }));
            }
            // The declaration check adds to the ordinary required-property finding.
            assert_eq!(code_count(&report, "DS-PROP-001"), usize::from(value.is_none()));
        }
    }
    Ok(())
}

#[test]
fn a_subject_is_blocked_once_by_each_defective_rule() -> Result<(), HolonError> {
    let rule = Rule::PropertyValueConformance.as_str();
    let mut fixture = readiness_fixture()?;
    fixture.node(rule)?.remove_property_value("ValidationActivation")?;
    // Title and Key both reach the rule.
    let mut candidates = Vec::new();
    for key in ["first", "second"] {
        let mut subject = fixture.staged_subject(key)?;
        subject.with_property_value("Title", "ready")?;
        candidates.push(subject);
    }
    let report = assess(&fixture, &candidates)?;
    let found = blockers(&report);
    assert_eq!(found.len(), 2, "{report:?}");
    assert_eq!(report.violation_count(), 2);
    for (finding, candidate) in found.iter().zip(&candidates) {
        assert_eq!(finding.subject, path(&candidate.clone().into()));
        assert_eq!(finding.rule_key.as_deref(), Some(rule));
        assert_eq!(
            finding.descriptor_identity,
            Some(fixture.nodes["PropertyType.TypeDescriptor"].reference_id_string())
        );
    }

    fixture.node(rule)?.with_property_value("ValidationActivation", activation("Enabled"))?;
    assert!(assess(&fixture, &candidates)?.is_accepted());
    Ok(())
}

#[test]
fn disabling_a_bound_always_on_rule_blocks_its_subjects() -> Result<(), HolonError> {
    let rule = Rule::EnumTokenNonRetroactivity.as_str();
    let mut fixture = readiness_fixture()?;
    fixture.node(rule)?.with_property_value("ValidationActivation", activation("Disabled"))?;
    fixture.link("Contract", R::ValidationBindings, rule)?;
    let mut subject = fixture.staged_subject("subject")?;
    subject.with_property_value("Title", "ready")?;
    let report = assess(&fixture, &[subject])?;
    assert_eq!(report.violation_count(), 1, "{report:?}");
    assert!(blockers(&report)[0].message.contains("always enforced"));
    Ok(())
}

#[test]
fn a_constraint_blocks_once_and_an_unusable_configuration_already_accounts_for_it(
) -> Result<(), HolonError> {
    for configured in [true, false] {
        let mut fixture = readiness_fixture()?;
        bounded_constraint(
            &mut fixture,
            "Bound",
            "StringLengthConstraint.ConstraintType",
            "StringValueType.ValueType",
            None,
            Some(20),
        )?;
        let mut constraint = fixture.node("Bound")?;
        constraint.remove_property_value("ValidationActivation")?;
        if !configured {
            constraint.remove_property_value("Maximum")?;
        }
        let mut subject = fixture.staged_subject("subject")?;
        subject.with_property_value("Title", "ready")?;
        let report = assess(&fixture, &[subject.clone()])?;
        assert_eq!(blockers(&report).len(), usize::from(configured), "{report:?}");
        if configured {
            assert_eq!(report.violation_count(), 1);
            assert_eq!(blockers(&report)[0].subject, path(&subject.into()));
        } else {
            assert!(report.violations.iter().all(|f| f.message.contains("is unusable")
                && matches!(f.subject, ValidationSubjectPath::Value { .. })));
        }
    }
    Ok(())
}

/// Two assessments sharing a collector are two Schema scopes reaching one constraint.
#[test]
fn schema_scopes_share_an_activation_finding_but_keep_configuration_findings(
) -> Result<(), HolonError> {
    let mut fixture = obligations()?;
    let key = "Distinct.UniqueItemsConstraint";
    fixture
        .node(key)?
        .remove_property_value("ValidationActivation")?
        .with_property_value("Maximum", 3_i64)?;
    let packages = fixture.constraint_packages(fixture.diagnoses())?;
    let mut collector = ValidationCollector::default();
    for _ in 0..2 {
        assert!(!ConstraintDeclarationAssessment::new(&packages)
            .assess_constraint(&fixture.nodes[key], &mut collector)?);
    }
    let report = collector.into_report();
    assert_eq!(code_count(&report, "InvalidObligationActivation"), 1, "{report:?}");
    let configuration = code_count(&report, "DS-CONSTRAINT-003");
    assert!(configuration >= 2 && configuration % 2 == 0, "{report:?}");
    Ok(())
}

#[test]
fn versions_sharing_a_key_keep_their_own_activation_and_blocker() -> Result<(), HolonError> {
    let rule = Rule::NoUndescribedProperties.as_str();
    for defective in [false, true] {
        let mut fixture = readiness_fixture()?;
        if defective {
            fixture.node(rule)?.remove_property_value("ValidationActivation")?;
        }
        let fixture = fixture.saved_snapshot()?;
        let mut successor = fixture.stage_update_of_with(rule, |_| Ok(()))?;
        let token = if defective { "Paused" } else { "Disabled" };
        successor.with_property_value("ValidationActivation", activation(token))?;
        let versions = [fixture.nodes[rule].clone(), HolonReference::from(successor)];
        let mut bindings = HolonCollection::new_transient();
        bindings.add_references(versions.to_vec())?;
        let governor: HolonReference = fixture
            .stage_update_of_with("Contract", |model| {
                replace_relationship(
                    model.relationships.as_mut().unwrap(),
                    R::ValidationBindings.as_relationship_name(),
                    bindings,
                )
            })?
            .into();
        let packages = DescriptorPackages::construct(
            &fixture.context,
            std::slice::from_ref(&governor),
            &[],
            &SchemaWorkset { schemas: Vec::new() },
        )?;
        if !defective {
            assert_eq!(packages.activation(&versions[0])?, &Ok(Enabled));
            assert_eq!(packages.activation(&versions[1])?, &Ok(Disabled));
        }
        let roles = BindingRoleMemo::prepare(
            &fixture.context,
            &packages.binding_contributions(),
            &fixture.diagnoses(),
        )?;
        let mut collector = ValidationCollector::default();
        // The second pass repeats every binding for the same subject.
        for _ in 0..2 {
            prepare_bindings(
                &governor,
                SubjectLevel::Holon,
                &ValueValidationContext::new(&fixture.context),
                &roles,
                &path(&governor),
                &mut collector,
                &packages,
            )?;
        }
        let report = collector.into_report();
        assert_eq!(blockers(&report).len(), if defective { 2 } else { 0 }, "{report:?}");
    }
    Ok(())
}

#[test]
fn an_unreadable_obligation_aborts_without_changing_prior_outcomes() -> Result<(), HolonError> {
    let fixture = readiness_fixture()?.saved_snapshot_with_read_errors(&[(
        Rule::NoUndescribedProperties.as_str(),
        HolonError::EmptyField("injected obligation failure".into()),
    )])?;
    let mut subject = fixture.staged_subject("subject")?;
    subject.with_property_value("Title", "ready")?;
    let before = (subject.validation_state()?, subject.validation_findings()?);
    assert!(matches!(
        validate_commit_candidates(&fixture.context, std::slice::from_ref(&subject)),
        Err(HolonError::EmptyField(message)) if message == "injected obligation failure"
    ));
    assert_eq!((subject.validation_state()?, subject.validation_findings()?), before);
    Ok(())
}
