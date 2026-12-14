use super::rejection_verification_executor::RejectionObservations;
use core_types::{TemporaryId, ValidationSubjectPath};
use holons_core::core_shared_objects::holon::{StagedState, ValidationState};
use holons_test::{
    classify, disposition_report, match_saved_holons, ExecutionHandle, ExecutionReference,
    ExpectedCommitCarrierFinding, ExpectedCommitStatus, ExpectedDisposition, ExpectedRejectedHolon,
    ExpectedValidationSubject, ObservedCandidate, RejectionVerification, ResolveBy,
    ResolvedCommitCandidate, TestExecutionState, TestReference,
};
use integrity_core_types::HolonErrorKind;
use map_commands_contract::{MapCommand, MapResult, TransactionAction, TransactionCommand};
use std::collections::{HashMap, HashSet};
use tracing::{debug, info, trace};

use holons_prelude::prelude::*;

type RelationshipSnapshot = HashMap<String, HashMap<HolonId, usize>>;
type PersistenceSnapshot = (HashSet<HolonId>, HashMap<HolonId, RelationshipSnapshot>);

/// The persisted nodes and saved relationship endpoints reachable from a rejected
/// workset. A semantic rejection must leave both unchanged, including inverses.
fn persistence_snapshot(
    context: &std::sync::Arc<TransactionContext>,
    candidates: &[&StagedReference],
) -> Result<PersistenceSnapshot, HolonError> {
    let nodes = context
        .lookup()
        .get_all_holons()?
        .get_members()
        .iter()
        .map(|reference| reference.holon_id())
        .collect::<Result<HashSet<_>, _>>()?;
    let mut saved_endpoints = HashMap::new();
    for candidate in candidates {
        if let Some(source) = candidate.versioned_source_id()? {
            let id = HolonId::Local(source);
            saved_endpoints
                .insert(id.clone(), HolonReference::smart_from_id(context.space_read_handle(), id));
        }
        for (_, members) in HolonReference::from(*candidate).all_related_holons()?.iter() {
            let members = members
                .read()
                .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
            for member in members.get_members() {
                if let HolonReference::Smart(saved) = member {
                    saved_endpoints.insert(saved.holon_id(), member.clone());
                }
            }
        }
    }
    let mut relationships = HashMap::new();
    for (id, saved) in saved_endpoints {
        let mut edges = RelationshipSnapshot::new();
        for (name, members) in saved.all_related_holons()?.iter() {
            let mut targets = HashMap::new();
            let members = members
                .read()
                .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
            for member in members.get_members() {
                *targets.entry(member.holon_id()?).or_insert(0) += 1;
            }
            edges.insert(name.to_string(), targets);
        }
        relationships.insert(id, edges);
    }
    Ok((nodes, relationships))
}

/// Pre-attempt observations for a retained Nursery entry, including excluded entries.
struct CommitEntryBaseline {
    reference: StagedReference,
    temporary_id: TemporaryId,
    observation: ObservedCandidate,
}

