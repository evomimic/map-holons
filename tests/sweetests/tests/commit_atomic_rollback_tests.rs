//! Proves rollback after provisional node creation and after a forward deletion.

#[allow(dead_code)]
mod execution_steps;
mod fixture_cases {
    pub mod commit_atomic_rollback_fixture;
    pub mod described_instance_helpers;
}
mod persistence_client;

use core_types::{encode_smartlink_tag, CanonicalKey, DeleteSmartLinkOutcome, SmartLinkTagInput};
use execution_steps::dance_test_runner::run_dance_test_case;
use fixture_cases::commit_atomic_rollback_fixture::{
    commit_atomic_rollback_fixture, COMPANION_KEY,
};
use holochain_receptor::holochain_conductor_client::HolochainConductorClient;
use holons_prelude::prelude::*;
use holons_test::harness::helpers::{
    init_runtime_with_initiator, setup_probe_enabled_conductor, SmartLinkTestControl,
};
use holons_test::{
    DanceTestStep, DancesTestCase, MockConductorConfig, ResolveBy, TestExecutionState,
    TestReference,
};
use holons_trust_channel::TrustChannel;
use integrity_core_types::LocalId;
use std::sync::Arc;

async fn run_segment(
    case: &DancesTestCase,
    steps: &[DanceTestStep],
    state: &mut TestExecutionState,
    schema_loaded: &mut bool,
    query_schema_loaded: &mut bool,
) {
    let mut segment = case.clone();
    segment.steps = steps.to_vec();
    run_dance_test_case(segment, state, schema_loaded, query_schema_loaded).await;
}

fn saved_id(state: &TestExecutionState, token: &TestReference) -> LocalId {
    let reference = state
        .resolve_execution_reference(&state.context(), ResolveBy::Expected, token)
        .expect("saved token remains usable");
    assert!(matches!(reference, HolonReference::Smart(_)));
    reference.holon_id().unwrap().local_id().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn verified_abort_rolls_back_nodes_deletions_and_indexes_then_resubmits() {
    let backend = setup_probe_enabled_conductor().await;
    let client = persistence_client::app_client(&backend, "dance_adapter").await;
    let control = SmartLinkTestControl::new(backend.clone());
    check_app_websocket_classification(&backend, &client).await;
    check_global_abort(&client).await;
    let space_id = check_rollback_and_resubmission(&client, &control).await;
    check_final_validation_and_invalid_response(&backend, client, &control, space_id).await;
}

async fn check_app_websocket_classification(
    backend: &MockConductorConfig,
    client: &HolochainConductorClient,
) {
    // An in-flight app websocket loss cannot prove the zome call failed before publication.
    let (interrupted, interrupt) =
        persistence_client::client_with_interrupt(backend, "dance_adapter").await;
    let isolated =
        holons_client::init_client_runtime(Some(Arc::new(TrustChannel::new(interrupted))));
    let uncertain =
        isolated.get_transaction_manager().open_public_transaction(isolated.clone()).unwrap();
    interrupt.store(true, std::sync::atomic::Ordering::Release);
    assert!(matches!(uncertain.commit(), Err(HolonError::PersistenceOutcomeUnknown(_))));
    assert!(!interrupt.load(std::sync::atomic::Ordering::Acquire), "request reached the relay");
    assert!(matches!(uncertain.commit(), Err(HolonError::TransactionNotOpen { .. })));

    // A properly signed request lacking a function grant is demonstrably unexecuted.
    let denied = persistence_client::client_with_grant(
        backend,
        "dance_adapter",
        holochain_client::GrantedFunctions::Listed(Default::default()),
    )
    .await;
    let unopened = holons_client::init_client_runtime(Some(Arc::new(TrustChannel::new(denied))));
    let denied_context =
        unopened.get_transaction_manager().open_public_transaction(unopened.clone()).unwrap();
    assert!(matches!(denied_context.commit(), Err(HolonError::PersistenceNotExecuted(_))));
    assert!(denied_context.is_open());

    for function in ["persistence_malformed_abort_for_test", "persistence_future_abort_for_test"] {
        let mut unrecognized = client.clone();
        unrecognized.zomename = "holons_test_probes".into();
        unrecognized.zomefunction = function.into();
        let transport = Arc::new(TrustChannel::new(Arc::new(unrecognized)));
        let space = holons_client::init_client_runtime(Some(transport));
        let attempt =
            space.get_transaction_manager().open_public_transaction(space.clone()).unwrap();
        assert!(matches!(
            attempt.commit(),
            Err(HolonError::PersistenceOutcomeUnknown(reason)) if reason.contains("MAP_COMMIT_ABORT:")
        ));
        assert!(matches!(attempt.commit(), Err(HolonError::TransactionNotOpen { .. })));
    }
}

async fn check_global_abort(client: &Arc<HolochainConductorClient>) {
    // The guest can abort before it has a failing candidate identity.
    let unanchored =
        holons_client::init_client_runtime(Some(Arc::new(TrustChannel::new(client.clone()))));
    let unanchored_context =
        unanchored.get_transaction_manager().open_public_transaction(unanchored.clone()).unwrap();
    unanchored_context.enable_bootstrap_provisioning();
    let mut invalid_request = holon_dance_builders::build_commit_dance_request().unwrap();
    invalid_request.dance_name = "load_holons".into();
    let response = unanchored_context.initiate_dance(invalid_request).await.unwrap();
    assert!(matches!(response.error, Some(HolonError::CommitAborted { candidate: None, .. })));
    assert!(unanchored_context.is_open());
}

async fn check_rollback_and_resubmission(
    client: &Arc<HolochainConductorClient>,
    control: &SmartLinkTestControl,
) -> HolonId {
    let scenario = commit_atomic_rollback_fixture().unwrap();
    let (runtime, tx_id) = init_runtime_with_initiator(
        &mut DancesTestCase::default(),
        Arc::new(TrustChannel::new(client.clone())),
    )
    .await;
    let mut state = TestExecutionState::new(
        runtime,
        tx_id.clone(),
        scenario.case.test_session_state.get_transient_holons().clone(),
        scenario.case.test_session_state.fixture_head_index().clone(),
    );
    state.activate_transaction(tx_id).unwrap();
    let mut schema = false;
    let mut query = false;
    let case = &scenario.case;
    let first = scenario.first_attempt;
    run_segment(case, &case.steps[..first], &mut state, &mut schema, &mut query).await;
    let book = saved_id(&state, &scenario.book);
    let original = saved_id(&state, &scenario.original);
    let replacement = saved_id(&state, &scenario.replacement);
    let forward = "ReferencesProperty".to_relationship_name();
    let inverse = "ReferencedByBook".to_relationship_name();
    let pair = control.live_links(original.clone(), inverse.clone()).await;
    assert!(pair.iter().any(|link| link.target_id == HolonId::Local(book.clone())));
    let initial_replacement = control.live_links(replacement.clone(), inverse.clone()).await;
    let tag = encode_smartlink_tag(&SmartLinkTagInput {
        target_id: HolonId::Local(replacement.clone()),
        relationship_name: forward.clone(),
        canonical_key: CanonicalKey::new("stale.name.property").unwrap(),
        occurrence_id: None,
        relationship_property_values: PropertyMap::new(),
        target_property_cache_candidates: Vec::new(),
    })
    .unwrap();
    let conflict = control.plant_stale_link(book.clone(), replacement.clone(), tag).await;
    let before = control.live_links(book.clone(), forward.clone()).await;
    let chain_before = control.action_counts().await;

    run_segment(case, &case.steps[first..first + 1], &mut state, &mut schema, &mut query).await;
    assert_eq!(control.action_counts().await, chain_before);
    assert_eq!(control.live_links(book.clone(), forward.clone()).await, before);
    assert_eq!(control.live_links(original.clone(), inverse.clone()).await, pair);
    assert_eq!(control.live_links(replacement.clone(), inverse.clone()).await, initial_replacement);
    let review_id = state.runtime().session().begin_transaction().await.unwrap();
    let review = state.runtime().session().get_transaction(&review_id).unwrap();
    assert!(matches!(
        review.lookup().get_saved_holon_by_key(&COMPANION_KEY.into()),
        Err(HolonError::HolonNotFound(_))
    ));

    assert_eq!(control.delete_link(conflict).await, DeleteSmartLinkOutcome::Deleted);
    run_segment(case, &case.steps[first + 1..], &mut state, &mut schema, &mut query).await;
    let published = control.live_links(book.clone(), forward).await;
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].target_id, HolonId::Local(replacement.clone()));
    assert!(control
        .live_links(original, inverse.clone())
        .await
        .iter()
        .all(|link| link.target_id != HolonId::Local(book.clone())));
    assert_eq!(
        control
            .live_links(replacement, inverse)
            .await
            .iter()
            .filter(|link| link.target_id == HolonId::Local(book.clone()))
            .count(),
        1
    );

    state.context().get_space_holon().unwrap().unwrap().holon_id().unwrap()
}

