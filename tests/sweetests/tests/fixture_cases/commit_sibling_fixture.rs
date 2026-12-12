//! Commit preserves exact saved sources across staged updates and independent transactions.

use super::described_instance_helpers::{add_described_instance, saved};
use super::schema_authoring_helpers::{
    descriptor_properties, replace_target, stage_definition, stage_title,
};
use core_types::CommitValidationViolationKind;
use holons_core::core_shared_objects::holon::ValidationState;
use holons_prelude::prelude::*;
use holons_test::harness::helpers::BOOK_DESCRIPTOR_KEY;
use holons_test::{
    DancesTestCase, ExpectedCommitCandidate, ExpectedCommitStatus, ExpectedDisposition,
    ExpectedRejectedHolon, ExpectedValidationFinding, ExpectedValidationSubject, TestCaseInit,
    TestReference,
};

/// An explicitly abandoned candidate is ignored while its replacement is published.
pub fn commit_abandon_and_restage_fixture() -> Result<DancesTestCase, HolonError> {
    let TestCaseInit { mut test_case, fixture_context, mut fixture_holons, .. } = TestCaseInit::new(
        "Commit after abandoning a staged update",
        "The retained abandoned entry leaves the exact source available for a fresh successor",
    );
    test_case.verify_committed_workset = true;
    test_case.add_load_book_person_inverse_test_schema_step(None)?;
    test_case.add_begin_transaction_step(None, None)?;
    let original = add_described_instance(
        &fixture_context,
        &mut test_case,
        &mut fixture_holons,
        "Book.AbandonAndRestage",
        "Title",
        BOOK_DESCRIPTOR_KEY,
    )?;
    test_case.add_commit_step(&mut fixture_holons, ExpectedCommitStatus::Complete, None, None)?;
    test_case.add_begin_transaction_step(None, None)?;
    let staged = test_case.add_stage_new_version_step(
        &mut fixture_holons,
        original.clone(),
        None,
        MapInteger(1),
        None,
        None,
    )?;
    let staged = test_case.add_with_properties_step(
        &mut fixture_holons,
        staged,
        [("Title".to_property_name(), "Abandoned title".to_base_value())].into(),
        None,
        None,
    )?;
    test_case.add_abandon_staged_changes_step(&mut fixture_holons, staged, None, None)?;
    let restaged = test_case.add_stage_new_version_step(
        &mut fixture_holons,
        original,
        None,
        MapInteger(1),
        None,
        None,
    )?;
    let restaged = test_case.add_with_properties_step(
        &mut fixture_holons,
        restaged,
        [("Title".to_property_name(), "Published title".to_base_value())].into(),
        None,
        None,
    )?;
    test_case.add_commit_step_with_dispositions(
        &mut fixture_holons,
        ExpectedCommitStatus::Complete,
        vec![ExpectedCommitCandidate::new(restaged, ExpectedDisposition::NewVersion)],
        None,
        None,
    )?;
    test_case.add_match_saved_content_step()?;
    test_case.finalize(&fixture_context, &fixture_holons)?;
    Ok(test_case)
}

fn rejected_title(title: &TestReference) -> ExpectedRejectedHolon {
    ExpectedRejectedHolon {
        token: title.clone(),
        validation_state: ValidationState::Invalid,
        findings: vec![ExpectedValidationFinding {
            kind: CommitValidationViolationKind::RuleViolation { code: "DS-PROP-003".into() }
                .into(),
            rule_key: Some("NoUndescribedProperties.ValidationRule".into()),
            subject: ExpectedValidationSubject::Holon,
        }],
    }
}

