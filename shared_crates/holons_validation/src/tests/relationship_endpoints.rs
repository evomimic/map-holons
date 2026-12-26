//! Endpoint declarations of effective relationship members, through public Commit validation.
use core_types::{
    CommitValidationViolation, CommitValidationViolationKind, HolonError, ValidationSubjectPath,
};
use holons_core::{
    core_shared_objects::{holon::ValidationState, read_observations::DerivationProbe},
    HolonReference, StagedReference, WritableHolon,
};
use type_names::{CoreRelationshipTypeName as R, CoreValidationRuleName};

use super::{
    enforcement_policy::assert_unbound_reports,
    preparation_characterization::publish_prepared_governor,
    support::{emit_descriptor_product_rule, readiness_fixture, Fixture},
};
use crate::{
    assess_commit_candidates,
    assessment::{descriptor_package::DescriptorPackages, schema_view::SchemaWorkset},
    validate_commit_candidates, DescriptorRuleProducts,
};

const SAVED_CONTRACT_DEFECT: &str =
    "Saved governing contract has invalid effective member definitions";

/// Adds a relationship descriptor with the given endpoint targets, not yet related to a contract.
fn relationship(
    fixture: &mut Fixture,
    key: &str,
    sources: &[&str],
    targets: &[&str],
) -> Result<(), HolonError> {
    fixture.node(key)?.with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link(key, R::Extends, "DeclaredRelationshipType")?;
    for source in sources {
        fixture.link(key, R::SourceType, source)?;
    }
    for target in targets {
        fixture.link(key, R::TargetType, target)?;
    }
    Ok(())
}

/// Every way an endpoint can fail to be singular, with the edge at fault and its target count.
const DEFECTIVE_ENDPOINTS: [(&[&str], &[&str], &str, usize); 6] = [
    (&[], &["Contract"], "SourceType", 0),
    (&["Contract", "HolonType.TypeDescriptor"], &["Contract"], "SourceType", 2),
    (&["Contract", "Contract"], &["Contract"], "SourceType", 2),
    (&["Contract"], &[], "TargetType", 0),
    (&["Contract"], &["Contract", "HolonType.TypeDescriptor"], "TargetType", 2),
    (&["Contract"], &["Contract", "Contract"], "TargetType", 2),
];

/// Declares one member with the endpoints under test beside a sibling of the wrong category.
fn declare_defective_members(
    fixture: &mut Fixture,
    declaring: &str,
    sources: &[&str],
    targets: &[&str],
) -> Result<(), HolonError> {
    relationship(fixture, "Defective", sources, targets)?;
    fixture.link(declaring, R::InstanceRelationships, "Defective")?;
    fixture.node("WrongKind")?.with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link("WrongKind", R::Extends, "StringValueType.ValueType")?;
    fixture.link("WrongKind", R::SourceType, "Contract")?;
    fixture.link("WrongKind", R::TargetType, "Contract")?;
    fixture.link(declaring, R::InstanceRelationships, "WrongKind")
}

fn staged(fixture: &Fixture, key: &str) -> StagedReference {
    let HolonReference::Staged(reference) = fixture.nodes[key].clone() else { unreachable!() };
    reference
}

fn findings_for<'a>(
    findings: &'a [CommitValidationViolation],
    rule: CoreValidationRuleName,
) -> Vec<&'a CommitValidationViolation> {
    findings.iter().filter(|finding| finding.rule_key.as_deref() == Some(rule.as_str())).collect()
}

