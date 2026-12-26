use super::support::{readiness_fixture, Fixture};
use crate::{
    assess_commit_candidates,
    assessment::{
        descriptor_package::DescriptorPackages,
        schema_view::SchemaWorkset,
        subjects::{prepare_bindings, BindingRoleMemo},
        support::path,
    },
    dispatch::SubjectLevel,
    policy::{enforcement_policy, EnforcementPolicy::*},
    validate_commit_candidates, ValidationCollector, ValueValidationContext,
};
use core_types::{CommitValidationViolationKind, HolonError};
use holons_core::core_shared_objects::holon::ValidationState;
use holons_core::{
    same_definition, HolonCollection, HolonReference, ReadableHolon, StagedReference, WritableHolon,
};
use type_names::{CoreRelationshipTypeName, CoreValidationRuleName};

#[test]
fn builtins_match_the_obligation_register() {
    use CoreValidationRuleName::*;

    let expected = [
        (AtMostOneDirectParent, AlwaysOn),
        (AbstractPropertyParent, AlwaysOn),
        (AcyclicExtendsLineage, AlwaysOn),
        (ExtendsLineageTerminatesAtTypeDescriptor, AlwaysOn),
        (UniqueTypeDescriptorRoot, AlwaysOn),
        (SchemaDependenciesAcyclic, AlwaysOn),
        (CrossSchemaDependenciesDeclared, Switchable),
        (LocalInstanceKindAnchorDesignation, AlwaysOn),
        (InstanceKindAnchorsAreAbstract, AlwaysOn),
        (TypeDescriptorRootKindException, AlwaysOn),
        (DescribingCategoryCompatibility, AlwaysOn),
        (DescriptorMetaTypeCorrespondence, AlwaysOn),
        (NoInheritedMemberRedeclaration, AlwaysOn),
        (UniqueSemanticMemberNames, AlwaysOn),
        (WellFormedEffectiveMemberDefinitions, AlwaysOn),
        (ContractMemberKindCompatibility, AlwaysOn),
        (InheritedValueConstraintNonRelaxation, AlwaysOn),
        (DefaultsRequireRequiredProperties, Switchable),
        (DefaultValueConformance, Switchable),
        (EnumMemberNamesUnique, Switchable),
        (AbstractMemberMinimumEnforcement, AlwaysOn),
        (UniquePropertyMemberBinding, AlwaysOn),
        (ConcreteDescribingType, Switchable),
        (KeyUniqueness, Switchable),
        (NoUndescribedProperties, Switchable),
        (RequiredPropertyPresence, Switchable),
        (PropertyValueConformance, Switchable),
        (BaseValueKindMatchesString, Switchable),
        (BaseValueKindMatchesInteger, Switchable),
        (BaseValueKindMatchesBoolean, Switchable),
        (BaseValueKindMatchesEnum, Switchable),
        (EnumTokenMembership, Switchable),
        (EnumTokenNonRetroactivity, AlwaysOn),
        (BaseValueKindMatchesBytes, Switchable),
    ];
    assert_eq!(expected.len(), CoreValidationRuleName::all().count());
    for rule in CoreValidationRuleName::all() {
        let (_, policy) = expected.iter().find(|(name, _)| *name == rule).expect(rule.as_str());
        assert_eq!(enforcement_policy(rule), *policy, "{rule:?}");
    }
}