/// Dispatches a `Commit` command through the Runtime and validates the result.
///
/// Complete binds saved fixture correspondence. Rejected retains staged evidence.
pub async fn execute_commit(
    state: &mut TestExecutionState,
    declarations: Vec<ResolvedCommitCandidate>,
    rejection_verification: RejectionVerification,
    expected_status: ExpectedCommitStatus,
    expected_error: Option<HolonErrorKind>,
    verify_committed_workset: bool,
) {
    let context = state.context();
    let verification_baselines = if verify_committed_workset
        && expected_error.is_none()
        && expected_status != ExpectedCommitStatus::Rejected
    {
        super::commit_verification_executor::capture(state, &declarations).await
    } else {
        vec![]
    };
    state.set_last_commit_response(None);

    // Retain staged handles across the wire round trip, including entries that
    // Commit excludes. This checks workset accounting and outcome replacement
    // without following fixture heads to their newly saved references.
    let staged = context.staged_references().expect("complete Nursery");
    let candidates: Vec<_> = staged
        .iter()
        .filter(|reference| reference.is_live_validation_candidate().unwrap())
        .collect();
    let before_rejection = (expected_status == ExpectedCommitStatus::Rejected
        && matches!(&rejection_verification, RejectionVerification::ExistingPersistenceSnapshot))
    .then(|| persistence_snapshot(&context, &candidates).expect("pre-Commit persisted state"));
    let bounded_observations = match &rejection_verification {
        RejectionVerification::FixtureScoped { subjects, unchanged_relationships } => {
            assert_eq!(expected_status, ExpectedCommitStatus::Rejected);
            assert!(expected_error.is_none() && declarations.is_empty());
            Some(
                RejectionObservations::capture(
                    state,
                    subjects,
                    unchanged_relationships,
                    &candidates,
                )
                .await,
            )
        }
        RejectionVerification::ExistingPersistenceSnapshot => None,
    };
    let excluded: Vec<_> = staged
        .iter()
        .filter(|reference| !reference.is_live_validation_candidate().unwrap())
        .map(|reference| {
            (
                reference,
                reference.validation_state().unwrap(),
                reference.validation_findings().unwrap(),
                reference.is_in_state(&context, StagedState::Abandoned).unwrap(),
            )
        })
        .collect();

    let retained: Vec<_> = staged
        .iter()
        .map(|reference| CommitEntryBaseline {
            reference: reference.clone(),
            temporary_id: reference.temporary_id(),
            observation: ObservedCandidate {
                identity: reference.reference_id_string(),
                key: reference.key().expect("pre-Commit retained entry key"),
                versioned_source_id: reference
                    .versioned_source_id()
                    .expect("pre-Commit retained entry source identity"),
                staged_state: reference
                    .staged_state()
                    .expect("pre-Commit retained entry staged state"),
                saved_holons_id: None,
            },
        })
        .collect();
    let retained_by_id: HashMap<_, _> = retained
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.temporary_id.clone(), index))
        .collect();
    let mut declared_indices = Vec::new();
    if expected_status != ExpectedCommitStatus::Rejected && expected_error.is_none() {
        let mut declared_ids = HashSet::new();
        for declaration in &declarations {
            // Resolve staged tokens while the candidates are still live. Post-dispatch
            // lookup must not depend on accepting committed handles as Staged tokens.
            let reference = state
                .resolve_execution_reference(
                    &context,
                    ResolveBy::Expected,
                    &declaration.staged_token,
                )
                .expect("declared Commit candidate must resolve before dispatch");
            let HolonReference::Staged(reference) = reference else {
                panic!(
                    "declared Commit candidate {} must resolve to a staged handle",
                    declaration.staged_token
                )
            };
            assert_eq!(
                reference.tx_id(),
                context.tx_id(),
                "Commit candidate belongs to the active transaction"
            );
            let temporary_id = reference.temporary_id();
            assert!(
                declared_ids.insert(temporary_id.clone()),
                "Duplicate declared Commit candidate {}",
                reference.reference_id_string()
            );
            let index = *retained_by_id.get(&temporary_id).unwrap_or_else(|| {
                panic!(
                    "Declared Commit candidate {} is absent from the Nursery",
                    reference.reference_id_string()
                )
            });
            declared_indices.push(index);
        }
        let live_ids: HashSet<_> =
            candidates.iter().map(|candidate| candidate.temporary_id()).collect();
        assert_eq!(
            declared_ids, live_ids,
            "Declared Commit candidates must cover the live Pass 1 workset exactly before dispatch"
        );
    }

    // 1. BUILD — transaction commit command
    let command = MapCommand::Transaction(TransactionCommand {
        context: context.clone(),
        action: TransactionAction::Commit,
    });

    // 2. DISPATCH
    let result = state.dispatch_command(command, "commit").await;
    debug!("Commit result: {:?}", &result);

    // 3. VALIDATE
    match result {
        Ok(MapResult::Reference(HolonReference::Transient(commit_response_ref))) => {
            assert!(expected_error.is_none(), "commit succeeded but expected {:?}", expected_error,);

            let actual_status = match commit_response_ref
                .property_value(&CorePropertyTypeName::CommitRequestStatus)
            {
                Ok(Some(PropertyValue::StringValue(MapString(status)))) => status,
                Ok(other) => panic!(
                    "commit: expected string CommitRequestStatus on commit response, got {:?}",
                    other
                ),
                Err(e) => panic!("commit: failed to read CommitRequestStatus: {:?}", e),
            };
            // A status mismatch is the hardest failure in this suite to diagnose: the assertion
            // compares two strings, while the findings that explain the status live on the staged
            // handles and on the response carrier. Report both before asserting. These use
            // `println!` rather than tracing so that no `RUST_LOG` filter can suppress the
            // explanation of a failure.
            if actual_status != expected_status.to_string() {
                println!("---- commit status mismatch: expected {expected_status}, got {actual_status} ----");
                for candidate in &candidates {
                    println!(
                        "candidate {} state={:?} findings={:#?}",
                        candidate.reference_id_string(),
                        candidate.validation_state().unwrap(),
                        candidate.validation_findings().unwrap(),
                    );
                }
                match commit_response_ref
                    .related_holons(CoreRelationshipTypeName::HasValidationFinding)
                {
                    Ok(carriers) => println!(
                        "unattached carrier findings: {:#?}",
                        carriers.read().unwrap().get_members()
                    ),
                    Err(error) => println!("carrier findings unavailable: {error:?}"),
                }
                println!("---- end commit status mismatch ----");
            }
            assert_eq!(
                actual_status,
                expected_status.to_string(),
                "Expected CommitRequestStatus={}, got {}",
                expected_status,
                actual_status
            );
            info!("Success! Commit completed via Runtime dispatch with status {}", actual_status);
            state.set_last_commit_response(Some(commit_response_ref.clone()));
            assert_eq!(
                commit_response_ref.property_value(CorePropertyTypeName::CommitsAttempted).unwrap(),
                Some(BaseValue::IntegerValue(MapInteger(candidates.len() as i64))),
                "only live validation candidates count as attempts"
            );
            for (reference, validation_state, findings, abandoned) in &excluded {
                assert_eq!(reference.validation_state().unwrap(), *validation_state);
                assert_eq!(reference.validation_findings().unwrap(), *findings);
                if *abandoned {
                    assert!(reference.is_in_state(&context, StagedState::Abandoned).unwrap());
                }
            }
            if expected_status != ExpectedCommitStatus::Rejected {
                assert_eq!(
                    commit_response_ref
                        .property_value(CorePropertyTypeName::ValidationViolationCount)
                        .unwrap(),
                    Some(BaseValue::IntegerValue(MapInteger(0)))
                );
                assert_eq!(
                    commit_response_ref
                        .related_holons(CoreRelationshipTypeName::RejectedHolons)
                        .unwrap()
                        .read()
                        .unwrap()
                        .get_count()
                        .0,
                    0
                );
                assert_eq!(
                    commit_response_ref
                        .related_holons(CoreRelationshipTypeName::HasValidationFinding)
                        .unwrap()
                        .read()
                        .unwrap()
                        .get_count()
                        .0,
                    0,
                    "accepted Commit has no unattached findings"
                );
                for candidate in &candidates {
                    assert_eq!(candidate.validation_state().unwrap(), ValidationState::Validated);
                    assert!(
                        candidate.validation_findings().unwrap().is_empty(),
                        "accepted retry clears stale findings"
                    );
                }
            }

            // 4. GET — committed holons from the SavedHolons relationship
            let committed_references = commit_response_ref
                .related_holons(CoreRelationshipTypeName::SavedHolons)
                .expect("Failed to read SavedHolons relationship");

            let committed_refs_guard = committed_references.read().unwrap();
            let commit_count: MapInteger = committed_refs_guard.get_count();
            debug!("Discovered {:?} committed holons", commit_count.0);
            let saved_refs = committed_refs_guard.get_members().to_vec();
            drop(committed_refs_guard);

            if expected_status == ExpectedCommitStatus::Rejected {
                assert_eq!(commit_count.0, 0, "rejection must not save holons");
                assert!(context.is_open(), "rejection must leave the transaction open");
                match &rejection_verification {
                    RejectionVerification::ExistingPersistenceSnapshot => {
                        assert_eq!(
                            Some(
                                persistence_snapshot(&context, &candidates)
                                    .expect("post-Commit persisted state")
                            ),
                            before_rejection,
                            "semantic rejection must not write nodes or SmartLinks"
                        );
                    }
                    RejectionVerification::FixtureScoped { subjects, .. } => {
                        bounded_observations.as_ref().unwrap().verify(state, subjects).await;
                    }
                }
                let rejected = commit_response_ref
                    .related_holons(CoreRelationshipTypeName::RejectedHolons)
                    .expect("RejectedHolons relationship");
                let rejected_count = rejected.read().unwrap().get_count().0;
                let carrier_count = commit_response_ref
                    .related_holons(CoreRelationshipTypeName::HasValidationFinding)
                    .expect("HasValidationFinding relationship")
                    .read()
                    .unwrap()
                    .get_count()
                    .0;
                assert!(
                    rejected_count + carrier_count > 0,
                    "rejection must expose at least one finding"
                );
                return;
            }
            let saved_ids: Vec<_> = saved_refs
                .iter()
                .map(|reference| match reference.holon_id().expect("SavedHolons member identity") {
                    HolonId::Local(id) => id,
                    other => {
                        panic!("SavedHolons member must have a local saved identity, got {other:?}")
                    }
                })
                .collect();
            // Declaration order pairs observations[i] with declarations[i]; the indices
            // returned by match_saved_holons address both arrays in saved-result order.
            let mut observations: Vec<_> = declared_indices
                .iter()
                .map(|index| {
                    let entry = &retained[*index];
                    let mut observed = entry.observation.clone();
                    observed.staged_state =
                        entry.reference.staged_state().expect("post-Commit staged state");
                    observed
                })
                .collect();
            let matched_indices = match_saved_holons(&mut observations, &saved_ids)
                .unwrap_or_else(|report| panic!("{report}"));
            let rows: Vec<_> = declarations
                .iter()
                .zip(&observations)
                .map(|(declaration, observed)| {
                    (
                        observed.identity.clone(),
                        observed.key.clone(),
                        declaration.disposition,
                        classify(observed),
                    )
                })
                .collect();
            if let Some(report) = disposition_report(&rows) {
                panic!("{report}");
            }
            assert_eq!(
                commit_count.0 as usize,
                declarations
                    .iter()
                    .filter(|declaration| declaration.disposition != ExpectedDisposition::NoAction)
                    .count(),
                "SavedHolons matches the declared saved workset"
            );

            // Bind saved results and unchanged sources by exact identity.
            for (reference, index) in saved_refs.into_iter().zip(matched_indices) {
                let token = &declarations[index].result_token;
                let execution_reference = ExecutionReference::from_token_execution(
                    token,
                    ExecutionHandle::from(reference),
                );
                state.record(token, execution_reference).unwrap();
            }
            for (declaration, observed) in declarations.iter().zip(&observations) {
                if declaration.disposition == ExpectedDisposition::NoAction {
                    let token = &declaration.result_token;
                    let source_id = HolonId::Local(
                        observed
                            .versioned_source_id
                            .clone()
                            .expect("classified NoAction candidate has a saved source"),
                    );
                    let reference = match &observed.key {
                        Some(key) => HolonReference::smart_with_key(
                            context.space_read_handle(),
                            source_id,
                            key.clone(),
                        ),
                        None => {
                            HolonReference::smart_from_id(context.space_read_handle(), source_id)
                        }
                    };
                    let execution_reference = ExecutionReference::from_token_execution(
                        token,
                        ExecutionHandle::from(reference),
                    );
                    state.record(token, execution_reference).unwrap();
                }
            }

            if verify_committed_workset {
                super::commit_verification_executor::verify(state, verification_baselines).await;
            }
            trace!("Commit complete: {} holons committed", commit_count.0);
        }
        Err(e) => {
            let actual = HolonErrorKind::from(&e);
            assert_eq!(Some(actual), expected_error, "commit: unexpected error {:?}", e,);
        }
        Ok(other) => panic!("commit: expected Transient reference, got {:?}", other),
    }
}

