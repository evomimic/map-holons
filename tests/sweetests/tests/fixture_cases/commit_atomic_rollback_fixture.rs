//! Fixture intent for an aborted replacement and resubmission of the same workset.

#![allow(dead_code)]

use super::described_instance_helpers::add_described_instance;
use holons_prelude::prelude::*;
use holons_test::harness::helpers::BOOK_DESCRIPTOR_KEY;
use holons_test::{
    DancesTestCase, ExpectedCommitCandidate, ExpectedCommitStatus, ExpectedDisposition,
    TestCaseInit, TestReference,
};
use integrity_core_types::HolonErrorKind;

pub const COMPANION_KEY: &str = "Book.AtomicRollback.Companion";

pub struct RollbackScenario {
    pub case: DancesTestCase,
    pub book: TestReference,
    pub original: TestReference,
    pub replacement: TestReference,
    pub update: TestReference,
    pub first_attempt: usize,
}

pub fn commit_atomic_rollback_fixture() -> Result<RollbackScenario, HolonError> {
    let TestCaseInit { mut test_case, fixture_context, mut fixture_holons, .. } = TestCaseInit::new(
        "Commit rollback and resubmission",
        "An interrupted replacement leaves its original pair intact and retains the same work",
    );
    test_case.verify_committed_workset = true;
    test_case.add_load_book_person_inverse_test_schema_step(None)?;
    test_case.add_begin_transaction_step(None, None)?;
    let book = add_described_instance(
        &fixture_context,
        &mut test_case,
        &mut fixture_holons,
        "Book.AtomicRollback",
        "Title",
        BOOK_DESCRIPTOR_KEY,
    )?;
    let mut targets = Vec::new();
    for key in ["Title.PropertyType", "Name.PropertyType"] {
        let key = MapString(key.into());
        let stub = fixture_context.mutation().new_holon(Some(key.clone()))?;
        targets.push(test_case.add_lookup_saved_holon_by_key_step(
            &mut fixture_holons,
            stub,
            key,
            None,
            None,
        )?);
    }
    let original = targets.remove(0);
    let replacement = targets.remove(0);
    let book = test_case.add_add_related_holons_step(
        &mut fixture_holons,
        book,
        "ReferencesProperty".to_relationship_name(),
        vec![original.clone()],
        None,
        None,
    )?;
    test_case.add_commit_step(&mut fixture_holons, ExpectedCommitStatus::Complete, None, None)?;
    let book = fixture_holons.resolve_target_token_to_head(&book)?;

    test_case.add_begin_transaction_step(None, None)?;
    let update = test_case.add_stage_new_version_step(
        &mut fixture_holons,
        book.clone(),
        None,
        MapInteger(1),
        None,
        None,
    )?;
    let update = test_case.add_remove_related_holons_step(
        &mut fixture_holons,
        update,
        "ReferencesProperty".to_relationship_name(),
        vec![original.clone()],
        None,
        None,
    )?;
    let update = test_case.add_add_related_holons_step(
        &mut fixture_holons,
        update,
        "ReferencesProperty".to_relationship_name(),
        vec![replacement.clone()],
        None,
        None,
    )?;
    let companion = add_described_instance(
        &fixture_context,
        &mut test_case,
        &mut fixture_holons,
        COMPANION_KEY,
        "Title",
        BOOK_DESCRIPTOR_KEY,
    )?;
    let first_attempt = test_case.steps.len();
    test_case.add_commit_abort_step(HolonErrorKind::CommitFailure, Some(update.clone()), None)?;
    assert_eq!(fixture_holons.resolve_target_token_to_head(&update)?, update);
    assert_eq!(fixture_holons.resolve_target_token_to_head(&companion)?, companion);
    test_case.add_commit_step_with_dispositions(
        &mut fixture_holons,
        ExpectedCommitStatus::Complete,
        vec![
            ExpectedCommitCandidate::new(update.clone(), ExpectedDisposition::GraphOnly),
            ExpectedCommitCandidate::new(companion, ExpectedDisposition::NewRoot),
        ],
        None,
        None,
    )?;
    test_case.add_match_saved_content_step()?;
    test_case.finalize(&fixture_context, &fixture_holons)?;
    Ok(RollbackScenario { case: test_case, book, original, replacement, update, first_attempt })
}