#[test]
fn historical_bindings_prepare_once_only_for_always_on_rules() -> Result<(), HolonError> {
    use CoreValidationRuleName::*;

    let fixture = readiness_fixture()?.saved_snapshot()?;
    let meta = "MetaTypeDescriptor.HolonType";
    let mut bindings = HolonCollection::new_transient();
    let cases = [
        (AtMostOneDirectParent, 1),
        (AbstractMemberMinimumEnforcement, 1),
        (NoUndescribedProperties, 2),
    ];
    for (name, _) in cases {
        let successor = fixture.stage_update_of_with(name.as_str(), |_| Ok(()))?;
        bindings.add_references(vec![successor.into()])?;
    }
    let governor: HolonReference = fixture
        .stage_update_of_with(meta, |model| {
            bindings.add_references(vec![
                fixture.nodes[AtMostOneDirectParent.as_str()].clone(),
                fixture.nodes[AbstractMemberMinimumEnforcement.as_str()].clone(),
            ])?;
            super::support::replace_relationship(
                model.relationships.as_mut().unwrap(),
                CoreRelationshipTypeName::ValidationBindings.as_relationship_name(),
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
    let roles = BindingRoleMemo::prepare(
        &fixture.context,
        &packages.binding_contributions(),
        &fixture.diagnoses(),
    )?;
    let mut collector = ValidationCollector::default();
    let prepared = prepare_bindings(
        &governor,
        SubjectLevel::Holon,
        &ValueValidationContext::new(&fixture.context),
        &roles,
        &path(&governor),
        &mut collector,
        &packages,
    )?;
    assert_eq!(collector.into_report().violation_count(), 0);
    let contributions = packages.effective_bindings(&governor)?;
    for (name, count) in cases {
        let matches = |rule: &HolonReference| rule.key().unwrap().unwrap().0 == name.as_str();
        let versions: Vec<_> =
            contributions.iter().map(|c| &c.member).filter(|r| matches(r)).collect();
        assert_eq!(versions.len(), 2, "{name:?}");
        assert!(!same_definition(versions[0], versions[1])?);
        let rules: Vec<_> = prepared.iter().map(|b| b.rule()).filter(|r| matches(r)).collect();
        assert_eq!(rules.len(), count, "{name:?}");
        for (rule, version) in rules.into_iter().zip(versions) {
            assert!(same_definition(rule, version)?, "{name:?}");
        }
    }
    Ok(())
}

#[test]
fn every_always_on_rule_has_an_implementation_or_guarantee() {
    for rule in CoreValidationRuleName::all() {
        if enforcement_policy(rule) == AlwaysOn {
            assert!(crate::dispatch::registration(rule).implementation.is_some(), "{rule:?}");
        }
    }
}

/// Compare complete reports and require each expected defect to have its own unbound finding.
pub(super) fn assert_unbound_reports(
    fixture: &Fixture,
    candidate: &StagedReference,
    expected: &[(CoreValidationRuleName, &str)],
) -> Result<(), HolonError> {
    let candidates = std::slice::from_ref(candidate);
    let assessment = assess_commit_candidates(&fixture.context, candidates)?;
    let report = validate_commit_candidates(&fixture.context, candidates)?;
    assert_eq!(report, assessment.report);
    for &(rule, expected_code) in expected {
        assert!(!assessment.observations.discovered_rule_keys.contains(rule.as_str()));
        assert!(report.violations.iter().any(|f| {
            f.rule_key.as_deref() == Some(rule.as_str())
                && f.descriptor_identity.is_none()
                && matches!(&f.kind, CommitValidationViolationKind::RuleViolation { code } if code == expected_code)
        }), "missing {expected_code}: {report:#?}");
    }
    Ok(())
}

#[test]
fn unbound_kind_reports_match_commit() -> Result<(), HolonError> {
    use CoreRelationshipTypeName as R;
    use CoreValidationRuleName::*;
    for (designation, parent, rule, code) in [
        (None, "HolonType.TypeDescriptor", LocalInstanceKindAnchorDesignation, "DS-KIND-001"),
        (Some(true), "HolonType.TypeDescriptor", InstanceKindAnchorsAreAbstract, "DS-KIND-002"),
        (Some(false), "TypeDescriptor", TypeDescriptorRootKindException, "DS-KIND-003"),
    ] {
        let mut fixture = readiness_fixture()?;
        fixture.link("Schema.HolonType", R::Extends, "HolonType.TypeDescriptor")?;
        fixture.node("Owner")?;
        fixture.link("Owner", R::DescribedBy, "Schema.HolonType")?;
        let mut descriptor = fixture.context.mutation().new_holon(Some("Incomplete".into()))?;
        if let Some(value) = designation {
            descriptor.with_property_value("DefinesInstanceTypeKind", value)?;
        }
        descriptor.add_related_holons(R::Extends, vec![fixture.nodes[parent].clone()])?;
        descriptor.add_related_holons(R::ComponentOf, vec![fixture.nodes["Owner"].clone()])?;
        let candidate = fixture.context.mutation().stage_new_holon(descriptor)?;
        assert_unbound_reports(&fixture, &candidate, &[(rule, code)])?;
        let findings = candidate.validation_findings()?;
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert_eq!(candidate.validation_state()?, ValidationState::NoDescriptor);
        assert_eq!(findings[0].kind, CommitValidationViolationKind::NoDescriptor);
        assert_eq!(findings[1].rule_key.as_deref(), Some(rule.as_str()));
    }
    Ok(())
}

#[test]
fn unbound_contract_reports_match_commit() -> Result<(), HolonError> {
    use CoreRelationshipTypeName as R;
    use CoreValidationRuleName::*;
    let mut fixture = readiness_fixture()?;
    let HolonReference::Staged(candidate) = fixture.node("Subtype")? else { unreachable!() };
    fixture.link("Subtype", R::Extends, "Contract")?;
    fixture.link("Subtype", R::InstanceProperties, "Title.PropertyType")?;
    fixture
        .node("Alias")?
        .with_property_value("TypeName", "Title")?
        .with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link("Alias", R::Extends, "PropertyType.TypeDescriptor")?;
    fixture.link("Subtype", R::InstanceProperties, "Alias")?;
    fixture.node("WrongKind")?.with_property_value("DefinesInstanceTypeKind", true)?;
    fixture.link("WrongKind", R::Extends, "StringValueType.ValueType")?;
    fixture.link("WrongKind", R::ValueType, "StringValueType.ValueType")?;
    fixture.link("Subtype", R::InstanceProperties, "WrongKind")?;
    assert_unbound_reports(
        &fixture,
        &candidate,
        &[
            (NoInheritedMemberRedeclaration, "DS-CONTRACT-001"),
            (UniqueSemanticMemberNames, "DS-CONTRACT-002"),
            (WellFormedEffectiveMemberDefinitions, "DS-CONTRACT-003"),
            (ContractMemberKindCompatibility, "DS-CONTRACT-004"),
        ],
    )
}

#[test]
fn unbound_collision_report_matches_commit() -> Result<(), HolonError> {
    let fixture =
        super::enum_default_conformance::contract_guard_fixture(0, &[("OtherTitle", "Title")])?;
    let mut candidate = fixture.staged_subject("ambiguous")?;
    candidate.with_property_value("Title", "present")?;
    assert_unbound_reports(
        &fixture,
        &candidate,
        &[(CoreValidationRuleName::UniquePropertyMemberBinding, "DS-BIND-001")],
    )
}

#[test]
fn unbound_cycle_report_matches_commit() -> Result<(), HolonError> {
    let mut fixture = super::schema::cyclic_owner_fixture(0)?;
    fixture.link("OwnerA", CoreRelationshipTypeName::DescribedBy, "Schema.HolonType")?;
    let HolonReference::Staged(component) = &fixture.nodes["StagedComponent"] else {
        unreachable!()
    };
    assert_unbound_reports(
        &fixture,
        component,
        &[(CoreValidationRuleName::SchemaDependenciesAcyclic, "DS-SCHEMA-001")],
    )
}