/// Checks the typed abort independently of successful response dispositions.
pub async fn execute_commit_abort(
    state: &mut TestExecutionState,
    cause: HolonErrorKind,
    candidate: Option<TestReference>,
) {
    let context = state.context();
    let expected_candidate = candidate.map(|token| {
        let HolonReference::Staged(reference) =
            state.resolve_execution_reference(&context, ResolveBy::Expected, &token).unwrap()
        else {
            panic!("Abort candidate must still be staged");
        };
        reference.temporary_id().0.to_string()
    });
    let before = holons_boundary::session_state::SessionStateWire::from_context(&context).unwrap();
    state.set_last_commit_response(None);
    let error = state
        .dispatch_command(
            MapCommand::Transaction(TransactionCommand {
                context: context.clone(),
                action: TransactionAction::Commit,
            }),
            "commit abort",
        )
        .await
        .expect_err("Commit must abort the outer call");
    let HolonError::CommitAborted { error, candidate } = error else {
        panic!("Expected a verified MAP abort, received {error}");
    };
    assert_eq!(HolonErrorKind::from(error.as_ref()), cause);
    assert_eq!(candidate, expected_candidate);
    assert!(context.is_open());
    assert_eq!(
        holons_boundary::session_state::SessionStateWire::from_context(&context).unwrap(),
        before,
        "an aborted call must retain the host pools"
    );
}

