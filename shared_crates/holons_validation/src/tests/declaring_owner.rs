use core_types::HolonError;
use holons_core::{
    descriptors::{
        compose_key, compose_key_with_owner_view, DeclaringOwnerEvidence, DeclaringOwnerIncomplete,
        KeyComposition, KeyCompositionFailure,
    },
    HolonReference, ReadableHolon, StagedReference, WritableHolon,
};
use type_names::CoreRelationshipTypeName as R;

use super::support::{core_fixture, Fixture};

const VARIANTS: &str = "(EnumValueType.ValueType)-[Variants]->(EnumVariantValueType.ValueType)";
const THEME_ASSIGNMENTS: &str = "ThemeAssignments.Relationship";

fn select_rule(fixture: &mut Fixture, subject: &str, strategy: &str) -> Result<String, HolonError> {
    let strategy_key = format!("{strategy}.KeyRuleType");
    let instance = format!("Example.{strategy}");
    fixture.node("KeyRuleType.HolonType")?;
    fixture.node(&strategy_key)?.with_property_value("TypeName", strategy)?;
    fixture.node(&instance)?;
    fixture.link(&strategy_key, R::Extends, "KeyRuleType.HolonType")?;
    fixture.link(&instance, R::DescribedBy, &strategy_key)?;
    fixture.link(subject, R::InstanceKeyRule, &instance)?;
    Ok(instance)
}

fn relationship(
    fixture: &mut Fixture,
    key: &str,
    name: &str,
    kind: &str,
    source: &str,
    target: &str,
) -> Result<(), HolonError> {
    fixture
        .node(key)?
        .with_property_value("TypeName", name)?
        .with_property_value("DefinesInstanceTypeKind", false)?
        .with_property_value("AllowsDuplicates", false)?
        .with_property_value("IsOrdered", false)?
        .with_property_value("IsDefinitional", true)?
        .with_property_value("MembershipFixedAtFirstCommit", false)?
        .with_property_value("TargetBinding", base_types::MapEnumValue("Version".into()))?;
    fixture.link(key, R::Extends, kind)?;
    fixture.link(key, R::SourceType, source)?;
    fixture.link(key, R::TargetType, target)?;
    Ok(())
}

