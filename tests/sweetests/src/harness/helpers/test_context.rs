use super::create_test_dance_initiator;
use super::descriptor_completion::{assert_descriptor_completion, expected_descriptor_keys};
use super::{setup_probe_enabled_conductor, SmartLinkTestControl};
use crate::{build_core_schema_bootstrap_content_set, init_tracing, DancesTestCase};
use holons_client::ClientHolonService;
use holons_core::core_shared_objects::space_manager::HolonSpaceManager;
use holons_core::core_shared_objects::transactions::{TransactionContext, TxId};
use holons_core::dances::DanceInitiator;
use holons_core::reference_layer::HolonSpaceBehavior;
use holons_core::{HolonServiceApi, ServiceRoutingPolicy};
use holons_prelude::prelude::*;
use holons_trust_channel::TrustChannel;
use map_commands_contract::{
    MapCommand, MapResult, SpaceCommand, TransactionAction, TransactionCommand,
};
use map_commands_runtime::{ExecutionPolicy, Runtime, RuntimeSession};
use std::sync::Arc;
use std::time::Instant;
use tracing::info;

/// Initializes a new fixture context with a fresh `HolonSpaceManager` with parameters:
/// - A default `HolonServiceApi` implementation (`ClientHolonService`).
/// - A space manager configured with guest-specific routing policies.
///
/// # Returns
/// * A `Arc<TransactionContext>` containing the initialized client context.
pub fn init_fixture_context() -> Arc<TransactionContext> {
    // this sets tracing level for both fixture and test client
    // this method is idempotent by design
    init_tracing();

    info!("\n ========== Initializing FIXTURE CONTEXT ============");

    // Step 1: Create the ClientHolonService
    let holon_service: Arc<dyn HolonServiceApi> =
        Arc::new(ClientHolonService::development_default());

    // Step 2: Setup trust channel and Inject DanceInitiator
    // SKIP -- Fixtures cannot initiate dances!

    // Step 3: Create a new `HolonSpaceManager` wrapped in `Arc`
    let space_manager = HolonSpaceManager::new_with_managers(
        None,
        holon_service, // Service for holons
        None,          // No local space holon initially
        ServiceRoutingPolicy::Combined,
    );

    // Step 4: Open the default transaction for this space.
    let transaction_context = space_manager
        .get_transaction_manager()
        .open_public_transaction(Arc::clone(&space_manager))
        .expect("failed to open default fixture transaction");

    transaction_context
}

/// Initializes a `Runtime` with a `RuntimeSession` and begins the first transaction
/// through `Runtime::execute_command(SpaceCommand::BeginTransaction)`.
///
/// Fixture-created transient holons are imported into the initial transaction context.
///
/// # Returns
/// * `(Runtime, TxId)` — the runtime and the first transaction's id.
pub async fn init_test_runtime(test_case: &mut DancesTestCase) -> (Runtime, TxId) {
    init_tracing();
    let initialization_started = Instant::now();
    let initiator = create_test_dance_initiator().await;
    info!(
        elapsed_ms = initialization_started.elapsed().as_millis(),
        "sweettest runtime: dance initiator ready"
    );
    init_runtime_with_initiator(test_case, initiator).await
}

/// Retains the disposable conductor for explicit read-only link-query performance captures.
/// Bootstrap and ordinary Commit execution use the same runtime initialization as other tests.
pub async fn init_commit_performance_runtime(
    test_case: &mut DancesTestCase,
) -> (Runtime, TxId, Arc<super::MockConductorConfig>) {
    init_tracing();
    let backend = super::setup_test_conductor().await;
    let initiator = Arc::new(TrustChannel::new(backend.clone()));
    let (runtime, tx_id) = init_runtime_with_initiator(test_case, initiator).await;
    (runtime, tx_id, backend)
}