/// Checks the response relationship against client-side staged handles and their restored findings.
pub fn execute_verify_commit_rejection(
    state: &TestExecutionState,
    rejected_holons: Vec<ExpectedRejectedHolon>,
    expected_violation_count: MapInteger,
) {
    let context = state.context();
    assert!(context.is_open(), "rejected transaction must remain open");
    let response = state.last_commit_response().expect("a preceding Commit response");
    assert_eq!(
        response.property_value(CorePropertyTypeName::CommitRequestStatus).unwrap(),
        Some(BaseValue::StringValue(MapString::from("Rejected")))
    );
    let actual_violation_count =
        response.property_value(CorePropertyTypeName::ValidationViolationCount).unwrap();
    if actual_violation_count != Some(BaseValue::IntegerValue(expected_violation_count.clone())) {
        // Failure evidence must survive WARN-only test runs and precede count assertions.
        println!(
            "---- commit rejection count mismatch: expected {}, got {:?}; transaction {:?} ----",
            expected_violation_count.0,
            actual_violation_count,
            state.active_tx_id(),
        );
        let rejected = response.related_holons(CoreRelationshipTypeName::RejectedHolons).unwrap();
        let members = rejected.read().unwrap().get_members().to_vec();
        for member in members {
            println!("rejected {} key={:?}", member.reference_id_string(), member.key());
            if let HolonReference::Staged(staged) = member {
                println!("candidate findings: {:#?}", staged.validation_findings());
            }
        }
        let carriers =
            response.related_holons(CoreRelationshipTypeName::HasValidationFinding).unwrap();
        let members = carriers.read().unwrap().get_members().to_vec();
        for carrier in members {
            println!("unattached finding {}:", carrier.reference_id_string());
            for field in [
                "ViolationKind",
                "RuleCode",
                "RuleIdentity",
                "Severity",
                "SubjectKind",
                "HolonIdentity",
                "MemberName",
                "TargetIdentity",
                "DescriptorIdentity",
                "Message",
            ] {
                println!("  {field}: {:?}", carrier.property_value(field));
            }
        }
    }
    assert_eq!(
        actual_violation_count,
        Some(BaseValue::IntegerValue(expected_violation_count.clone()))
    );
    let rejected = response.related_holons(CoreRelationshipTypeName::RejectedHolons).unwrap();
    let members = rejected.read().unwrap().get_members().to_vec();
    let mut finding_count = assert_rejected_holons(state, &members, rejected_holons);
    let carriers = response.related_holons(CoreRelationshipTypeName::HasValidationFinding).unwrap();
    let carrier_members = carriers.read().unwrap().get_members().to_vec();
    for carrier in &carrier_members {
        assert!(matches!(carrier, HolonReference::Transient(_)));
        for field in [
            CorePropertyTypeName::ViolationKind,
            CorePropertyTypeName::Severity,
            CorePropertyTypeName::SubjectKind,
            CorePropertyTypeName::Message,
        ] {
            assert!(
                carrier.property_value(field).unwrap().is_some(),
                "finding carrier is incomplete"
            );
        }
    }
    finding_count += carrier_members.len() as i64;
    assert_eq!(finding_count, expected_violation_count.0);
}