#[test]
fn staged_contract_reports_endpoint_defects_beside_independent_member_defects(
) -> Result<(), HolonError> {
    use CoreValidationRuleName::*;
    for (sources, targets, edge, count) in DEFECTIVE_ENDPOINTS {
        let mut fixture = readiness_fixture()?;
        fixture.node("Subtype")?;
        fixture.link("Subtype", R::Extends, "Contract")?;
        declare_defective_members(&mut fixture, "Subtype", sources, targets)?;
        let candidate = staged(&fixture, "Subtype");
        assert_unbound_reports(
            &fixture,
            &candidate,
            &[
                (WellFormedEffectiveMemberDefinitions, "DS-CONTRACT-003"),
                (ContractMemberKindCompatibility, "DS-CONTRACT-004"),
            ],
        )?;
        let findings = candidate.validation_findings()?;
        let endpoint = findings_for(&findings, WellFormedEffectiveMemberDefinitions);
        assert_eq!(endpoint.len(), 1, "{findings:#?}");
        assert!(endpoint[0]
            .message
            .contains(&format!("requires exactly one {edge} target; found {count}")));
        // The declared defect is already reported; it is not repeated as a navigation finding.
        assert!(findings_for(&findings, UniqueSemanticMemberNames).is_empty(), "{findings:#?}");
    }
    Ok(())
}

#[test]
fn saved_governor_with_an_endpoint_defect_rejects_once_and_keeps_subject_findings(
) -> Result<(), HolonError> {
    let control: (&[&str], &[&str], &str, usize) = (&["Contract"], &["Contract"], "neither", 1);
    for (sources, targets, edge, count) in std::iter::once(control).chain(DEFECTIVE_ENDPOINTS) {
        let mut fixture = readiness_fixture()?;
        relationship(&mut fixture, "Member", sources, targets)?;
        fixture.link("Contract", R::InstanceRelationships, "Member")?;
        let fixture = fixture.saved_snapshot()?;
        let mut subject = fixture.staged_subject("governed")?;
        subject.with_property_value("Key", 42_i64)?;
        let report = validate_commit_candidates(&fixture.context, &[subject.clone()])?;
        let unattached = report.unattached_findings()?;
        // The endpoint is the governor's only possible defect.
        assert_eq!(
            unattached.iter().filter(|f| f.message.contains(SAVED_CONTRACT_DEFECT)).count(),
            usize::from(count != 1),
            "{edge} {count}: {report:#?}"
        );
        assert_eq!(subject.validation_state()?, ValidationState::Invalid);
        let findings = subject.validation_findings()?;
        for rule in [
            CoreValidationRuleName::BaseValueKindMatchesString,
            CoreValidationRuleName::RequiredPropertyPresence,
        ] {
            assert_eq!(findings_for(&findings, rule).len(), 1, "{rule:?}: {findings:#?}");
        }
    }
    Ok(())
}

#[test]
fn endpoint_read_failure_aborts_without_changing_prior_outcomes() -> Result<(), HolonError> {
    // A failed read never becomes a finding, even when it resembles a cardinality defect.
    // Inverse evidence settles navigation without reading the member's own declaration.
    for (declaration, source, edge, required) in [
        (R::InstanceRelationships, "Unreadable", R::SourceType, true),
        (R::InstanceRelationships, "Unreadable", R::TargetType, true),
        (R::SourceOf, "Contract", R::SourceOf, true),
        (R::SourceOf, "Unreadable", R::SourceType, false),
    ] {
        let mut fixture = readiness_fixture()?;
        relationship(&mut fixture, "Unreadable", &["Contract"], &["Contract"])?;
        fixture.link("Contract", declaration, "Unreadable")?;
        let fixture = fixture.saved_snapshot()?;
        let mut subject = fixture.staged_subject("governed")?;
        subject.with_property_value("Title", "valid")?;
        subject.replace_validation_outcome(ValidationState::Validated, Vec::new())?;
        let error = HolonError::MissingRequiredRelationship {
            relationship: "SourceType".into(),
            descriptor: "backend".into(),
        };
        fixture.control_saved_relationship_reads(source, edge.clone(), Some(error.clone()))?;
        let result = validate_commit_candidates(&fixture.context, std::slice::from_ref(&subject));
        if required {
            assert_eq!(result.err(), Some(error));
        } else {
            assert!(result?.is_accepted());
            assert_eq!(fixture.backend_reads_for_source(source, &edge), 0);
        }
        assert_eq!(subject.validation_state()?, ValidationState::Validated);
        assert!(subject.validation_findings()?.is_empty());
    }
    Ok(())
}