fn corpus_fixture() -> Result<Fixture, HolonError> {
    let mut fixture = core_fixture()?;
    fixture.complete_versioning(&["VariantContract", "EnumOwnerContract"])?;
    for key in ["VariantContract", "EnumOwnerContract", "ThemeContract", "AssignmentContract"] {
        fixture.node(key)?.with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.link(key, R::Extends, "HolonType.TypeDescriptor")?;
    }
    for property in ["TypeName", "IsAbstractType"] {
        fixture.link(
            "VariantContract",
            R::InstanceProperties,
            &format!("{property}.CoreMetadataProperty"),
        )?;
    }
    select_rule(&mut fixture, "VariantContract", "EnumVariantRule")?;
    let declared = "DeclaredRelationshipType.RelationshipType";
    let inverse = "InverseRelationshipType.RelationshipType";
    fixture.node(declared)?.with_property_value("TypeName", "DeclaredRelationshipType")?;
    fixture.node(inverse)?.with_property_value("TypeName", "InverseRelationshipType")?;
    fixture.link(inverse, R::Extends, "TypeDescriptor")?;
    relationship(
        &mut fixture,
        VARIANTS,
        "Variants",
        declared,
        "EnumOwnerContract",
        "VariantContract",
    )?;
    fixture.link("EnumOwnerContract", R::InstanceRelationships, VARIANTS)?;
    relationship(
        &mut fixture,
        "ImpostorVariants.Relationship",
        "Variants",
        declared,
        "Contract",
        "VariantContract",
    )?;
    fixture.link("Contract", R::InstanceRelationships, "ImpostorVariants.Relationship")?;

    let pair = select_rule(&mut fixture, "AssignmentContract", "RelationshipPairRule")?;
    fixture
        .nodes
        .get_mut(&pair)
        .unwrap()
        .with_property_value("TemplateString", "{0}.{1}.ThemeTokenAssignment")?;
    relationship(
        &mut fixture,
        THEME_ASSIGNMENTS,
        "HasThemeTokenAssignment",
        declared,
        "ThemeContract",
        "AssignmentContract",
    )?;
    relationship(
        &mut fixture,
        "AssignedForTheme.Relationship",
        "AssignedForTheme",
        inverse,
        "AssignmentContract",
        "ThemeContract",
    )?;
    fixture
        .nodes
        .get_mut("AssignedForTheme.Relationship")
        .unwrap()
        .with_property_value("TargetBinding", base_types::MapEnumValue("Lineage".into()))?;
    fixture.link(THEME_ASSIGNMENTS, R::HasInverse, "AssignedForTheme.Relationship")?;
    fixture.link("ThemeContract", R::InstanceRelationships, THEME_ASSIGNMENTS)?;
    relationship(
        &mut fixture,
        "AssignmentToken.Relationship",
        "AssignmentToken",
        declared,
        "AssignmentContract",
        "Contract",
    )?;
    fixture.link("AssignmentContract", R::InstanceRelationships, "AssignmentToken.Relationship")?;
    fixture
        .node("ExactlyOne.CardinalityConstraint")?
        .with_property_value("Minimum", 1_i64)?
        .with_property_value("Maximum", 1_i64)?;
    fixture
        .nodes
        .get_mut("CardinalityConstraint.ConstraintType")
        .unwrap()
        .with_property_value("TypeName", "CardinalityConstraint")?;
    fixture.link(
        "ExactlyOne.CardinalityConstraint",
        R::DescribedBy,
        "CardinalityConstraint.ConstraintType",
    )?;
    fixture.link(
        "AssignmentToken.Relationship",
        R::Constraints,
        "ExactlyOne.CardinalityConstraint",
    )?;
    for name in ["FirstKeyRelationship", "SecondKeyRelationship"] {
        let key = format!("{name}.Relationship");
        relationship(
            &mut fixture,
            &key,
            name,
            declared,
            "RelationshipPairRule.KeyRuleType",
            "TypeDescriptor",
        )?;
        fixture.link(&key, R::Constraints, "ExactlyOne.CardinalityConstraint")?;
        fixture.link("RelationshipPairRule.KeyRuleType", R::InstanceRelationships, &key)?;
    }
    fixture.link(&pair, R::FirstKeyRelationship, "AssignedForTheme.Relationship")?;
    fixture.link(&pair, R::SecondKeyRelationship, "AssignmentToken.Relationship")?;
    for (key, contract) in [
        ("SavedEnum", "EnumOwnerContract"),
        ("SavedVariant", "VariantContract"),
        ("SavedToken", "Contract"),
    ] {
        fixture.node(key)?;
        fixture.link(key, R::DescribedBy, contract)?;
        fixture.link(contract, R::InstanceRelationships, "Predecessor.CoreMetadataRelationship")?;
    }
    fixture.link("SavedEnum", R::Variants, "SavedVariant")?;
    fixture.saved_snapshot()
}

fn candidate(
    fixture: &Fixture,
    key: Option<&str>,
    contract: Option<&str>,
) -> Result<StagedReference, HolonError> {
    let mut subject = fixture.context.mutation().new_holon(key.map(Into::into))?;
    if let Some(contract) = contract {
        subject.with_descriptor(fixture.nodes[contract].clone())?;
    }
    if contract == Some("VariantContract") {
        subject
            .with_property_value("IsAbstractType", false)?
            .with_property_value("TypeName", "Variant")?;
    }
    fixture.context.mutation().stage_new_holon(subject)
}