/// Checks both the rejected identities and each staged candidate's finding details.
fn assert_rejected_holons(
    state: &TestExecutionState,
    members: &[HolonReference],
    rejected_holons: Vec<ExpectedRejectedHolon>,
) -> i64 {
    let context = state.context();
    let mut actual_ids: Vec<_> =
        members.iter().map(|reference| reference.reference_id_string()).collect();
    let mut expected_ids = Vec::new();
    let mut finding_count = 0;
    for expected in rejected_holons {
        let reference = state
            .resolve_execution_reference(&context, ResolveBy::Expected, &expected.token)
            .expect("staged token remains resolvable");
        let identity = reference.reference_id_string();
        expected_ids.push(identity.clone());
        let HolonReference::Staged(staged) = reference else {
            panic!("rejected token must remain staged")
        };
        let finding_identity = staged.full_reference_id_string();
        assert!(staged.is_live_validation_candidate().unwrap());
        assert_eq!(staged.validation_state().unwrap(), expected.validation_state);
        let findings = staged.validation_findings().unwrap();
        assert!(!findings.is_empty(), "rejected member must carry findings");
        assert_eq!(findings.len(), expected.findings.len());
        finding_count += findings.len() as i64;
        for (actual, expected) in findings.iter().zip(expected.findings) {
            let subject = match expected.subject {
                ExpectedValidationSubject::Holon => {
                    ValidationSubjectPath::Holon { holon_identity: finding_identity.clone() }
                }
                ExpectedValidationSubject::Property(name) => ValidationSubjectPath::Property {
                    holon_identity: finding_identity.clone(),
                    name,
                },
                ExpectedValidationSubject::Value(property) => ValidationSubjectPath::Value {
                    holon_identity: finding_identity.clone(),
                    property,
                },
                ExpectedValidationSubject::Relationship { name, target } => {
                    let target = state
                        .resolve_execution_reference(&context, ResolveBy::Expected, &target)
                        .expect("relationship finding target remains resolvable");
                    ValidationSubjectPath::Relationship {
                        source_identity: finding_identity.clone(),
                        name,
                        target_identity: target.reference_id_string(),
                    }
                }
                ExpectedValidationSubject::Transaction => ValidationSubjectPath::Transaction,
            };
            let expected_kind = match expected.kind {
                holons_test::ExpectedValidationKind::Exact(kind) => kind,
                holons_test::ExpectedValidationKind::ConstraintViolation {
                    code,
                    constraint,
                    constraint_type,
                    descriptor,
                } => {
                    let resolve = |token: &holons_test::TestReference| {
                        state
                            .resolve_execution_reference(&context, ResolveBy::Expected, token)
                            .expect("constraint provenance remains resolvable")
                    };
                    assert_eq!(
                        actual.descriptor_identity,
                        Some(resolve(&descriptor).reference_id_string())
                    );
                    core_types::CommitValidationViolationKind::ConstraintViolation {
                        code,
                        constraint_identity: resolve(&constraint).reference_id_string(),
                        constraint_type_identity: resolve(&constraint_type).reference_id_string(),
                    }
                }
            };
            assert_eq!(actual.kind, expected_kind);
            assert_eq!(actual.rule_key, expected.rule_key);
            assert_eq!(actual.subject, subject);
        }
    }
    actual_ids.sort();
    expected_ids.sort();
    assert_eq!(
        actual_ids, expected_ids,
        "RejectedHolons must identify exactly the expected staged candidates"
    );
    finding_count
}