/// Boots an isolated probe-enabled runtime; its backend must never join an ordinary suite.
pub async fn init_probe_test_runtime(
    test_case: &mut DancesTestCase,
) -> (Runtime, TxId, SmartLinkTestControl) {
    init_tracing();
    let initialization_started = Instant::now();
    let backend = setup_probe_enabled_conductor().await;
    let initiator = Arc::new(TrustChannel::new(backend.clone()));
    info!(
        elapsed_ms = initialization_started.elapsed().as_millis(),
        "sweettest runtime: dance initiator ready"
    );
    let (runtime, tx_id) = init_runtime_with_initiator(test_case, initiator).await;
    (runtime, tx_id, SmartLinkTestControl::new(backend))
}

/// Opens an independent host Runtime and Session against an already committed Space.
/// Only persisted data and the supplied transport are shared: host caches, transaction
/// managers and descriptor-registry ownership start fresh. This does not provision schemas.
pub fn runtime_for_bootstrapped_space(
    dance_initiator: Arc<dyn DanceInitiator + Send + Sync>,
    space_id: HolonId,
) -> Runtime {
    runtime_with_initiator(dance_initiator, Some(space_id))
}

fn runtime_with_initiator(
    dance_initiator: Arc<dyn DanceInitiator + Send + Sync>,
    space_id: Option<HolonId>,
) -> Runtime {
    let holon_service: Arc<dyn HolonServiceApi> =
        Arc::new(ClientHolonService::development_default());
    let space_manager = HolonSpaceManager::new_with_managers(
        Some(dance_initiator),
        holon_service,
        space_id,
        ServiceRoutingPolicy::Combined,
    );
    let session = Arc::new(RuntimeSession::new(space_manager, None));
    Runtime::new(session)
}

/// Uses the same bootstrap and fixture import path with either conductor configuration.
/// Initialize ordinary bootstrap with a caller-supplied transport for focused boundary tests.
pub async fn init_runtime_with_initiator(
    test_case: &mut DancesTestCase,
    dance_initiator: Arc<dyn DanceInitiator + Send + Sync>,
) -> (Runtime, TxId) {
    init_runtime_with_bootstrap_selection(test_case, dance_initiator, None).await
}

/// Boots the fixture runtime with an explicit selection of Core bootstrap imports.
pub async fn init_runtime_with_bootstrap_content(
    test_case: &mut DancesTestCase,
    dance_initiator: Arc<dyn DanceInitiator + Send + Sync>,
    bootstrap_content_set: core_types::ContentSet,
) -> (Runtime, TxId) {
    init_runtime_with_bootstrap_selection(test_case, dance_initiator, Some(bootstrap_content_set))
        .await
}