fn live(fixture: &Fixture) -> Result<Vec<StagedReference>, HolonError> {
    let mut candidates = Vec::new();
    for candidate in fixture.context.staged_references()? {
        if candidate.is_live_validation_candidate()? {
            candidates.push(candidate);
        }
    }
    Ok(candidates)
}

fn compare_views(
    fixture: &Fixture,
    subject: &StagedReference,
    expected: KeyComposition,
) -> Result<DeclaringOwnerEvidence, HolonError> {
    let subject = HolonReference::from(subject);
    assert_eq!(compose_key(&subject)?, expected);
    let assessment = crate::assess_commit_candidates(&fixture.context, &live(fixture)?)?;
    let view = &assessment.observations.declaring_owners;
    assert_eq!(compose_key_with_owner_view(&subject, view)?, expected);
    assert_eq!(view.observations.len(), 1);
    assert_eq!(view.observations[0].subject, subject);
    Ok(view.observations[0].evidence.clone())
}

#[test]
fn enum_owner_reads_final_stored_key_and_tracks_removal_conflict_and_abandonment(
) -> Result<(), HolonError> {
    let fixture = corpus_fixture()?;
    let variant = candidate(&fixture, Some("authored-variant"), Some("VariantContract"))?;
    let missing = KeyComposition::Failed(KeyCompositionFailure::MissingDeclaringOwner);
    assert_eq!(
        compare_views(&fixture, &variant, missing.clone())?,
        DeclaringOwnerEvidence::Missing
    );

    let mut first = candidate(&fixture, Some("initial-enum"), Some("EnumOwnerContract"))?;
    first.add_related_holons_ungoverned(R::Variants, vec![(&variant).into()])?;
    first.with_property_value("Key", "final-enum")?;
    let keyed = KeyComposition::Keyed("final-enum.Variant".into());
    assert!(matches!(
        compare_views(&fixture, &variant, keyed.clone())?,
        DeclaringOwnerEvidence::Found(owner) if owner.owner == (&first).into()
    ));

    let mut second = candidate(&fixture, Some("second-enum"), Some("EnumOwnerContract"))?;
    second.add_related_holons_ungoverned(R::Variants, vec![(&variant).into()])?;
    assert!(matches!(
        compare_views(&fixture, &variant, KeyComposition::Failed(KeyCompositionFailure::AmbiguousDeclaringOwner))?,
        DeclaringOwnerEvidence::Ambiguous { owners } if owners.len() == 2
    ));
    second.abandon_staged_changes(&fixture.context)?;
    compare_views(&fixture, &variant, keyed)?;
    first.remove_related_holons(R::Variants, vec![(&variant).into()])?;
    compare_views(&fixture, &variant, missing.clone())?;

    let mut keyless = candidate(&fixture, None, Some("EnumOwnerContract"))?;
    keyless.add_related_holons_ungoverned(R::Variants, vec![(&variant).into()])?;
    compare_views(
        &fixture,
        &variant,
        KeyComposition::Failed(KeyCompositionFailure::KeylessDeclaringOwner),
    )?;
    keyless.abandon_staged_changes(&fixture.context)?;
    compare_views(&fixture, &variant, missing)?;
    Ok(())
}