/// Reads the transient carrier exactly as a client would after public Commit.
pub fn execute_verify_commit_carrier_finding(
    state: &TestExecutionState,
    expected: ExpectedCommitCarrierFinding,
) {
    let context = state.context();
    let schema = context
        .lookup()
        .get_saved_holon_by_key(&MapString(expected.schema_key.clone()))
        .expect("expected saved Schema");
    assert!(
        context.staged_references().unwrap().iter().all(|candidate| {
            candidate.key().unwrap() != Some(MapString(expected.schema_key.clone()))
        }),
        "aggregate finding must name an unstaged Schema"
    );
    let response = state.last_commit_response().expect("a preceding rejected Commit response");
    assert_eq!(
        response.property_value(CorePropertyTypeName::CommitRequestStatus).unwrap(),
        Some(BaseValue::StringValue(MapString("Rejected".into())))
    );
    let rejected = response
        .related_holons(CoreRelationshipTypeName::RejectedHolons)
        .expect("RejectedHolons relationship");
    let rejected_members = rejected.read().unwrap().get_members().to_vec();
    let staged_count =
        assert_rejected_holons(state, &rejected_members, expected.expected_rejected_holons);
    let carriers = response
        .related_holons(CoreRelationshipTypeName::HasValidationFinding)
        .expect("HasValidationFinding relationship");
    let matches: Vec<_> = carriers
        .read()
        .unwrap()
        .get_members()
        .iter()
        .filter(|carrier| {
            carrier.property_value(CorePropertyTypeName::RuleCode).unwrap()
                == Some(BaseValue::StringValue(MapString(expected.rule_code.clone())))
                && carrier.property_value(CorePropertyTypeName::HolonIdentity).unwrap()
                    == Some(BaseValue::StringValue(MapString(schema.reference_id_string())))
        })
        .cloned()
        .collect();
    assert_eq!(matches.len(), 1, "one carrier must identify the unstaged Schema and rule");
    let carrier = &matches[0];
    let declaring_descriptor = context
        .lookup()
        .get_saved_holon_by_key(&MapString("Schema.HolonType".into()))
        .expect("saved Schema descriptor");
    let declaring_identity = declaring_descriptor.reference_id_string();
    for (field, value) in [
        (CorePropertyTypeName::ViolationKind, "RuleViolation"),
        (CorePropertyTypeName::RuleIdentity, expected.rule_key.as_str()),
        (CorePropertyTypeName::SubjectKind, "Holon"),
        (CorePropertyTypeName::Severity, "Error"),
        (CorePropertyTypeName::DescriptorIdentity, declaring_identity.as_str()),
    ] {
        assert_eq!(
            carrier.property_value(field).unwrap(),
            Some(BaseValue::StringValue(MapString(value.into())))
        );
    }
    let message = carrier.property_value(CorePropertyTypeName::Message).unwrap();
    assert!(
        matches!(message, Some(BaseValue::StringValue(MapString(ref value))) if !value.is_empty())
    );
    assert_eq!(
        response.property_value(CorePropertyTypeName::ValidationViolationCount).unwrap(),
        Some(BaseValue::IntegerValue(MapInteger(
            staged_count + carriers.read().unwrap().get_count().0
        ))),
        "the transaction count includes staged and carrier findings"
    );
}