async fn init_runtime_with_bootstrap_selection(
    test_case: &mut DancesTestCase,
    dance_initiator: Arc<dyn DanceInitiator + Send + Sync>,
    bootstrap_content_set: Option<core_types::ContentSet>,
) -> (Runtime, TxId) {
    let initialization_started = Instant::now();
    info!("\n ========== Initializing TEST RUNTIME ============");

    let runtime = runtime_with_initiator(dance_initiator, None);

    // Step 4: Bootstrap the first space through the same internal transaction
    // shape Conductora uses. The guest writes and returns local Space as
    // the LocalHolonSpace anchor when this load commits.
    let result = runtime
        .execute_command(
            MapCommand::Space(SpaceCommand::BeginTransaction),
            ExecutionPolicy::default(),
        )
        .await
        .expect("failed to begin bootstrap transaction");
    let bootstrap_tx_id = match result {
        MapResult::TransactionCreated { tx_id } => tx_id,
        other => panic!("expected TransactionCreated, got {:?}", other),
    };
    let bootstrap_context = runtime
        .session()
        .get_transaction(&bootstrap_tx_id)
        .expect("failed to get bootstrap transaction");
    bootstrap_context.enable_bootstrap_provisioning();
    bootstrap_context.stage_bootstrap_space().unwrap();
    let bootstrap_content_started = Instant::now();
    let bootstrap_content_set = bootstrap_content_set.unwrap_or_else(|| {
        build_core_schema_bootstrap_content_set()
            .expect("failed to build Core Schema bootstrap ContentSet")
    });
    let descriptor_keys = expected_descriptor_keys(&bootstrap_content_set);
    info!(
        "[PERF-688] sweettest_bootstrap: input_and_expectation_ms={}",
        bootstrap_content_started.elapsed().as_millis(),
    );
    let bootstrap_load_started = Instant::now();
    let bootstrap_response = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: bootstrap_context.clone(),
                action: TransactionAction::LoadHolons { content_set: bootstrap_content_set },
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("failed to load Core Schema bootstrap bundle");
    let MapResult::Reference(HolonReference::Transient(response)) = bootstrap_response else {
        panic!("bootstrap must return a load response");
    };
    assert_eq!(
        response.property_value(CorePropertyTypeName::LoadCommitStatus).unwrap(),
        Some(BaseValue::StringValue(MapString::from("Complete"))),
        "canonical Core bootstrap must pass semantic validation and persistence; \
         summary: {:?}; loader errors (LoaderHolonKey, ErrorMessage): {:#?}",
        response.property_value(CorePropertyTypeName::DanceSummary),
        // Assertion message arguments are evaluated only on failure. Keep read
        // errors in the diagnostic instead of replacing the bootstrap failure
        // with a second panic while inspecting its response.
        response.related_holons(CoreRelationshipTypeName::HasLoadError).and_then(|collection| {
            let members = collection
                .read()
                .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?
                .get_members()
                .to_vec();
            Ok(members
                .iter()
                .map(|error| {
                    (
                        error.property_value(CorePropertyTypeName::LoaderHolonKey),
                        error.property_value(CorePropertyTypeName::ErrorMessage),
                    )
                })
                .collect::<Vec<_>>())
        })
    );
    info!(
        "[PERF-688] sweettest_bootstrap: guest_load_and_commit_ms={}",
        bootstrap_load_started.elapsed().as_millis(),
    );
    let bootstrap_verification_started = Instant::now();
    assert_descriptor_completion(&bootstrap_context, descriptor_keys);
    info!(
        "[PERF-688] sweettest_bootstrap: post_commit_verification_ms={}",
        bootstrap_verification_started.elapsed().as_millis(),
    );
    runtime
        .session()
        .archive_transaction(&bootstrap_tx_id)
        .expect("failed to archive bootstrap transaction");

    assert!(
        runtime
            .session()
            .space_manager()
            .get_space_holon_id()
            .expect("failed to read local Space anchor")
            .is_some(),
        "Core Schema bootstrap did not inject a LocalHolonSpace anchor"
    );

    // Step 5: Begin the fixture's first ordinary transaction only after the
    // persisted local Space anchor is available.
    let result = runtime
        .execute_command(
            MapCommand::Space(SpaceCommand::BeginTransaction),
            ExecutionPolicy::default(),
        )
        .await
        .expect("failed to begin initial transaction");
    let tx_id = match result {
        MapResult::TransactionCreated { tx_id } => tx_id,
        other => panic!("expected TransactionCreated, got {:?}", other),
    };

    // Step 6: Import transient holons from fixture phase
    let context =
        runtime.session().get_transaction(&tx_id).expect("failed to get initial transaction");
    // Fixture construction happens before runtime startup. Bootstrap consumes
    // transaction 1, so fixture wires must be re-bound into this first
    // ordinary transaction rather than validated against their original id.
    let rebound_transient_holons = test_case
        .test_session_state
        .get_transient_holons()
        .clone()
        .rebind(&context)
        .expect("failed to rebind fixture transient holon wire pool into runtime holon pool");
    context
        .import_transient_holons(rebound_transient_holons)
        .expect("failed to import transient holons into test context");

    info!(
        elapsed_ms = initialization_started.elapsed().as_millis(),
        "sweettest runtime: initialization complete"
    );

    (runtime, tx_id)
}

/// Retains a probe-enabled disposable backend only for explicit read-cost experiments.
pub async fn init_probe_performance_runtime(
    test_case: &mut DancesTestCase,
) -> (Runtime, TxId, Arc<super::MockConductorConfig>) {
    init_tracing();
    let backend = setup_probe_enabled_conductor().await;
    let initiator = Arc::new(TrustChannel::new(backend.clone()));
    let (runtime, tx_id) = init_runtime_with_initiator(test_case, initiator).await;
    (runtime, tx_id, backend)
}