#[test]
fn incomplete_cohorts_never_report_a_missing_owner() -> Result<(), HolonError> {
    let fixture = corpus_fixture()?;
    let variant = candidate(&fixture, Some("variant"), Some("VariantContract"))?;
    let owner = candidate(&fixture, Some("potential-enum"), Some("EnumOwnerContract"))?;
    let assessment =
        crate::assess_commit_candidates(&fixture.context, std::slice::from_ref(&variant))?;
    let view = &assessment.observations.declaring_owners;
    let expected = DeclaringOwnerIncomplete::CandidatesOutsideAssessment;
    assert_eq!(
        view.observations[0].evidence,
        DeclaringOwnerEvidence::Unevaluable { reason: expected.clone() }
    );
    assert_eq!(
        compose_key_with_owner_view(&(&variant).into(), view)?,
        KeyComposition::Failed(KeyCompositionFailure::UnevaluableDeclaringOwner {
            reason: expected
        }),
    );
    assert_eq!(
        compose_key(&(&variant).into())?,
        KeyComposition::Failed(KeyCompositionFailure::MissingDeclaringOwner)
    );
    owner.abandon_staged_changes(&fixture.context)?;

    let blocked = candidate(&fixture, Some("blocked"), None)?;
    let reason = DeclaringOwnerIncomplete::CandidateContract { candidate: blocked.temporary_id() };
    compare_views(
        &fixture,
        &variant,
        KeyComposition::Failed(KeyCompositionFailure::UnevaluableDeclaringOwner { reason }),
    )?;
    Ok(())
}

#[test]
fn successor_evidence_tracks_the_live_owner_and_requires_the_exact_variant_version(
) -> Result<(), HolonError> {
    let fixture = corpus_fixture()?;
    let mut variant = fixture.stage_update_of("SavedVariant")?;
    assert_eq!(
        compose_key(&(&variant).into())?,
        KeyComposition::Failed(KeyCompositionFailure::NotPublicationCandidate)
    );
    variant.with_property_value("TypeName", "Successor")?;
    let missing = KeyComposition::Failed(KeyCompositionFailure::MissingDeclaringOwner);
    compare_views(&fixture, &variant, missing.clone())?;

    let mut old = fixture.stage_update_of("SavedEnum")?;
    old.with_property_value("Key", "discarded-enum")?;
    old.add_related_holons_ungoverned(R::Variants, vec![(&variant).into()])?;
    compare_views(&fixture, &variant, KeyComposition::Keyed("discarded-enum.Successor".into()))?;
    old.abandon_staged_changes(&fixture.context)?;

    let mut successor = fixture.stage_update_of("SavedEnum")?;
    successor.with_property_value("Key", "revised-enum")?;
    // The cloned forward occurrence still names the saved variant, a different definition.
    compare_views(&fixture, &variant, missing)?;
    successor.add_related_holons_ungoverned(R::Variants, vec![(&variant).into()])?;
    assert!(matches!(
        compare_views(&fixture, &variant, KeyComposition::Keyed("revised-enum.Successor".into()))?,
        DeclaringOwnerEvidence::Found(owner)
            if owner.owner == (&successor).into()
                && owner.owner_lineage == holons_core::LineageIdentity::Saved(fixture.nodes["SavedEnum"].holon_id()?)
    ));
    Ok(())
}

