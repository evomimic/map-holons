//! Inputs consumed only by an evaluator are read only when a binding requires that evaluator.
use super::{
    key_uniqueness::keyed_fixture,
    preparation_characterization::{enum_default_fixture, publish_prepared_governor},
    support::{activation, readiness_fixture, replace_relationship, Fixture},
};
use crate::{
    assess_commit_candidates,
    assessment::{
        descriptor_package::{DeclarationSubject, DescriptorPackages},
        schema_view::SchemaWorkset,
    },
    validate_commit_candidates,
};
use base_types::{BaseValue, MapEnumValue};
use core_types::{CommitValidationViolation, CommitValidationViolationKind as Kind, HolonError};
use holons_core::{HolonCollection, HolonReference, StagedReference, WritableHolon};
use type_names::{CoreRelationshipTypeName as R, CoreValidationRuleName as Rule};

fn set_activation(fixture: &mut Fixture, rule: Rule, token: &str) -> Result<(), HolonError> {
    fixture.node(rule.as_str())?.with_property_value("ValidationActivation", activation(token))?;
    Ok(())
}

fn injected() -> HolonError {
    HolonError::EmptyField("injected evaluator input failure".into())
}

/// The same failure must abort when `rules` are Enabled and go unnoticed when Disabled.
/// `prepare` saves the fixture, sets the trap and stages the candidates.
fn assert_read_only_when_required(
    source: impl Fn() -> Result<Fixture, HolonError>,
    rules: &[Rule],
    prepare: impl Fn(&Fixture) -> Result<(Fixture, Vec<StagedReference>), HolonError>,
) -> Result<(), HolonError> {
    for token in ["Enabled", "Disabled"] {
        let mut fixture = source()?;
        for rule in rules {
            set_activation(&mut fixture, *rule, token)?;
        }
        let (fixture, candidates) = prepare(&fixture)?;
        let outcomes = || -> Result<Vec<_>, HolonError> {
            candidates
                .iter()
                .map(|c| Ok((c.validation_state()?, c.validation_findings()?)))
                .collect()
        };
        let before = outcomes()?;
        let result = validate_commit_candidates(&fixture.context, &candidates);
        if token == "Enabled" {
            assert_eq!(result.err(), Some(injected()), "{rules:?}");
            assert_eq!(outcomes()?, before, "a failed assessment preserves prior outcomes");
        } else {
            assert!(result.is_ok(), "{rules:?}: {result:?}");
        }
    }
    Ok(())
}

#[test]
fn saved_key_evidence_is_read_only_for_required_uniqueness() -> Result<(), HolonError> {
    assert_read_only_when_required(readiness_fixture, &[Rule::KeyUniqueness], |fixture| {
        let fixture = fixture.saved_snapshot()?;
        fixture.fail_lineage_lookup(injected());
        let mut subject = fixture.staged_subject("subject")?;
        subject.with_property_value("Title", "ready")?;
        Ok((fixture, vec![subject]))
    })
}

#[test]
fn enum_members_are_read_only_for_required_membership() -> Result<(), HolonError> {
    assert_read_only_when_required(enum_default_fixture, &[Rule::EnumTokenMembership], |fixture| {
        let fixture = fixture.saved_snapshot()?;
        fixture.control_saved_relationship_reads("PreparedEnum", R::Variants, Some(injected()))?;
        let mut subject = fixture.staged_subject("subject")?;
        subject
            .with_property_value("Title", BaseValue::EnumValue(MapEnumValue("Member".into())))?;
        Ok((fixture, vec![subject]))
    })
}

