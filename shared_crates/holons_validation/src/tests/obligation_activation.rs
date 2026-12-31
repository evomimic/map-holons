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
        activation_defect, decode_activation, enforcement, obligation_policy, ActivationDefect,
        Enforcement, EnforcementPolicy::*, ObligationActivation::*,
    },
    validate_commit_candidates, CommitValidationReport, ConstraintDeclarationAssessment,
    ValidationCollector, ValueValidationContext,
};
use base_types::ValueArray;
use core_types::{
    BaseValue, CommitValidationViolation, CommitValidationViolationKind as Kind, HolonError,
    ValidationSubjectPath,
};
use holons_core::{
    core_shared_objects::read_observations::DerivationProbe, same_definition, HolonCollection,
    HolonReference, StagedReference, WritableHolon,
};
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

const OBLIGATIONS: [&str; 4] = [
    "Extension.ValidationRule",
    Rule::EnumTokenNonRetroactivity.as_str(),
    "Configured.TypeNameRule",
    "Distinct.UniqueItemsConstraint",
];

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
    // Complete the contract and ownership, so a valid definition has no findings at all.
    fixture.link("Schema.HolonType", R::Extends, "HolonType.TypeDescriptor")?;
    fixture.node("Owner")?;
    fixture.link("Owner", R::DescribedBy, "Schema.HolonType")?;
    fixture
        .node("RuleOf.Relationship")?
        .with_property_value("TypeName", "RuleOf")?
        .with_property_value("AllowsDuplicates", false)?
        .with_property_value("IsOrdered", false)?
        .with_property_value("IsDefinitional", true)?
        .with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link("RuleOf.Relationship", R::Extends, "DeclaredRelationshipType")?;
    fixture.link("RuleOf.Relationship", R::SourceType, "Rule.HolonType")?;
    fixture.link("RuleOf.Relationship", R::TargetType, "Schema.HolonType")?;
    fixture.link("Rule.HolonType", R::InstanceRelationships, "RuleOf.Relationship")?;
    fixture.link("Rule.HolonType", R::InstanceProperties, "Key.PropertyType")?;
    for key in OBLIGATIONS {
        fixture.link(key, R::RuleOf, "Owner")?;
        // Undo node()'s descriptor-style defaults, which no rule declares.
        let node = fixture.nodes.get_mut(key).unwrap();
        for name in ["TypeName", "IsAbstractType", "IsValueRequired"] {
            node.remove_property_value(name)?;
        }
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
    assert_eq!(obligation_policy(Rule::from_key(Rule::AcyclicExtendsLineage.as_str())), AlwaysOn);
    for key in [
        Rule::KeyUniqueness.as_str(),
        "KeyPresenceAndValue.ValidationRule",
        "Extension.ValidationRule",
    ] {
        assert_eq!(obligation_policy(Rule::from_key(key)), Switchable, "{key:?}");
    }
}