#[test]
fn undetermined_navigation_only_member_blocks_without_an_endpoint_finding() -> Result<(), HolonError>
{
    use CoreValidationRuleName::*;
    for sources in [&[][..], &["Contract", "Contract"][..]] {
        let mut fixture = readiness_fixture()?;
        fixture.node("Subtype")?;
        fixture.link("Subtype", R::Extends, "Contract")?;
        relationship(&mut fixture, "Indexed", sources, &["Contract"])?;
        fixture.link("Contract", R::SourceOf, "Indexed")?;
        let candidate = staged(&fixture, "Subtype");
        let report = assess_commit_candidates(&fixture.context, &[candidate.clone()])?.report;
        assert!(!report.is_accepted());
        assert!(
            findings_for(&report.violations, WellFormedEffectiveMemberDefinitions).is_empty(),
            "{report:#?}"
        );
        let blocked = findings_for(&report.violations, UniqueSemanticMemberNames);
        assert_eq!(blocked.len(), 1, "{report:#?}");
        assert_eq!(blocked[0].kind, CommitValidationViolationKind::UnresolvedLocalDependency);
        assert!(blocked[0].message.contains(&format!("found {}", sources.len())));

        // Declaring the same relationship makes its endpoint part of the contract.
        fixture.link("Subtype", R::InstanceRelationships, "Indexed")?;
        let report = assess_commit_candidates(&fixture.context, &[candidate])?.report;
        assert_eq!(
            findings_for(&report.violations, WellFormedEffectiveMemberDefinitions).len(),
            1,
            "{report:#?}"
        );
        assert!(findings_for(&report.violations, UniqueSemanticMemberNames).is_empty());
    }
    Ok(())
}

/// Navigable names and contract findings of the saved `Contract` governor.
fn assess_governor(
    fixture: &mut Fixture,
    rules: &[CoreValidationRuleName],
) -> Result<(Vec<String>, Vec<Vec<CommitValidationViolation>>), HolonError> {
    let governor = fixture.nodes["Contract"].clone();
    let packages = DescriptorPackages::construct(
        &fixture.context,
        std::slice::from_ref(&governor),
        &[],
        &SchemaWorkset { schemas: Vec::new() },
    )?;
    let schema = packages.effective_schema(&governor)?;
    let vocabulary = schema.relationship_vocabulary()?;
    assert!(vocabulary.undetermined.is_empty());
    let mut names: Vec<_> = vocabulary.index.entries.keys().map(ToString::to_string).collect();
    names.sort();
    let mut products = DescriptorRuleProducts::new(std::sync::Arc::clone(&packages.diagnoses));
    products.prepare_effective_schema(
        schema,
        &holons_core::DescriptorKindSemantics::new(&fixture.context),
    )?;
    let findings = rules
        .iter()
        .map(|rule| emit_descriptor_product_rule(fixture, *rule, &products, &governor))
        .collect::<Result<_, _>>()?;
    Ok((names, findings))
}

/// Saves one graph twice: with a computed governor, and with its product already published.
fn computed_and_restored(fixture: &Fixture) -> Result<[Fixture; 2], HolonError> {
    let restored = fixture.saved_snapshot()?;
    publish_prepared_governor(&fixture.saved_snapshot()?, &restored)?;
    Ok([fixture.saved_snapshot()?, restored])
}