/// Staging a definition already reads its variants, so this pins the demand rather than a trap.
#[test]
fn enum_definition_members_are_prepared_only_for_required_name_uniqueness() -> Result<(), HolonError>
{
    for (token, expected) in [("Enabled", 1), ("Disabled", 0)] {
        let mut fixture = super::enum_default_conformance::enum_fixture()?;
        set_activation(&mut fixture, Rule::EnumMemberNamesUnique, token)?;
        // A duplicate token would be reported if the members were evaluated.
        fixture.node("SameToken")?.with_property_value("TypeName", "Red")?;
        fixture.link("Color", R::Variants, "SameToken")?;
        let HolonReference::Staged(definition) = fixture.nodes["Color"].clone() else {
            unreachable!("staged fixture")
        };
        let mut prepared = None;
        let report = crate::validate_commit_candidates_with_profile(
            &fixture.context,
            &[definition],
            |event| {
                if let crate::AssessmentEvent::Preparation(metrics) = event {
                    prepared = Some(metrics.prepared_enum_definitions);
                }
            },
        )?;
        assert_eq!(prepared, Some(expected), "{token}");
        let duplicates = Kind::RuleViolation { code: "DS-ENUM-001".into() };
        assert_eq!(report.violations.iter().filter(|f| f.kind == duplicates).count(), expected);
    }
    Ok(())
}

#[test]
fn default_value_contracts_are_read_only_for_required_default_rules() -> Result<(), HolonError> {
    let prepare = |fixture: &Fixture| {
        let fixture = fixture.saved_snapshot()?;
        // The default's enum type is reached only through its value contract.
        fixture.control_saved_relationship_reads("PreparedEnum", R::Variants, Some(injected()))?;
        let successor = fixture.stage_update_of_with("UnusedDefault", |_| Ok(()))?;
        Ok((fixture, vec![successor]))
    };
    let rules = [Rule::DefaultsRequireRequiredProperties, Rule::DefaultValueConformance];
    assert_read_only_when_required(enum_default_fixture, &rules, prepare)?;
    // Either rule alone still needs the declaration.
    for disabled in rules {
        let mut fixture = enum_default_fixture()?;
        set_activation(&mut fixture, disabled, "Disabled")?;
        let (fixture, candidates) = prepare(&fixture)?;
        let result = assess_commit_candidates(&fixture.context, &candidates);
        assert_eq!(result.err(), Some(injected()), "{disabled:?}");
    }
    Ok(())
}

/// Abstractness is Always On, so it needs requiredness even when the minimum is Disabled.
#[test]
fn disabled_minimums_keep_the_unusable_abstractness_finding() -> Result<(), HolonError> {
    use super::minimum_applicability::{abstract_meta_type, unestablished};
    for (value, expected) in [(Some("invalid"), 1), (None, 1), (Some("usable"), 0)] {
        let mut fixture = abstract_meta_type()?;
        set_activation(&mut fixture, Rule::RequiredPropertyPresence, "Disabled")?;
        let mut subject = super::subjects::abstract_subject(&fixture)?;
        match value {
            Some("usable") => subject.with_property_value("IsAbstractType", false)?,
            Some(invalid) => subject.with_property_value("IsAbstractType", invalid)?,
            None => subject.remove_property_value("IsAbstractType")?,
        };
        let assessment = assess_commit_candidates(&fixture.context, &[subject])?;
        assert_eq!(unestablished(&assessment).len(), expected, "{value:?}");
        assert!(!assessment
            .report
            .violations
            .iter()
            .any(|f| f.rule_key.as_deref() == Some(Rule::RequiredPropertyPresence.as_str())));
    }
    // An ordinary absent member needs no usable requiredness when its minimum is Disabled.
    for (token, expected) in [("Enabled", 1), ("Disabled", 0)] {
        let mut fixture = readiness_fixture()?;
        set_activation(&mut fixture, Rule::RequiredPropertyPresence, token)?;
        let subject = fixture.staged_subject("subject")?;
        fixture.node("Title.PropertyType")?.with_property_value("IsValueRequired", "invalid")?;
        let report = assess_commit_candidates(&fixture.context, &[subject])?.report;
        assert_eq!(report.violation_count(), expected, "{report:#?}");
    }
    Ok(())
}