#[test]
fn unattached_staged_obligations_check_their_own_activation() -> Result<(), HolonError> {
    let always_on = Rule::EnumTokenNonRetroactivity.as_str();
    for key in OBLIGATIONS {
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
            if valid {
                assert!(report.is_accepted(), "{key} {value:?}: {report:#?}");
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
            Some(fixture.nodes["PropertyType.TypeDescriptor"].full_reference_id_string())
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
            assert!(report
                .violations
                .iter()
                .all(|f| f.message.contains("has a declaration defect")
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
            packages.all_prepared_bindings(),
            &fixture.diagnoses(),
        )?;
        let mut collector = ValidationCollector::default();
        // The second pass repeats every binding for the same subject.
        for _ in 0..2 {
            let prepared = prepare_bindings(
                &governor,
                SubjectLevel::Holon,
                &ValueValidationContext::new(&fixture.context),
                &roles,
                &path(&governor),
                &mut collector,
                &packages,
            )?;
            // Only the Enabled version is dispatched, although both have the same key.
            let mut dispatched = 0;
            for binding in &prepared {
                assert!(!same_definition(binding.rule(), &versions[1])?);
                dispatched += usize::from(same_definition(binding.rule(), &versions[0])?);
            }
            // The successor's own binding and the inherited one both contribute it.
            assert_eq!(dispatched, if defective { 0 } else { 2 });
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

#[test]
fn policy_and_activation_determine_enforcement() {
    let missing = || Err(ActivationDefect::Missing);
    for (policy, authored, expected) in [
        (AlwaysOn, Ok(Enabled), Enforcement::Required),
        (AlwaysOn, Ok(Disabled), Enforcement::Required),
        (AlwaysOn, missing(), Enforcement::Required),
        (Switchable, Ok(Enabled), Enforcement::Required),
        (Switchable, Ok(Disabled), Enforcement::Skipped),
        (Switchable, missing(), Enforcement::Blocked),
    ] {
        assert_eq!(enforcement(policy, &authored), expected, "{policy:?} {authored:?}");
    }
}

/// Each case would be reported, or abort, if the rule were enforced.
#[test]
fn a_disabled_rule_needs_no_implementation_placement_or_readable_family() -> Result<(), HolonError>
{
    let registered = Rule::NoUndescribedProperties.as_str();
    let unreadable = HolonError::EmptyField("injected family failure".into());
    for (key, family, fails) in [
        ("Extension.ValidationRule", "HolonValidationRule.HolonType", false),
        // Binding key conformance does not bypass its missing implementation.
        ("KeyPresenceAndValue.ValidationRule", "HolonValidationRule.HolonType", false),
        (registered, "PropertyValidationRule.HolonType", false),
        (registered, "UnreadableFamily", true),
    ] {
        for token in ["Enabled", "Disabled"] {
            let mut fixture = readiness_fixture()?;
            fixture.node("UnreadableFamily")?;
            fixture.link("UnreadableFamily", R::Extends, "HolonValidationRule.HolonType")?;
            let mut rule = fixture.node(key)?;
            rule.with_property_value("ValidationActivation", activation(token))?;
            if key == registered {
                let original = fixture.nodes["HolonValidationRule.HolonType"].clone();
                rule.remove_related_holons(R::DescribedBy, vec![original])?;
            } else {
                fixture.link("Contract", R::ValidationBindings, key)?;
            }
            fixture.link(key, R::DescribedBy, family)?;
            let failures: Vec<_> =
                fails.then(|| (family, unreadable.clone())).into_iter().collect();
            let fixture = fixture.saved_snapshot_with_read_errors(&failures)?;
            let mut subject = fixture.staged_subject("subject")?;
            subject.with_property_value("Title", "ready")?;
            let result = assess_commit_candidates(&fixture.context, &[subject]);
            if token == "Disabled" {
                let assessment = result?;
                assert!(assessment.report.is_accepted(), "{key} {family}: {assessment:?}");
                assert!(!assessment.observations.discovered_rule_keys.contains(key));
                assert!(!assessment.observations.dispatched_rule_keys.contains(key));
                assert_eq!(fixture.backend_reads_for_source(key, &R::DescribedBy), 0);
            } else if fails {
                assert_eq!(result.err(), Some(unreadable.clone()));
            } else {
                let assessment = result?;
                assert_eq!(assessment.report.violation_count(), 1, "{assessment:?}");
                let finding = &assessment.report.violations[0];
                assert_eq!(finding.rule_key.as_deref(), Some(key));
                if key == registered {
                    assert!(matches!(&finding.kind, Kind::RuleViolation { code }
                        if code == "IncompatibleValidationBinding"));
                } else {
                    assert_eq!(finding.kind, Kind::UnsupportedValidationRule);
                }
            }
        }
    }
    Ok(())
}

/// A descriptor product found without a required binding must not report through the
/// unbound route, which exists for Always On rules.
#[test]
fn concrete_describing_type_reports_only_through_an_enabled_binding() -> Result<(), HolonError> {
    let rule = Rule::ConcreteDescribingType.as_str();
    for (token, expected) in [(None, 0), (Some("Disabled"), 0), (Some("Enabled"), 1)] {
        let mut fixture = readiness_fixture()?;
        fixture.node("Contract")?.with_property_value("IsAbstractType", true)?;
        if let Some(token) = token {
            fixture.node(rule)?.with_property_value("ValidationActivation", activation(token))?;
            fixture.link("Contract", R::ValidationBindings, rule)?;
        }
        let mut subject = fixture.staged_subject("subject")?;
        subject.with_property_value("Title", "ready")?;
        let report = assess(&fixture, &[subject])?;
        assert_eq!(code_count(&report, "DS-CONFORM-001"), expected, "{token:?}: {report:?}");
        assert_eq!(report.violation_count(), expected);
    }
    Ok(())
}

/// Enabling a rule publishes a new version. Only descriptors bound to it are affected.
#[test]
fn descriptors_enforce_the_exact_rule_version_they_bind() -> Result<(), HolonError> {
    let implemented = Kind::RuleViolation { code: "DS-PROP-003".into() };
    assert_version_adoption("Extension.ValidationRule", "Title", Kind::UnsupportedValidationRule)?;
    assert_version_adoption(Rule::NoUndescribedProperties.as_str(), "Undeclared", implemented)
}

/// The same populated input is submitted under both descriptor versions.
fn assert_version_adoption(rule: &str, populated: &str, expected: Kind) -> Result<(), HolonError> {
    let mut fixture = readiness_fixture()?;
    fixture.node(rule)?.with_property_value("ValidationActivation", activation("Disabled"))?;
    if Rule::from_key(rule).is_none() {
        fixture.link(rule, R::DescribedBy, "HolonValidationRule.HolonType")?;
    }
    fixture.link("Contract", R::ValidationBindings, rule)?;
    fixture.link("Contract", R::DescribedBy, "MetaTypeDescriptor.HolonType")?;
    let fixture = fixture.saved_snapshot()?;
    let mut enabled = fixture.stage_update_of_with(rule, |_| Ok(()))?;
    enabled.with_property_value("ValidationActivation", activation("Enabled"))?;
    let mut bindings = HolonCollection::new_transient();
    bindings.add_references(vec![enabled.clone().into()])?;
    let successor = fixture.stage_update_of_with("Contract", |model| {
        replace_relationship(
            model.relationships.as_mut().unwrap(),
            R::ValidationBindings.as_relationship_name(),
            bindings,
        )
    })?;
    let mut original = fixture.staged_subject("original")?;
    original.with_property_value("Title", "ready")?.with_property_value(populated, "ready")?;
    let mut adopting = fixture.staged_subject("adopting")?;
    adopting.with_property_value("Title", "ready")?.with_property_value(populated, "ready")?;
    adopting.with_descriptor(successor.clone().into())?;
    // The rule and descriptor successors are published by the same Commit.
    for candidates in [
        [original.clone(), adopting.clone(), successor.clone(), enabled.clone()],
        [enabled, successor, adopting.clone(), original.clone()],
    ] {
        let report = assess(&fixture, &candidates)?;
        assert!(!report.is_accepted());
        assert_eq!(original.validation_findings()?, vec![]);
        let findings = adopting.validation_findings()?;
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].kind, expected);
        assert_eq!(findings[0].rule_key.as_deref(), Some(rule));
    }
    Ok(())
}

/// Properties, subjects, repeated bindings and the staged definition itself share one read.
#[test]
fn each_exact_obligation_is_read_and_resolved_once() -> Result<(), HolonError> {
    let rule = Rule::PropertyValueConformance.as_str();
    let mut observed = Vec::new();
    for subjects in [1, 4] {
        let mut fixture = readiness_fixture()?;
        bounded_constraint(
            &mut fixture,
            "Bound",
            "StringLengthConstraint.ConstraintType",
            "StringValueType.ValueType",
            None,
            Some(20),
        )?;
        // A second declaration of the same exact rule.
        fixture.link("Title.PropertyType", R::ValidationBindings, rule)?;
        let mut candidates = vec![staged(&fixture, rule), staged(&fixture, "Bound")];
        for index in 0..subjects {
            let mut subject = fixture.staged_subject(&format!("subject-{index}"))?;
            subject.with_property_value("Title", "ready")?;
            candidates.push(subject);
        }
        let probe = DerivationProbe::start(true);
        let observations = assess_commit_candidates(&fixture.context, &candidates)?.observations;
        let counts = probe.finish().0;
        // Every rule is Enabled and has one version, so each discovered key is one definition.
        let rules = observations.discovered_rule_keys.len();
        assert_eq!(counts["rule_resolutions"], rules);
        assert_eq!(counts["obligation_activation_reads"], rules + 1, "rules and one constraint");
        assert!(observations.evaluated_value_constraint_count >= subjects);
        observed.push(rules);
    }
    assert_eq!(observed[0], observed[1]);
    Ok(())
}

/// An Always On rule runs whatever its activation says, and both defects are reported.
#[test]
fn an_always_on_rule_with_defective_activation_still_enforces_once() -> Result<(), HolonError> {
    let guard = Rule::UniquePropertyMemberBinding.as_str();
    let product = Rule::LocalInstanceKindAnchorDesignation.as_str();
    for authored in [Some("Disabled"), Some("Paused"), None] {
        // Two declarations reach the same exact rule.
        let mut fixture =
            super::enum_default_conformance::contract_guard_fixture(1, &[("OtherTitle", "Title")])?;
        fixture.link("Contract", R::ValidationBindings, guard)?;
        fixture.link("MetaTypeDescriptor.HolonType", R::ValidationBindings, product)?;
        for rule in [guard, product] {
            let mut rule = fixture.node(rule)?;
            match authored {
                Some(token) => {
                    rule.with_property_value("ValidationActivation", activation(token))?
                }
                None => rule.remove_property_value("ValidationActivation")?,
            };
        }
        let mut ambiguous = fixture.staged_subject("ambiguous")?;
        ambiguous.with_property_value("Title", "ready")?;
        let mut incomplete = fixture.context.mutation().new_holon(Some("Incomplete".into()))?;
        for (edge, target) in [
            (R::DescribedBy, "MetaTypeDescriptor.HolonType"),
            (R::Extends, "HolonType.TypeDescriptor"),
        ] {
            incomplete.add_related_holons(edge, vec![fixture.nodes[target].clone()])?;
        }
        let incomplete = fixture.context.mutation().stage_new_holon(incomplete)?;
        assess(&fixture, &[ambiguous.clone(), incomplete.clone()])?;
        for (candidate, rule, code) in
            [(ambiguous, guard, "DS-BIND-001"), (incomplete, product, "DS-KIND-001")]
        {
            let findings: Vec<_> = candidate
                .validation_findings()?
                .into_iter()
                .filter(|f| f.rule_key.as_deref() == Some(rule))
                .collect();
            assert_eq!(findings.len(), 2, "{authored:?}: {findings:#?}");
            assert!(findings.iter().any(|f| f.message.contains("unusable activation")));
            let violation = Kind::RuleViolation { code: code.into() };
            let enforced = findings.iter().find(|f| f.kind == violation).expect(code);
            // Compatible bindings still supply attribution.
            assert!(enforced.descriptor_identity.is_some());
        }
    }
    Ok(())
}

fn set_activation(fixture: &mut Fixture, key: &str, token: &str) -> Result<(), HolonError> {
    fixture.node(key)?.with_property_value("ValidationActivation", activation(token))?;
    Ok(())
}

/// Bounds that the value "ready" violates, on the string family that types Title.
fn string_bounds(names: &[&str]) -> Result<Fixture, HolonError> {
    let mut fixture = readiness_fixture()?;
    for name in names {
        bounded_constraint(
            &mut fixture,
            name,
            "StringLengthConstraint.ConstraintType",
            "StringValueType.ValueType",
            None,
            Some(2),
        )?;
    }
    Ok(fixture)
}

fn title_subject(
    fixture: &Fixture,
    value: impl base_types::ToBaseValue,
) -> Result<StagedReference, HolonError> {
    let mut subject = fixture.staged_subject("subject")?;
    // Key is a string too, and would also be constrained.
    subject.remove_property_value("Key")?.with_property_value("Title", value)?;
    Ok(subject)
}

fn constraint_violations(report: &CommitValidationReport) -> usize {
    report.violations.iter().filter(|f| matches!(f.kind, Kind::ConstraintViolation { .. })).count()
}

#[test]
fn constraints_sharing_an_evaluator_follow_their_own_activation() -> Result<(), HolonError> {
    for (first, second, expected) in [
        ("Enabled", "Enabled", 2),
        ("Enabled", "Disabled", 1),
        ("Disabled", "Enabled", 1),
        ("Disabled", "Disabled", 0),
    ] {
        let mut fixture = string_bounds(&["First", "Second"])?;
        set_activation(&mut fixture, "First", first)?;
        set_activation(&mut fixture, "Second", second)?;
        let subjects = [title_subject(&fixture, "ready")?];
        let assessment = assess_commit_candidates(&fixture.context, &subjects)?;
        assert_eq!(constraint_violations(&assessment.report), expected, "{first} {second}");
        assert_eq!(assessment.report.violation_count(), expected);
        assert_eq!(assessment.observations.effective_constraint_count, expected);
        assert_eq!(assessment.observations.evaluated_value_constraint_count, expected);
        assert_eq!(assess(&fixture, &subjects)?, assessment.report);
    }
    Ok(())
}

#[test]
fn a_constraint_with_defective_activation_blocks_without_being_evaluated() -> Result<(), HolonError>
{
    let mut fixture = string_bounds(&["Bound"])?;
    set_activation(&mut fixture, "Bound", "Paused")?;
    let subject = title_subject(&fixture, "ready")?;
    let assessment = assess_commit_candidates(&fixture.context, &[subject])?;
    assert_eq!(blockers(&assessment.report).len(), 1);
    assert_eq!(assessment.report.violation_count(), 1);
    assert_eq!(assessment.observations.effective_constraint_count, 1);
    assert_eq!(assessment.observations.evaluated_value_constraint_count, 0);
    Ok(())
}

/// Declaration defects do not depend on enforcement. A missing evaluator does.
#[test]
fn a_disabled_constraint_reports_only_its_declaration_defects() -> Result<(), HolonError> {
    for (defect, enabled, disabled) in
        [("configuration", 1, 1), ("applicability", 1, 1), ("unregistered", 1, 0)]
    {
        for (token, expected) in [("Enabled", enabled), ("Disabled", disabled)] {
            let mut fixture = string_bounds(&["Bound"])?;
            set_activation(&mut fixture, "Bound", token)?;
            let family = "StringLengthConstraint.ConstraintType";
            match defect {
                "configuration" => {
                    fixture.node("Bound")?.remove_property_value("Maximum")?;
                }
                "applicability" => {
                    let target = fixture.nodes["StringValueType.ValueType"].clone();
                    fixture
                        .node(family)?
                        .remove_related_holons(R::ApplicableToDescriptorTypes, vec![target])?;
                }
                _ => {
                    let old = fixture.nodes[family].clone();
                    fixture.node("Bound")?.remove_related_holons(R::DescribedBy, vec![old])?;
                    fixture.node("Extension.ConstraintType")?;
                    for (edge, source, target) in [
                        (R::Extends, "Extension.ConstraintType", "ConstraintType.HolonType"),
                        (
                            R::ApplicableToDescriptorTypes,
                            "Extension.ConstraintType",
                            "StringValueType.ValueType",
                        ),
                        (R::DescribedBy, "Bound", "Extension.ConstraintType"),
                    ] {
                        fixture.link(source, edge, target)?;
                    }
                }
            }
            let report = assess(&fixture, &[title_subject(&fixture, "ready")?])?;
            assert_eq!(report.violation_count(), expected, "{defect} {token}: {report:#?}");
            for finding in &report.violations {
                if defect == "unregistered" {
                    assert!(matches!(finding.kind, Kind::UnsupportedConstraintType { .. }));
                } else {
                    assert!(finding.message.contains("declaration defect"));
                }
            }
        }
    }
    Ok(())
}

/// The property rule records no findings itself, so the value's own checks are unaffected.
#[test]
fn disabling_property_value_conformance_leaves_value_checks_independent() -> Result<(), HolonError>
{
    let rule = Rule::PropertyValueConformance.as_str();
    for token in ["Enabled", "Disabled"] {
        let mut scalar = string_bounds(&["Bound"])?;
        set_activation(&mut scalar, rule, token)?;
        let mismatched = title_subject(&scalar, 5_i64)?;
        let report = assess(&scalar, &[title_subject(&scalar, "ready")?])?;
        assert_eq!((constraint_violations(&report), report.violation_count()), (1, 1), "{token}");
        let report = assess(&scalar, &[mismatched])?;
        assert_eq!(code_count(&report, "BaseValueKindMismatch"), 1, "{report:?}");

        let mut array = super::value_arrays::array_fixture(false)?;
        set_activation(&mut array, rule, token)?;
        for (name, family, descriptor) in [
            ("Items", "ItemCountConstraint.ConstraintType", "ArrayContract"),
            ("Element", "StringLengthConstraint.ConstraintType", "StringElement"),
        ] {
            bounded_constraint(&mut array, name, family, descriptor, None, Some(1))?;
        }
        let items = ValueArray::String(vec!["a".into(), "bbb".into()]);
        let subject = title_subject(&array, BaseValue::ArrayValue(items))?;
        let assessment = assess_commit_candidates(&array.context, &[subject])?;
        assert_eq!(constraint_violations(&assessment.report), 2, "{:?}", assessment.report);
        assert!(assessment
            .report
            .violations
            .iter()
            .any(|f| matches!(f.subject, ValidationSubjectPath::ArrayElement { index: 1, .. })));
        assert_eq!(assessment.observations.dispatched_rule_keys.contains(rule), token == "Enabled");
    }
    Ok(())
}

/// Token membership cannot be decided for a value of the wrong kind. Without the native-kind
/// rule, that must block rather than pass silently.
#[test]
fn required_enum_membership_blocks_a_mismatched_value_when_native_kind_is_disabled(
) -> Result<(), HolonError> {
    let native = Rule::BaseValueKindMatchesEnum.as_str();
    let membership = Rule::EnumTokenMembership.as_str();
    for (native_state, membership_state, kind) in [
        ("Enabled", "Enabled", Some(Kind::RuleViolation { code: "BaseValueKindMismatch".into() })),
        ("Enabled", "Disabled", Some(Kind::RuleViolation { code: "BaseValueKindMismatch".into() })),
        ("Disabled", "Enabled", Some(Kind::UnresolvedLocalDependency)),
        ("Disabled", "Disabled", None),
    ] {
        let mut fixture = super::enum_default_conformance::enum_fixture()?;
        set_activation(&mut fixture, native, native_state)?;
        set_activation(&mut fixture, membership, membership_state)?;
        let report = assess(&fixture, &[title_subject(&fixture, 42_i64)?])?;
        let kinds: Vec<_> = report.violations.iter().map(|f| f.kind.clone()).collect();
        assert_eq!(
            kinds,
            kind.into_iter().collect::<Vec<_>>(),
            "{native_state} {membership_state}"
        );
    }
    Ok(())
}