/// Exact references stay exact; an invalid successor rejects independently without
/// blocking its explicit consumer.
pub fn commit_book_title_exact_references_fixture() -> Result<DancesTestCase, HolonError> {
    let TestCaseInit { mut test_case, fixture_context, mut fixture_holons, .. } = TestCaseInit::new(
        "Book v1 and Title v2 exact references",
        "Invalid successors reject independently; explicit references publish only after correction",
    );
    test_case.verify_committed_workset = true;
    let case = &mut test_case;
    let holons = &mut fixture_holons;
    case.add_load_book_person_inverse_test_schema_step(None)?;
    case.add_begin_transaction_step(None, None)?;
    let owner = saved(&fixture_context, case, holons, "BookAuthorInverseSchema")?;
    let title_v1 =
        stage_title(&fixture_context, case, holons, "ExactReferences.Title.PropertyType", &owner)?;
    case.add_commit_step(holons, ExpectedCommitStatus::Complete, None, None)?;
    case.add_begin_transaction_step(None, None)?;
    // Book's authored target is pinned independently of Title's advancing fixture head.
    let pinned_title_v1 =
        saved(&fixture_context, case, holons, "ExactReferences.Title.PropertyType")?;
    let root = saved(&fixture_context, case, holons, "HolonType.TypeDescriptor")?;
    let meta = saved(&fixture_context, case, holons, "MetaHolonType.MetaTypeDescriptor")?;
    let mut properties = descriptor_properties("Book");
    properties.insert("InstanceDeletionAllowed".to_property_name(), true.to_base_value());
    properties.insert("InstanceVersioningAllowed".to_property_name(), true.to_base_value());
    stage_definition(
        &fixture_context,
        case,
        holons,
        "ExactReferences.Book.HolonType",
        properties,
        &[
            ("Extends", &root),
            ("ComponentOf", &owner),
            ("InstanceProperties", &pinned_title_v1),
            ("DescribedBy", &meta),
        ],
    )?;
    case.add_commit_step(holons, ExpectedCommitStatus::Complete, None, None)?;
    case.add_begin_transaction_step(None, None)?;
    let pinned_book_v1 = saved(&fixture_context, case, holons, "ExactReferences.Book.HolonType")?;
    let title_v2 =
        case.add_stage_new_version_step(holons, title_v1, None, MapInteger(1), None, None)?;
    let title_v2 = case.add_with_properties_step(
        holons,
        title_v2,
        [
            ("UndescribedFixtureProperty".to_property_name(), true.to_base_value()),
            ("Description".to_property_name(), "Title successor".to_base_value()),
        ]
        .into(),
        None,
        None,
    )?;
    let unchanged_book = case.add_stage_new_version_step(
        holons,
        pinned_book_v1.clone(),
        None,
        MapInteger(1),
        None,
        None,
    )?;
    case.add_commit_step(holons, ExpectedCommitStatus::Rejected, None, None)?;
    case.add_verify_commit_rejection_step(
        vec![rejected_title(&title_v2)],
        MapInteger(1),
        Some("Only Title v2 rejects; saved Book v1 remains a valid independent candidate".into()),
    )?;

    let book_v2 = replace_target(
        case,
        holons,
        unchanged_book,
        "InstanceProperties",
        &pinned_title_v1,
        &title_v2,
    )?;
    case.add_commit_step(holons, ExpectedCommitStatus::Rejected, None, None)?;
    case.add_verify_commit_rejection_step(
        vec![rejected_title(&title_v2)],
        MapInteger(1),
        Some("Only Title v2 rejects; its explicit Book v2 consumer remains valid".into()),
    )?;
    let title_v2 = case.add_remove_properties_step(
        holons,
        title_v2,
        [("UndescribedFixtureProperty".to_property_name(), true.to_base_value())].into(),
        None,
        None,
    )?;
    case.add_commit_step_with_dispositions(
        holons,
        ExpectedCommitStatus::Complete,
        vec![
            ExpectedCommitCandidate::new(title_v2.clone(), ExpectedDisposition::NewVersion),
            ExpectedCommitCandidate::new(book_v2.clone(), ExpectedDisposition::NewVersion),
        ],
        None,
        None,
    )?;
    test_case.finalize(&fixture_context, &fixture_holons)?;
    Ok(test_case)
}

/// Publishing branches in separate transactions preserves the exact source of each
/// successor.
pub fn commit_branch_across_transactions_fixture() -> Result<DancesTestCase, HolonError> {
    let TestCaseInit { mut test_case, fixture_context, mut fixture_holons, .. } = TestCaseInit::new(
        "Commit branches across transactions",
        "A to B and A to C both commit when staged in separate transactions",
    );
    test_case.verify_committed_workset = true;
    test_case.add_load_book_person_inverse_test_schema_step(None)?;
    test_case.add_begin_transaction_step(None, None)?;
    let original = add_described_instance(
        &fixture_context,
        &mut test_case,
        &mut fixture_holons,
        "Book.BranchSource",
        "Title",
        BOOK_DESCRIPTOR_KEY,
    )?;
    test_case.add_commit_step(&mut fixture_holons, ExpectedCommitStatus::Complete, None, None)?;

    test_case.add_begin_transaction_step(None, None)?;
    let branch_b = test_case.add_stage_new_version_step(
        &mut fixture_holons,
        original.clone(),
        None,
        MapInteger(1),
        None,
        Some("Stage branch B from A".into()),
    )?;
    let branch_b_title: PropertyMap =
        [("Title".to_property_name(), "Branch B title".to_base_value())].into();
    let branch_b = test_case.add_with_properties_step(
        &mut fixture_holons,
        branch_b,
        branch_b_title,
        None,
        None,
    )?;
    test_case.add_commit_step_with_dispositions(
        &mut fixture_holons,
        ExpectedCommitStatus::Complete,
        vec![ExpectedCommitCandidate::new(branch_b.clone(), ExpectedDisposition::NewVersion)],
        None,
        None,
    )?;

    test_case.add_match_saved_content_step()?;

    test_case.add_begin_transaction_step(None, None)?;
    let branch_c = test_case.add_stage_new_version_step(
        &mut fixture_holons,
        original.clone(),
        None,
        MapInteger(1),
        None,
        Some("Stage branch C from A in a later transaction".into()),
    )?;
    let branch_c_title: PropertyMap =
        [("Title".to_property_name(), "Branch C title".to_base_value())].into();
    let branch_c = test_case.add_with_properties_step(
        &mut fixture_holons,
        branch_c,
        branch_c_title,
        None,
        None,
    )?;
    test_case.add_commit_step_with_dispositions(
        &mut fixture_holons,
        ExpectedCommitStatus::Complete,
        vec![ExpectedCommitCandidate::new(branch_c.clone(), ExpectedDisposition::NewVersion)],
        None,
        None,
    )?;
    test_case.add_match_saved_content_step()?;
    test_case.finalize(&fixture_context, &fixture_holons)?;
    Ok(test_case)
}