/// Stages a successor of Contract that binds an edited successor of one of its rules.
fn adopt_rule(fixture: &Fixture, rule: Rule, token: &str) -> Result<StagedReference, HolonError> {
    let mut version = fixture.stage_update_of_with(rule.as_str(), |_| Ok(()))?;
    version.with_property_value("ValidationActivation", activation(token))?;
    let mut bindings = HolonCollection::new_transient();
    bindings.add_references(vec![version.into()])?;
    fixture.stage_update_of_with("Contract", |model| {
        replace_relationship(
            model.relationships.as_mut().unwrap(),
            R::ValidationBindings.as_relationship_name(),
            bindings,
        )
    })
}

#[test]
fn an_enforced_key_conflicts_with_a_claimant_that_is_not_enforced() -> Result<(), HolonError> {
    let mut source = readiness_fixture()?;
    set_activation(&mut source, Rule::KeyUniqueness, "Disabled")?;
    let fixture = source.saved_snapshot()?;
    let enforcing = adopt_rule(&fixture, Rule::KeyUniqueness, "Enabled")?;
    let mut exempt = fixture.staged_subject("shared")?;
    exempt.with_property_value("Title", "ready")?;
    let mut enforced = fixture.staged_subject("shared")?;
    enforced.with_property_value("Title", "ready")?;
    enforced.with_descriptor(enforcing.into())?;
    for candidates in [[exempt.clone(), enforced.clone()], [enforced.clone(), exempt.clone()]] {
        let reads = fixture.lineage_lookup_reads();
        validate_commit_candidates(&fixture.context, &candidates)?;
        assert_eq!(fixture.lineage_lookup_reads(), reads + 1);
        assert_eq!(exempt.validation_findings()?, vec![]);
        let findings = enforced.validation_findings()?;
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].kind, Kind::RuleViolation { code: "DS-KEY-006".into() });
    }
    Ok(())
}

#[test]
fn a_key_without_an_enforced_claimant_is_never_looked_up() -> Result<(), HolonError> {
    let fixture = keyed_fixture(&[("Source", "A", None)])?;
    let enforced = fixture.staged_subject("Enforced")?;
    let exempt = fixture.staged_subject("A")?;
    let required = [enforced.temporary_id()].into_iter().collect();
    let claims = crate::assessment::key_evidence::prepare_key_evidence(
        &fixture.context,
        &[enforced.clone(), exempt.clone()],
        &required,
        &mut |_| {},
    )?;
    assert_eq!(fixture.lineage_lookup_reads(), 1);
    assert!(claims.contains_key(&enforced.temporary_id()));
    assert!(!claims.contains_key(&exempt.temporary_id()));
    Ok(())
}

/// Activation belongs to the exact rule, not to how its governor's schema was obtained.
#[test]
fn computed_warm_and_restored_governors_agree_under_mixed_activation() -> Result<(), HolonError> {
    let mut source = readiness_fixture()?;
    set_activation(&mut source, Rule::NoUndescribedProperties, "Disabled")?;
    set_activation(&mut source, Rule::RequiredPropertyPresence, "Disabled")?;
    let computed = source.saved_snapshot()?;
    let restored = source.saved_snapshot()?;
    publish_prepared_governor(&source.saved_snapshot()?, &restored)?;
    let mut reports = Vec::new();
    // The computed snapshot is assessed twice, so its second pass is warm.
    for fixture in [&computed, &computed, &restored] {
        let mut subject = fixture.staged_subject("subject")?;
        subject.with_property_value("Undeclared", "extra")?.with_property_value("Key", 5_i64)?;
        let assessment = assess_commit_candidates(&fixture.context, &[subject])?;
        reports.push((
            assessment
                .report
                .violations
                .iter()
                .map(|f| (f.kind.clone(), f.rule_key.clone(), f.descriptor_identity.clone()))
                .collect::<Vec<_>>(),
            assessment.observations.discovered_rule_keys,
            assessment.observations.dispatched_rule_keys,
        ));
    }
    assert_eq!(reports[0].0.len(), 1, "only the native-kind rule is violated: {:?}", reports[0]);
    assert_eq!(reports[0], reports[1]);
    assert_eq!(reports[0], reports[2]);
    Ok(())
}

