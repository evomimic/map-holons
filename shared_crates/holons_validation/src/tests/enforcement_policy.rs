use super::support::readiness_fixture;
use crate::{
    assessment::{
        descriptor_package::DescriptorPackages,
        schema_view::SchemaWorkset,
        subjects::{prepare_bindings, BindingRoleMemo},
        support::path,
    },
    dispatch::SubjectLevel,
    policy::{enforcement_policy, EnforcementPolicy::*},
    ValidationCollector, ValueValidationContext,
};
use core_types::HolonError;
use holons_core::{same_definition, HolonCollection, HolonReference, ReadableHolon};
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