async fn check_final_validation_and_invalid_response(
    backend: &MockConductorConfig,
    client: Arc<HolochainConductorClient>,
    control: &SmartLinkTestControl,
    space_id: HolonId,
) {
    // The test probe returns Ok from its guest function. Integrity refuses its second
    // node before flush, and there is no MAP error-channel evidence to authorize retry.
    let corrupt_runtime = holons_test::harness::helpers::runtime_for_bootstrapped_space(
        Arc::new(TrustChannel::new(Arc::new(persistence_client::MissingPersistenceResult(client)))),
        space_id.clone(),
    );
    let corrupt_id = corrupt_runtime.session().begin_transaction().await.unwrap();
    let corrupt = corrupt_runtime.session().get_transaction(&corrupt_id).unwrap();
    let original = corrupt.mutation().new_holon(Some("legacy host evidence".into())).unwrap();
    assert!(matches!(corrupt.commit(), Err(HolonError::PersistenceOutcomeUnknown(_))));
    assert_eq!(corrupt.lookup().transient_count().unwrap(), 1);
    assert_eq!(original.key().unwrap(), Some("legacy host evidence".into()));

    let mut probe_client =
        (*persistence_client::app_client(backend, "persistence_final_validation_failure_for_test")
            .await)
            .clone();
    probe_client.zomename = "holons_test_probes".into();
    let unknown_runtime = holons_test::harness::helpers::runtime_for_bootstrapped_space(
        Arc::new(TrustChannel::new(Arc::new(probe_client))),
        space_id,
    );
    let unknown_id = unknown_runtime.session().begin_transaction().await.unwrap();
    let unknown = unknown_runtime.session().get_transaction(&unknown_id).unwrap();
    let evidence = unknown.mutation().new_holon(Some("retained evidence".into())).unwrap();
    let before_validation = control.action_counts().await;
    let failure = unknown.commit().expect_err("Integrity rejects the raw write");
    assert!(
        matches!(failure, HolonError::PersistenceOutcomeUnknown(ref reason)
            if reason.contains("MAP-PVL-1110")),
        "{failure}"
    );
    assert_eq!(control.action_counts().await, before_validation);
    assert!(matches!(unknown.commit(), Err(HolonError::TransactionNotOpen { .. })));
    assert_eq!(evidence.key().unwrap(), Some("retained evidence".into()));
    unknown_runtime.session().dispose_transaction(&unknown_id).await.unwrap();
}