#[test]
fn theme_pair_prepares_forward_evidence_and_assesses_without_additional_reads(
) -> Result<(), HolonError> {
    use crate::{AssessmentEvent, ValidationCollector};
    use holons_core::core_shared_objects::read_observations::DerivationProbe;
    let fixture = corpus_fixture()?;
    let mut assignment = candidate(&fixture, Some("assignment"), Some("AssignmentContract"))?;
    assignment.add_related_holons_ungoverned(
        "AssignmentToken",
        vec![fixture.nodes["SavedToken"].clone()],
    )?;
    let mut theme = candidate(&fixture, Some("stored-theme"), Some("ThemeContract"))?;
    theme.add_related_holons_ungoverned("HasThemeTokenAssignment", vec![(&assignment).into()])?;
    compare_views(
        &fixture,
        &assignment,
        KeyComposition::Keyed("stored-theme.SavedToken.ThemeTokenAssignment".into()),
    )?;

    let candidates = live(&fixture)?;
    let mut events = Vec::new();
    let assessment = crate::assessment::commit::construct_assessment_with_observer(
        &fixture.context,
        &candidates,
        ValidationCollector::default(),
        Default::default(),
        &mut |event| events.push(event),
    )?;
    for (expected_role, expected_edge) in [
        ("KeyRuleSelection", "EffectiveInstanceKeyRule"),
        ("KeyRuleInstance", "DescribedBy"),
        ("KeyRuleStrategy", "Extends"),
        ("DeclaringOwnerSelector", "FirstKeyRelationship"),
        ("DeclaringOwnerSelector", "SecondKeyRelationship"),
        ("DeclaringOwnerSelector", "HasInverse"),
        ("DeclaringOwnerContract", "EffectiveInstanceRelationships"),
    ] {
        assert!(
            events.iter().any(|event| matches!(event,
                AssessmentEvent::PreparationEdge { role, edge, members, .. }
                    if *role == expected_role && edge == expected_edge && *members > 0
            )),
            "{expected_role}: {expected_edge}"
        );
    }
    let reads = (fixture.backend_node_reads(), fixture.backend_relationship_reads());
    let probe = DerivationProbe::start(true);
    let (_, observations) = assessment.assess(|event| events.push(event))?;
    assert_eq!(reads, (fixture.backend_node_reads(), fixture.backend_relationship_reads()));
    assert!(probe.finish().0.values().all(|count| *count == 0));
    assert!(matches!(
        observations.declaring_owners.observations.as_slice(),
        [entry] if matches!(&entry.evidence, DeclaringOwnerEvidence::Found(owner) if owner.owner == (&theme).into())
    ));
    assert!(events.iter().any(|event| matches!(event, AssessmentEvent::DeclaringOwner(_))));
    Ok(())
}

#[test]
fn inverse_and_inherited_occurrences_supply_no_declaring_owner_evidence() -> Result<(), HolonError>
{
    let fixture = corpus_fixture()?;
    let mut variant = candidate(&fixture, Some("variant"), Some("VariantContract"))?;
    let owner = candidate(&fixture, Some("potential-owner"), Some("EnumOwnerContract"))?;
    variant.add_related_holons_ungoverned("VariantOf", vec![(&owner).into()])?;
    let missing = KeyComposition::Failed(KeyCompositionFailure::MissingDeclaringOwner);
    compare_views(&fixture, &variant, missing.clone())?;

    let mut unrelated = candidate(&fixture, Some("impostor-base"), Some("Contract"))?;
    unrelated.add_related_holons_ungoverned(R::Variants, vec![(&variant).into()])?;
    let mut derived = candidate(&fixture, Some("derived-enum"), Some("EnumOwnerContract"))?;
    derived.add_related_holons_ungoverned(R::Extends, vec![(&unrelated).into()])?;
    compare_views(&fixture, &variant, missing)?;
    Ok(())
}

#[test]
fn commit_indexes_each_target_of_a_shared_declaring_owner() -> Result<(), HolonError> {
    let fixture = corpus_fixture()?;
    let first = candidate(&fixture, Some("first-variant"), Some("VariantContract"))?;
    let mut second = candidate(&fixture, Some("second-variant"), Some("VariantContract"))?;
    second.with_property_value("TypeName", "Second")?;
    let unrelated = candidate(&fixture, Some("unrelated-variant"), Some("VariantContract"))?;
    let mut owner = candidate(&fixture, Some("shared-owner"), Some("EnumOwnerContract"))?;
    owner.add_related_holons_ungoverned(R::Variants, vec![(&first).into(), (&second).into()])?;

    let assessment = crate::assess_commit_candidates(&fixture.context, &live(&fixture)?)?;
    let view = &assessment.observations.declaring_owners;
    assert_eq!(view.observations.len(), 3);
    for (candidate, expected) in [
        (first, KeyComposition::Keyed("shared-owner.Variant".into())),
        (second, KeyComposition::Keyed("shared-owner.Second".into())),
        (unrelated, KeyComposition::Failed(KeyCompositionFailure::MissingDeclaringOwner)),
    ] {
        assert_eq!(compose_key_with_owner_view(&candidate.into(), view)?, expected);
    }
    Ok(())
}