/// Preparation demand depends on governors, which may themselves be staged after the
/// declarations they govern.
#[test]
fn candidate_order_changes_neither_findings_nor_demand() -> Result<(), HolonError> {
    let mut fixture = enum_default_fixture()?;
    set_activation(&mut fixture, Rule::DefaultsRequireRequiredProperties, "Disabled")?;
    fixture.node("Extension.ValidationRule")?;
    fixture.link("Extension.ValidationRule", R::DescribedBy, "HolonValidationRule.HolonType")?;
    let staged = |key: &str| match &fixture.nodes[key] {
        HolonReference::Staged(reference) => reference.clone(),
        _ => unreachable!("staged fixture"),
    };
    let mut candidates: Vec<_> = [
        "Contract",
        "MetaEnumValueType.MetaValueType",
        "MetaPropertyType.MetaTypeDescriptor",
        "PreparedEnum",
        "UnusedDefault",
        "Extension.ValidationRule",
    ]
    .into_iter()
    .map(staged)
    .collect();
    for _ in 0..2 {
        let mut claimant = fixture.staged_subject("shared")?;
        claimant
            .with_property_value("Title", BaseValue::EnumValue(MapEnumValue("Member".into())))?;
        candidates.push(claimant);
    }
    let count = candidates.len();
    let orders: [Vec<usize>; 4] = [
        (0..count).collect(),
        (0..count).rev().collect(),
        (0..count).step_by(2).chain((1..count).step_by(2)).collect(),
        (0..count).map(|index| (index * 3 + 5) % count).collect(),
    ];
    type Findings = Vec<Vec<CommitValidationViolation>>;
    let mut expected: Option<(Findings, crate::PreparationMetrics)> = None;
    for order in orders {
        let ordered: Vec<_> = order.iter().map(|index| candidates[*index].clone()).collect();
        let mut metrics = None;
        crate::validate_commit_candidates_with_profile(&fixture.context, &ordered, |event| {
            if let crate::AssessmentEvent::Preparation(prepared) = event {
                metrics = Some(prepared);
            }
        })?;
        let mut findings =
            candidates.iter().map(|c| c.validation_findings()).collect::<Result<Findings, _>>()?;
        for findings in &mut findings {
            findings.sort_by_key(|finding| format!("{finding:?}"));
        }
        let observed = (findings, metrics.expect("preparation metrics"));
        assert_eq!(observed, *expected.get_or_insert_with(|| observed.clone()), "{order:?}");
    }
    let (findings, metrics) = expected.unwrap();
    assert_eq!(metrics.prepared_enum_definitions, 1);
    // Both claimants conflict in every order.
    for claimant in &findings[count - 2..] {
        assert!(claimant
            .iter()
            .any(|f| f.kind == Kind::RuleViolation { code: "DS-KEY-006".into() }));
    }
    Ok(())
}

/// A usable governor that was never prepared must not be read as "no demand".
#[test]
fn a_governor_without_prepared_bindings_is_a_construction_error() -> Result<(), HolonError> {
    let fixture = enum_default_fixture()?;
    let construct = |governor: Option<&str>| {
        DescriptorPackages::construct_with_observer(
            &fixture.context,
            &[],
            &[DeclarationSubject {
                reference: fixture.nodes["PreparedEnum"].clone(),
                governor: governor.map(|key| fixture.nodes[key].clone()),
            }],
            &SchemaWorkset { schemas: Vec::new() },
            fixture.diagnoses(),
            &mut |_| {},
        )
    };
    assert!(matches!(
        construct(Some("MetaEnumValueType.MetaValueType")),
        Err(HolonError::InvalidState(message)) if message.contains("no prepared binding result")
    ));
    // A missing or ambiguous governor binds nothing, and preparation continues.
    assert_eq!(construct(None)?.preparation_metrics().prepared_enum_definitions, 0);
    Ok(())
}