#[test]
fn inverse_navigation_evidence_never_satisfies_a_declared_source() -> Result<(), HolonError> {
    for sources in [&[][..], &["Contract", "HolonType.TypeDescriptor"][..]] {
        let mut fixture = readiness_fixture()?;
        relationship(&mut fixture, "Listed", sources, &["Contract"])?;
        fixture.link("Contract", R::InstanceRelationships, "Listed")?;
        fixture.link("Contract", R::SourceOf, "Listed")?;
        for mut fixture in computed_and_restored(&fixture)? {
            let (names, findings) = assess_governor(
                &mut fixture,
                &[CoreValidationRuleName::WellFormedEffectiveMemberDefinitions],
            )?;
            assert!(names.contains(&"Listed".to_string()), "SourceOf settles navigation");
            assert_eq!(findings[0].len(), 1, "{findings:#?}");
            assert!(findings[0][0]
                .message
                .contains(&format!("exactly one SourceType target; found {}", sources.len())));
        }
    }
    Ok(())
}

#[test]
fn saved_navigation_only_defects_are_equal_for_computed_and_restored_governors(
) -> Result<(), HolonError> {
    use CoreValidationRuleName::*;
    let mut fixture = readiness_fixture()?;
    for key in ["PeerOne", "PeerTwo", "Unnamed"] {
        relationship(&mut fixture, key, &["Contract"], &["Contract"])?;
        fixture.link("Contract", R::SourceOf, key)?;
        let name = if key == "Unnamed" { "" } else { "Peer" };
        fixture.node(key)?.with_property_value("TypeName", name)?;
    }
    fixture.node("WrongKind")?.with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link("WrongKind", R::Extends, "StringValueType.ValueType")?;
    fixture.link("WrongKind", R::SourceType, "Contract")?;
    fixture.link("Contract", R::SourceOf, "WrongKind")?;
    let mut results = Vec::new();
    for mut fixture in computed_and_restored(&fixture)? {
        results.push(assess_governor(
            &mut fixture,
            &[
                UniqueSemanticMemberNames,
                WellFormedEffectiveMemberDefinitions,
                ContractMemberKindCompatibility,
            ],
        )?);
        for key in ["PeerOne", "PeerTwo", "Unnamed", "WrongKind"] {
            assert_eq!(fixture.backend_reads_for_source(key, &R::SourceType), 0, "{key}");
        }
    }
    let (_, findings) = &results[0];
    assert!(findings[0][0].message.contains("name Peer has 2 declaration occurrences"));
    assert!(findings[1][0].message.contains("requires a non-empty string TypeName"));
    assert!(findings[2][0].message.contains("no declared/inverse relationship category"));
    assert!(findings.iter().all(|findings| findings.len() == 1), "{findings:#?}");
    assert_eq!(results[0], results[1]);
    Ok(())
}

/// Stages a relationship naming the saved `Contract` as its source. Its name collides with an
/// established member, so a finding would appear if it were navigable from `Contract`.
fn stage_pending_relationship(fixture: &Fixture) -> Result<StagedReference, HolonError> {
    let pending = fixture.context.mutation().new_holon(Some("Pending".into()))?;
    let mut pending = fixture.context.mutation().stage_new_holon(pending)?;
    pending
        .with_property_value("TypeName", "DescribedBy")?
        .with_property_value("IsAbstractType", false)?
        .with_property_value("DefinesInstanceTypeKind", false)?;
    for (edge, target) in [
        (R::Extends, "DeclaredRelationshipType"),
        (R::SourceType, "Contract"),
        (R::TargetType, "Contract"),
    ] {
        pending.add_related_holons(edge, vec![fixture.nodes[target].clone()])?;
    }
    Ok(pending)
}

/// Characterizes current behavior rather than a design guarantee: a saved type's navigation
/// comes from its stored index, so a pending relationship naming it as source is absent.
#[test]
fn pending_source_relationship_is_absent_from_saved_navigation() -> Result<(), HolonError> {
    let mut results = Vec::new();
    for mut fixture in computed_and_restored(&readiness_fixture()?)? {
        stage_pending_relationship(&fixture)?;
        results.push(assess_governor(
            &mut fixture,
            &[CoreValidationRuleName::UniqueSemanticMemberNames],
        )?);
    }
    assert_eq!(results[0], (vec!["DescribedBy".to_string()], vec![Vec::new()]));
    assert_eq!(results[0], results[1]);
    Ok(())
}

