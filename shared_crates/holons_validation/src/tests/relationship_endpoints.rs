//! Endpoint declarations of effective relationship members, through public Commit validation.
use core_types::{
    CommitValidationViolation, CommitValidationViolationKind, HolonError, ValidationSubjectPath,
};
use holons_core::{
    core_shared_objects::{
        holon::ValidationState, read_observations::DerivationProbe, WritableRelationship,
    },
    descriptors::{EndpointDefect, PreparedRelationshipEndpoints},
    same_definition, HolonReference, StagedReference, WritableHolon,
};
use type_names::{CoreRelationshipTypeName as R, CoreValidationRuleName};

use super::{
    enforcement_policy::assert_unbound_reports,
    preparation_characterization::publish_prepared_governor,
    support::{emit_descriptor_product_rule, readiness_fixture, without_relationship, Fixture},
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
    assert!(findings[0][0].message.contains("name Peer is claimed by 2 distinct definitions"));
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

/// Adds the endpoint definitions that classification must tell apart.
fn endpoint_definitions(fixture: &mut Fixture) -> Result<(), HolonError> {
    for (key, parents) in [
        ("Concrete", &["HolonType.TypeDescriptor"][..]),
        ("Abstract", &["HolonType.TypeDescriptor"]),
        ("Ordinary", &[]),
        ("Cyclic", &["Cyclic"]),
        ("MultiParent", &["HolonType.TypeDescriptor", "Contract"]),
        ("WronglyTerminated", &["Ordinary"]),
    ] {
        fixture.node(key)?.with_property_value("IsAbstractType", key == "Abstract")?;
        for parent in parents {
            fixture.node(parent)?;
            fixture.link(key, R::Extends, parent)?;
        }
    }
    Ok(())
}

/// Endpoint definitions with the reason expected when one cannot be used.
const ENDPOINT_DEFINITIONS: [(&str, Option<&str>); 7] = [
    ("Concrete", None),
    ("Abstract", None),
    ("TypeDescriptor", None),
    ("Ordinary", Some("it is not a descriptor")),
    ("Cyclic", Some("it repeats")),
    ("MultiParent", Some("has 2 parents")),
    ("WronglyTerminated", Some("it terminates at")),
];

fn prepare_packages(
    fixture: &Fixture,
    roots: &[&str],
) -> Result<(DescriptorPackages, std::collections::BTreeMap<&'static str, usize>), HolonError> {
    let probe = DerivationProbe::start(true);
    let roots: Vec<_> = roots.iter().map(|key| fixture.nodes[*key].clone()).collect();
    let packages = DescriptorPackages::construct(
        &fixture.context,
        &roots,
        &[],
        &SchemaWorkset { schemas: Vec::new() },
    )?;
    Ok((packages, probe.finish().0))
}

#[test]
fn endpoints_must_select_structurally_valid_descriptors() -> Result<(), HolonError> {
    use CoreValidationRuleName::WellFormedEffectiveMemberDefinitions;
    for (endpoint, reason) in ENDPOINT_DEFINITIONS {
        for edge in ["SourceType", "TargetType"] {
            let mut fixture = readiness_fixture()?;
            endpoint_definitions(&mut fixture)?;
            let (source, target) =
                if edge == "SourceType" { (endpoint, "Contract") } else { ("Contract", endpoint) };
            relationship(&mut fixture, "Member", &[source], &[target])?;
            fixture.link("Contract", R::InstanceRelationships, "Member")?;

            // A staged declaring type names the member, the endpoint and the reason.
            fixture.node("Subtype")?;
            fixture.link("Subtype", R::Extends, "Contract")?;
            let candidate = staged(&fixture, "Subtype");
            let expected: &[_] = match reason {
                Some(_) => &[(WellFormedEffectiveMemberDefinitions, "DS-CONTRACT-003")],
                None => &[],
            };
            assert_unbound_reports(&fixture, &candidate, expected)?;
            let findings = candidate.validation_findings()?;
            let findings = findings_for(&findings, WellFormedEffectiveMemberDefinitions);
            assert_eq!(findings.len(), usize::from(reason.is_some()), "{endpoint}: {findings:#?}");
            if let Some(reason) = reason {
                for text in [
                    reason,
                    edge,
                    &fixture.nodes["Member"].reference_id_string(),
                    &fixture.nodes["Contract"].reference_id_string(),
                    &fixture.nodes[endpoint].reference_id_string(),
                ] {
                    assert!(findings[0].message.contains(text), "{text}: {findings:#?}");
                }
            }

            // A saved governor blocks its instances without hiding their own findings.
            let fixture = fixture.saved_snapshot()?;
            // Undeclared content can only be attached before the descriptor that rejects it.
            let mut input = fixture.context.mutation().new_holon(Some("governed".into()))?;
            input.add_related_holons("Undeclared", vec![fixture.nodes["Contract"].clone()])?;
            let mut subject = fixture.context.mutation().stage_new_holon(input)?;
            subject.with_descriptor(fixture.nodes["Contract"].clone())?;
            subject
                .with_property_value("Key", 42_i64)?
                .with_property_value("Undescribed", "value")?;
            let report = validate_commit_candidates(&fixture.context, &[subject.clone()])?;
            assert_eq!(
                report
                    .unattached_findings()?
                    .iter()
                    .filter(|finding| finding.message.contains(SAVED_CONTRACT_DEFECT))
                    .count(),
                usize::from(reason.is_some()),
                "{endpoint}: {report:#?}"
            );
            let findings = subject.validation_findings()?;
            for rule in [
                CoreValidationRuleName::BaseValueKindMatchesString,
                CoreValidationRuleName::RequiredPropertyPresence,
                CoreValidationRuleName::NoUndescribedProperties,
            ] {
                assert_eq!(findings_for(&findings, rule).len(), 1, "{rule:?}: {findings:#?}");
            }
            assert!(
                findings.iter().any(|finding| matches!(&finding.kind,
                    CommitValidationViolationKind::RuleViolation { code } if code == "UndeclaredRelationship")),
                "{findings:#?}"
            );
        }
    }
    Ok(())
}

#[test]
fn endpoint_lineage_is_read_once_and_its_read_failure_is_operational() -> Result<(), HolonError> {
    let mut fixture = readiness_fixture()?;
    endpoint_definitions(&mut fixture)?;
    relationship(&mut fixture, "Member", &["Concrete"], &["Concrete"])?;
    fixture.link("Contract", R::InstanceRelationships, "Member")?;
    for error in [None, Some(HolonError::InvalidState("unreadable endpoint lineage".into()))] {
        let fixture = fixture.saved_snapshot()?;
        fixture.control_saved_relationship_reads("Concrete", R::Extends, error.clone())?;
        let mut subject = fixture.staged_subject("governed")?;
        subject.with_property_value("Title", "valid")?;
        subject.replace_validation_outcome(ValidationState::Validated, Vec::new())?;
        let result = validate_commit_candidates(&fixture.context, &[subject.clone()]);
        assert_eq!(fixture.backend_reads_for_source("Concrete", &R::Extends), 1);
        match error {
            None => assert!(result?.is_accepted()),
            Some(error) => assert_eq!(result.err(), Some(error)),
        }
        assert_eq!(subject.validation_state()?, ValidationState::Validated);
        assert!(subject.validation_findings()?.is_empty());
    }
    Ok(())
}

#[test]
fn classified_endpoints_keep_their_evidence_after_sealing() -> Result<(), HolonError> {
    let mut fixture = readiness_fixture()?;
    endpoint_definitions(&mut fixture)?;
    relationship(&mut fixture, "Absent", &[], &["Concrete"])?;
    relationship(&mut fixture, "Repeated", &["Concrete"], &["Abstract", "Concrete"])?;
    relationship(&mut fixture, "ToOrdinary", &["Concrete"], &["Ordinary"])?;
    relationship(&mut fixture, "ToCyclic", &["Concrete"], &["Cyclic"])?;
    relationship(&mut fixture, "Unprepared", &["Concrete"], &["Concrete"])?;
    for key in ["Absent", "Repeated", "ToOrdinary", "ToCyclic"] {
        fixture.link("Contract", R::InstanceRelationships, key)?;
    }
    let fixture = fixture.saved_snapshot()?;
    let (packages, _) = prepare_packages(&fixture, &["Contract"])?;
    packages.diagnoses.seal();
    let reads = (fixture.backend_node_reads(), fixture.backend_relationship_reads());
    let probe = DerivationProbe::start(true);
    let endpoints = |key: &str| packages.diagnoses.relationship_endpoints(&fixture.nodes[key]);
    let is =
        |reference: &HolonReference, key: &str| same_definition(reference, &fixture.nodes[key]);

    let absent = endpoints("Absent")?;
    assert!(matches!(absent.source.usable(), Err(EndpointDefect::Missing)));
    let target = absent.target.usable().expect("a defective source never hides the target");
    assert!(is(&target.reference, "Concrete")? && is(&target.declared_on, "Absent")?);

    let repeated = endpoints("Repeated")?;
    assert!(repeated.source.usable().is_ok());
    let Err(EndpointDefect::Ambiguous(declarations)) = repeated.target.usable() else { panic!() };
    assert_eq!(declarations.len(), 2);
    assert!(is(&declarations[0].reference, "Abstract")?);
    assert!(is(&declarations[1].reference, "Concrete")?);

    let ordinary = endpoints("ToOrdinary")?;
    let Err(EndpointDefect::NotDescriptor(declaration)) = ordinary.target.usable() else {
        panic!()
    };
    assert!(is(&declaration.reference, "Ordinary")? && is(&declaration.declared_on, "ToOrdinary")?);

    let cyclic = endpoints("ToCyclic")?;
    let Err(EndpointDefect::UnusableLineage(declaration, diagnosis)) = cyclic.target.usable()
    else {
        panic!()
    };
    assert!(is(&declaration.reference, "Cyclic")?);
    assert!(diagnosis.is_untraversable());

    assert!(matches!(endpoints("Unprepared"), Err(HolonError::InvalidState(_))));
    assert_eq!(reads, (fixture.backend_node_reads(), fixture.backend_relationship_reads()));
    assert!(probe.finish().0.values().all(|count| *count == 0));
    Ok(())
}

#[test]
fn classification_adds_one_diagnosis_per_new_distinct_endpoint() -> Result<(), HolonError> {
    // Each case adds declared members beside the fixture's own, and states how many endpoints
    // are classified and how many new endpoint definitions that diagnoses.
    let cases: [(&str, &[(&[&str], &[&str])], usize, usize); 5] = [
        (
            "shared endpoint",
            &[(&["Contract"], &["Concrete"]), (&["Contract"], &["Concrete"])],
            4,
            1,
        ),
        ("distinct endpoints", &[(&["Concrete"], &["Abstract"])], 2, 2),
        ("already diagnosed", &[(&["Contract"], &["Contract"])], 2, 0),
        ("missing and ambiguous", &[(&[], &["Concrete", "Abstract"])], 0, 0),
        ("one ambiguous", &[(&["Concrete", "Concrete"], &["Abstract"])], 1, 1),
    ];
    for (name, members, classified, diagnosed) in cases {
        let mut fixture = readiness_fixture()?;
        endpoint_definitions(&mut fixture)?;
        fixture.node("Subtype")?.with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.link("Subtype", R::Extends, "Contract")?;
        let baseline = prepare_packages(&fixture.saved_snapshot()?, &["Contract"])?.1;
        for (index, (sources, targets)) in members.iter().enumerate() {
            let key = format!("Member{index}");
            relationship(&mut fixture, &key, sources, targets)?;
            fixture.link("Contract", R::InstanceRelationships, &key)?;
        }
        // A second contract inheriting the same members classifies nothing again.
        for roots in [&["Contract"][..], &["Contract", "Subtype"]] {
            let fixture = fixture.saved_snapshot()?;
            let counts = prepare_packages(&fixture, roots)?.1;
            let added = |operation: &str| counts[operation] - baseline[operation];
            assert_eq!(added("endpoint_classifications"), classified, "{name} {roots:?}");
            assert_eq!(
                added("endpoint_diagnosis_reuses"),
                classified - diagnosed,
                "{name} {roots:?}"
            );
            for key in ["Concrete", "Abstract"] {
                let expected = usize::from(match key {
                    "Concrete" => diagnosed == 2 || name == "shared endpoint",
                    _ => diagnosed == 2 || name == "one ambiguous",
                });
                assert_eq!(
                    fixture.backend_reads_for_source(key, &R::Extends),
                    expected,
                    "{name}: {key}"
                );
            }
        }
    }
    Ok(())
}

#[test]
fn only_declared_members_classify_their_endpoints() -> Result<(), HolonError> {
    for declared in [false, true] {
        let mut fixture = readiness_fixture()?;
        endpoint_definitions(&mut fixture)?;
        relationship(&mut fixture, "Indexed", &["Contract"], &["Ordinary"])?;
        fixture.link("Contract", R::SourceOf, "Indexed")?;
        if declared {
            fixture.link("Contract", R::InstanceRelationships, "Indexed")?;
        }
        let mut fixture = fixture.saved_snapshot()?;
        let (names, findings) = assess_governor(
            &mut fixture,
            &[
                CoreValidationRuleName::WellFormedEffectiveMemberDefinitions,
                CoreValidationRuleName::UniqueSemanticMemberNames,
            ],
        )?;
        assert!(names.contains(&"Indexed".to_string()));
        assert_eq!(findings[0].len(), usize::from(declared), "{findings:#?}");
        assert!(findings[1].is_empty());
        for (key, edge) in [("Indexed", R::TargetType), ("Ordinary", R::Extends)] {
            assert_eq!(fixture.backend_reads_for_source(key, &edge), usize::from(declared));
        }
    }
    Ok(())
}

/// Stages a version of `key` whose `edge` selects only `target`.
fn successor(
    fixture: &Fixture,
    key: &str,
    edge: R,
    target: HolonReference,
) -> Result<HolonReference, HolonError> {
    let successor = fixture.stage_update_of_with(key, |model| {
        let relationships = model.relationships.as_ref().unwrap().clone_for_staged()?;
        let mut relationships = without_relationship(&relationships, &edge.as_relationship_name())?;
        relationships
            .add_related_holons_with_keys(edge.as_relationship_name(), vec![(target, None)])?;
        model.relationships = Some(relationships.into());
        Ok(())
    })?;
    Ok(successor.into())
}

#[test]
fn endpoint_facts_belong_to_exact_versions() -> Result<(), HolonError> {
    let mut fixture = readiness_fixture()?;
    endpoint_definitions(&mut fixture)?;
    relationship(&mut fixture, "Member", &["Contract"], &["Concrete"])?;
    let fixture = fixture.saved_snapshot()?;
    // One endpoint type has a usable saved version and an unusable staged one.
    let broken = successor(&fixture, "Concrete", R::Extends, fixture.nodes["Ordinary"].clone())?;
    let retargeted = successor(&fixture, "Member", R::TargetType, broken.clone())?;
    let target = |endpoints: &PreparedRelationshipEndpoints| match endpoints.target.usable() {
        Ok(declaration) => (true, declaration.reference.clone()),
        Err(EndpointDefect::UnusableLineage(declaration, _)) => {
            (false, declaration.reference.clone())
        }
        Err(defect) => panic!("unexpected defect: {defect:?}"),
    };
    // Neither version's facts redirect or overwrite the other's, whichever is prepared first.
    let versions = [
        (&retargeted, false, &broken),
        (&fixture.nodes["Member"], true, &fixture.nodes["Concrete"]),
    ];
    for order in [[0, 1], [1, 0]] {
        let diagnoses = fixture.diagnoses();
        // The second pass reads both versions back from the memo.
        for index in order.into_iter().chain(order) {
            let (member, expected_usable, expected) = versions[index];
            let (usable, reference) = target(diagnoses.relationship_endpoints(member)?.as_ref());
            assert_eq!(usable, expected_usable, "{order:?}");
            assert!(same_definition(&reference, expected)?, "{order:?}");
        }
    }
    Ok(())
}

#[test]
fn endpoint_checks_need_no_backend_reads_after_preparation() -> Result<(), HolonError> {
    let mut fixture = readiness_fixture()?;
    endpoint_definitions(&mut fixture)?;
    relationship(&mut fixture, "Member", &["Concrete"], &["Ordinary"])?;
    fixture.link("Contract", R::InstanceRelationships, "Member")?;
    let fixture_graph = fixture;
    let fixture = fixture_graph.saved_snapshot()?;
    let reads = || (fixture.backend_node_reads(), fixture.backend_relationship_reads());

    // Contract checks run during construction, but only on prepared evidence.
    let (packages, _) = prepare_packages(&fixture, &["Contract"])?;
    let mut products = DescriptorRuleProducts::new(std::sync::Arc::clone(&packages.diagnoses));
    let prepared = reads();
    products.prepare_effective_schema(
        packages.effective_schema(&fixture.nodes["Contract"])?,
        &holons_core::DescriptorKindSemantics::new(&fixture.context),
    )?;
    assert!(products.has_findings());
    assert_eq!(prepared, reads());

    let fixture = fixture_graph.saved_snapshot()?;
    let reads = || (fixture.backend_node_reads(), fixture.backend_relationship_reads());
    let candidates = [fixture.staged_subject("governed")?];
    let mut before = None;
    let report =
        crate::validate_commit_candidates_with_profile(&fixture.context, &candidates, |event| {
            if event == crate::AssessmentEvent::Phase(crate::AssessmentPhase::PackageValidation) {
                before = Some(reads());
            }
        })?;
    assert!(!report.is_accepted());
    assert_eq!(before, Some(reads()));
    Ok(())
}

#[test]
fn cold_warm_and_restored_governors_report_the_same_findings() -> Result<(), HolonError> {
    let mut fixture = readiness_fixture()?;
    endpoint_definitions(&mut fixture)?;
    for (key, sources, targets) in [
        ("Usable", &["Contract"][..], &["Concrete"][..]),
        ("Absent", &["Contract"], &[]),
        ("ToOrdinary", &["Contract"], &["Ordinary"]),
    ] {
        relationship(&mut fixture, key, sources, targets)?;
        fixture.link("Contract", R::InstanceRelationships, key)?;
        fixture.link("Contract", R::SourceOf, key)?;
    }
    relationship(&mut fixture, "NavigationOnly", &["Contract"], &["Ordinary"])?;
    fixture.link("Contract", R::SourceOf, "NavigationOnly")?;
    for usable in [false, true] {
        if usable {
            // The same graph with its two contract defects corrected.
            fixture.link("Absent", R::TargetType, "Concrete")?;
            fixture.ensure_extends("Ordinary", "HolonType.TypeDescriptor")?;
        }
        let mut reports = Vec::new();
        for (index, fixture) in computed_and_restored(&fixture)?.into_iter().enumerate() {
            let mut subject = fixture.staged_subject("governed")?;
            subject
                .with_property_value("Key", 42_i64)?
                .with_property_value("Undescribed", "value")?;
            for state in ["cold", "warm"] {
                let probe = DerivationProbe::start(true);
                let report = assess_commit_candidates(&fixture.context, &[subject.clone()])?.report;
                assert_eq!(
                    probe.finish().0.contains_key("saved_restoration_successes"),
                    index == 1,
                    "{state}"
                );
                // Only the staged subject's temporary identity differs between snapshots.
                let subject_identity = subject.full_reference_id_string();
                let findings: Vec<_> = report
                    .violations
                    .into_iter()
                    .map(|finding| {
                        format!("{finding:?}").replace(&subject_identity, "governed subject")
                    })
                    .collect();
                reports.push(findings);
            }
        }
        // The aggregate contract finding, and the subject's own three.
        assert_eq!(reports[0].len(), if usable { 3 } else { 4 }, "{:#?}", reports[0]);
        for report in &reports[1..] {
            assert_eq!(&reports[0], report);
        }
    }
    Ok(())
}
