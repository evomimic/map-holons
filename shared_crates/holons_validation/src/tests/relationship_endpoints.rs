//! Endpoint declarations of effective relationship members, through public Commit validation.
use core_types::{CommitValidationViolation, CommitValidationViolationKind, HolonError};
use holons_core::{
    core_shared_objects::holon::ValidationState, HolonReference, StagedReference, WritableHolon,
};
use type_names::{CoreRelationshipTypeName as R, CoreValidationRuleName};

use super::{
    enforcement_policy::assert_unbound_reports,
    support::{readiness_fixture, Fixture},
};
use crate::{assess_commit_candidates, validate_commit_candidates};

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
    // Neither a declared nor a navigation-only member turns a failed read into a finding,
    // even when the backend error resembles a cardinality defect.
    for declaration in [R::InstanceRelationships, R::SourceOf] {
        let mut fixture = readiness_fixture()?;
        relationship(&mut fixture, "Unreadable", &["Contract"], &["Contract"])?;
        fixture.link("Contract", declaration, "Unreadable")?;
        let fixture = fixture.saved_snapshot()?;
        let subject = fixture.staged_subject("governed")?;
        subject.replace_validation_outcome(ValidationState::Validated, Vec::new())?;
        let error = HolonError::MissingRequiredRelationship {
            relationship: "SourceType".into(),
            descriptor: "backend".into(),
        };
        fixture.control_saved_relationship_reads(
            "Unreadable",
            R::SourceType,
            Some(error.clone()),
        )?;
        assert_eq!(
            validate_commit_candidates(&fixture.context, std::slice::from_ref(&subject)).err(),
            Some(error)
        );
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