/// The same characterization when the pending relationship and an instance governed by its
/// source type are assessed in one Commit.
#[test]
fn pending_source_relationship_does_not_affect_a_co_committed_instance() -> Result<(), HolonError> {
    let mut results = Vec::new();
    for fixture in computed_and_restored(&readiness_fixture()?)? {
        let pending = stage_pending_relationship(&fixture)?;
        let mut subject = fixture.staged_subject("governed")?;
        subject.with_property_value("Title", "valid")?;
        let probe = DerivationProbe::start(true);
        let report =
            assess_commit_candidates(&fixture.context, &[pending.clone(), subject.clone()])?.report;
        let restored = probe.finish().0.contains_key("saved_restoration_successes");
        let pending_identity = pending.full_reference_id_string();
        // Only the pending descriptor's own missing describer and owner may be reported.
        let findings: Vec<_> = report
            .violations
            .iter()
            .map(|finding| {
                assert!(
                    matches!(&finding.subject, ValidationSubjectPath::Holon { holon_identity }
                        if holon_identity == &pending_identity),
                    "{finding:#?}"
                );
                (finding.kind.clone(), finding.rule_key.clone())
            })
            .collect();
        assert!(!findings.is_empty());
        results.push((restored, findings));
    }
    let [(false, computed), (true, restored)] = results.as_slice() else {
        panic!("one computed and one restored governor: {results:#?}")
    };
    assert_eq!(computed, restored);
    Ok(())
}

#[test]
fn authored_source_is_resolved_once_across_consumers_contracts_and_candidates(
) -> Result<(), HolonError> {
    let mut fixture = readiness_fixture()?;
    relationship(&mut fixture, "Shared", &["Contract"], &["Contract"])?;
    fixture.link("Contract", R::InstanceRelationships, "Shared")?;
    fixture.link("HolonType.TypeDescriptor", R::SourceOf, "DescribedBy.Relationship")?;
    fixture.node("Subtype")?.with_property_value("InstanceVersioningAllowed", true)?;
    fixture.node("Subtype")?.with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link("Subtype", R::Extends, "Contract")?;
    let fixture = fixture.saved_snapshot()?;
    // Without caching, any repeated request is also a second backend read. Shared's source is
    // first requested by navigation; the others are first requested as structural endpoints.
    let endpoints = ["Shared", "DescribedBy.Relationship"]
        .into_iter()
        .flat_map(|key| [(key, R::SourceType), (key, R::TargetType)]);
    for (key, edge) in endpoints.clone() {
        fixture.control_saved_relationship_reads(key, edge, None)?;
    }
    let mut candidates = Vec::new();
    for (index, governor) in ["Contract", "Subtype", "Contract", "Subtype"].iter().enumerate() {
        let key = format!("governed-{index}");
        let input = fixture.context.mutation().new_holon(Some(key.into()))?;
        let mut subject = fixture.context.mutation().stage_new_holon(input)?;
        subject.with_property_value("Title", "valid")?;
        subject.add_related_holons(R::DescribedBy, vec![fixture.nodes[*governor].clone()])?;
        candidates.push(subject);
    }
    let probe = DerivationProbe::start(true);
    let report = validate_commit_candidates(&fixture.context, &candidates)?;
    let counts = probe.finish().0;
    assert!(report.is_accepted(), "{report:#?}");
    for (key, edge) in endpoints {
        assert_eq!(fixture.backend_reads_for_source(key, &edge), 1, "{key} {edge:?}");
    }
    // Shared's source is resolved for navigation, then reused by the second contract's
    // navigation and by the structural request. The other three endpoints are structural.
    assert_eq!(counts.get("navigation_endpoint_resolutions"), Some(&1));
    assert_eq!(counts.get("structural_endpoint_resolutions"), Some(&3));
    assert_eq!(counts.get("endpoint_declaration_reuses"), Some(&2));
    Ok(())
}
