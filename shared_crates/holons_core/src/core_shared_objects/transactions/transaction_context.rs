//! Transaction-scoped execution context shell for staging and transient pools.

use std::{
    fmt,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc,
    },
};

use crate::core_shared_objects::transient_holon_manager::ToHolonCloneModel;
use crate::core_shared_objects::transient_manager_access_internal::TransientManagerAccessInternal;
use crate::reference_layer::{ReadableHolon, StagedReference};
use base_types::BaseValue;
use core_types::{HolonError, HolonId};
use type_names::CorePropertyTypeName;

use super::{
    DanceInitiator, DanceRequest, DanceResponse, Holon, HolonCloneModel, HolonPool, HolonReference,
    HolonServiceApi, HolonSpaceBehavior, HolonSpaceManager, HolonStagingBehavior,
    HostCommitExecutionGuard, LookupFacade, MutationFacade, Nursery, NurseryAccess,
    NurseryAccessInternal, SmartReference, TransactionContextHandle, TransactionLifecycleState,
    TransientHolonBehavior, TransientHolonManager, TransientManagerAccess, TransientReference,
    TxId,
};
use crate::core_shared_objects::SpaceReadHandle;

/// Transaction-scoped operations used for lifecycle/access policy checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TransactionOperation {
    /// Create transient working state only; this does not stage or persist a holon.
    CreateTransient,
    /// Read retained transient working state; no access to the committed nursery.
    ReadTransient,
    /// Read saved or transaction-visible state without creating a durable change.
    ReadState,
    /// Create a pending durable change or directly mutate persisted holon-space state.
    /// This covers staging, version staging, and deletion, not transient-only edits.
    MutateState,
    /// Execute commit-like persistence work, including load-and-commit.
    CommitExecution,
    /// Admit an externally initiated host mutation before transaction execution.
    /// This guards ingress concurrency rather than the mutation itself.
    HostMutationEntry,
}

/// Transaction-scoped execution context holding mutable transaction state.
pub struct TransactionContext {
    tx_id: TxId,
    lifecycle_state: AtomicU8,

    /// Host-ingress concurrency guard only:
    /// prevents external request mutations from racing in-flight commit ingress.
    host_commit_in_progress: AtomicBool,

    /// Explicit host-authorized exception for the first CoreSchemaSpace load.
    bootstrap_provisioning: AtomicBool,

    space_manager: Arc<HolonSpaceManager>,
    nursery: Arc<Nursery>,
    transient_manager: Arc<TransientHolonManager>,
    restricted_cache_read: bool,
    /// Reuse of mutable descriptor inputs is confined to one frozen assessment.
    pub(super) frozen_validation:
        std::sync::Mutex<Option<Arc<super::frozen_validation_scope::FrozenValidationState>>>,
    /// Saved Core definitions resolved by key; staged definitions are always checked first.
    pub(crate) saved_core_descriptors:
        std::sync::Mutex<std::collections::HashMap<String, crate::reference_layer::HolonReference>>,
}

impl fmt::Debug for TransactionContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransactionContext")
            .field("tx_id", &self.tx_id)
            .field("is_open", &self.is_open())
            .finish()
    }
}

impl TransactionContext {
    /// Creates a new transaction context with its own staging and transient pools.
    pub(super) fn new(
        tx_id: TxId,
        space_manager: Arc<HolonSpaceManager>,
        restricted_cache_read: bool,
    ) -> Arc<Self> {
        Arc::new_cyclic(|weak_ctx| TransactionContext {
            tx_id,
            lifecycle_state: AtomicU8::new(TransactionLifecycleState::Open.as_u8()),
            host_commit_in_progress: AtomicBool::new(false),
            bootstrap_provisioning: AtomicBool::new(false),
            space_manager,
            nursery: Arc::new(Nursery::new(tx_id, weak_ctx.clone())),
            transient_manager: Arc::new(TransientHolonManager::new_empty(tx_id, weak_ctx.clone())),
            restricted_cache_read,
            frozen_validation: Default::default(),
            saved_core_descriptors: Default::default(),
        })
    }

    // ---------------------------------------------------------------------
    // Execution Identity & Lifecycle
    // ---------------------------------------------------------------------

    /// Creates a handle to this transaction context for holon references.
    pub fn context_handle(self: &Arc<Self>) -> TransactionContextHandle {
        TransactionContextHandle::new(Arc::clone(self))
    }

    /// Creates a saved-reference read capability for this context's space.
    pub fn space_read_handle(self: &Arc<Self>) -> SpaceReadHandle {
        SpaceReadHandle::new(Arc::clone(&self.space_manager))
    }

    /// Session capability used for saved-schema acquisition, independent of this carrier.
    pub fn descriptor_registry(
        &self,
    ) -> Option<
        Arc<crate::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry>,
    > {
        self.space_manager.descriptor_registry()
    }

    /// The space-owned Visualizer evaluation participant, separate from descriptor residency.
    pub fn visualizer_evaluations(
        &self,
    ) -> Option<Arc<crate::dahn::evaluation_registry::VisualizerEvaluationRegistry>> {
        self.space_manager.visualizer_evaluations()
    }

    /// Installs the request-owned evaluation participant at canonical guest ingress.
    pub fn attach_visualizer_evaluations(
        &self,
        registry: &Arc<crate::dahn::evaluation_registry::VisualizerEvaluationRegistry>,
    ) {
        self.space_manager.attach_visualizer_evaluations(registry);
    }

    /// Returns this transaction's identity.
    pub fn tx_id(&self) -> TxId {
        self.tx_id
    }

    /// Marks this context as the internal first-space provisioning transaction.
    /// Conductora is the only authorized caller; ordinary command ingress must
    /// never enable this mode.
    pub fn enable_bootstrap_provisioning(&self) {
        self.bootstrap_provisioning.store(true, Ordering::Release);
    }

    /// Returns whether this context is the internal bootstrap transaction.
    pub fn is_bootstrap_provisioning(&self) -> bool {
        self.bootstrap_provisioning.load(Ordering::Acquire)
    }

    /// Returns whether this is the internal cache-fill execution carrier.
    pub fn is_restricted_cache_read(&self) -> bool {
        self.restricted_cache_read
    }

    /// Defense-in-depth gate used by Nursery before it inserts staged state.
    pub(crate) fn ensure_staging_allowed(&self) -> Result<(), HolonError> {
        self.assert_allowed(TransactionOperation::MutateState)
    }

    /// Returns the current lifecycle state for this transaction.
    pub fn lifecycle_state(&self) -> TransactionLifecycleState {
        TransactionLifecycleState::from_u8(self.lifecycle_state.load(Ordering::Acquire))
    }

    /// Returns whether the transaction is still open.
    pub fn is_open(&self) -> bool {
        self.lifecycle_state() == TransactionLifecycleState::Open
    }

    /// Transitions the transaction lifecycle from `Open` to `Committed`.
    ///
    /// Returns `true` only when the state transition is applied by this caller.
    fn try_transition_to_committed(&self) -> bool {
        self.lifecycle_state
            .compare_exchange(
                TransactionLifecycleState::Open.as_u8(),
                TransactionLifecycleState::Committed.as_u8(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    /// Applies the `Open -> Committed` lifecycle transition.
    fn transition_to_committed(&self) -> Result<(), HolonError> {
        if self.try_transition_to_committed() {
            return Ok(());
        }

        let current_state = self.lifecycle_state();
        if current_state == TransactionLifecycleState::Committed {
            return Err(HolonError::TransactionAlreadyCommitted { tx_id: self.tx_id.value() });
        }

        Err(HolonError::InvalidTransactionTransition {
            tx_id: self.tx_id.value(),
            from_state: format!("{:?}", current_state),
            to_state: format!("{:?}", TransactionLifecycleState::Committed),
        })
    }

    /// Release transaction-owned state after the host has excluded active commands.
    /// Persisted holons and the shared saved cache are unaffected.
    pub fn dispose(&self) -> Result<(), HolonError> {
        self.lifecycle_state.store(TransactionLifecycleState::Disposed.as_u8(), Ordering::Release);
        self.nursery.clear_stage()?;
        self.transient_manager.clear_pool()?;
        Ok(())
    }

    /// Internal operation policy gate.
    ///
    /// This is the authoritative lifecycle/access policy matrix.
    /// All transaction-scoped operations should enforce lifecycle/access policy
    /// through this method rather than per-call-site omission rules.
    ///
    /// ## Lifecycle/Operation Matrix
    ///
    /// `host_commit_in_progress` only affects host-ingress mutation admission.
    /// It does not block commit execution or read-only operations.
    ///
    /// | Operation | `Open` + no host commit ingress | `Open` + host commit ingress | `Committed` |
    /// | --- | --- | --- | --- |
    /// | `CreateTransient` | Allowed | Allowed | Allowed |
    /// | `ReadTransient` | Allowed | Allowed | Allowed |
    /// | `ReadState` | Allowed | Allowed | Rejected (`TransactionAlreadyCommitted`) |
    /// | `MutateState` | Allowed | Rejected (`TransactionCommitInProgress`) | Rejected (`TransactionAlreadyCommitted`) |
    /// | `HostMutationEntry` | Allowed | Rejected (`TransactionCommitInProgress`) | Rejected (`TransactionAlreadyCommitted`) |
    /// | `CommitExecution` | Allowed | Allowed | Rejected (`TransactionAlreadyCommitted`) |
    ///
    /// Any unknown/raw lifecycle value is rejected as `TransactionNotOpen`.
    pub(super) fn assert_allowed(&self, operation: TransactionOperation) -> Result<(), HolonError> {
        if self.restricted_cache_read
            && matches!(
                operation,
                TransactionOperation::MutateState
                    | TransactionOperation::CommitExecution
                    | TransactionOperation::HostMutationEntry
            )
        {
            return Err(HolonError::InvalidState(
                "restricted cache-read transactions cannot stage, persist, commit, or admit host mutations"
                    .to_owned(),
            ));
        }
        let raw_state = self.lifecycle_state.load(Ordering::Acquire);
        if raw_state == TransactionLifecycleState::Disposed.as_u8() {
            return Err(HolonError::TransactionNotOpen {
                tx_id: self.tx_id.value(),
                state: "Disposed".into(),
            });
        }

        match operation {
            TransactionOperation::CreateTransient | TransactionOperation::ReadTransient => {
                if raw_state == TransactionLifecycleState::Open.as_u8()
                    || raw_state == TransactionLifecycleState::Committed.as_u8()
                {
                    return Ok(());
                }
                Err(HolonError::TransactionNotOpen {
                    tx_id: self.tx_id.value(),
                    state: format!("Unknown({raw_state})"),
                })
            }
            TransactionOperation::ReadState | TransactionOperation::CommitExecution => {
                if raw_state == TransactionLifecycleState::Open.as_u8() {
                    return Ok(());
                }
                if raw_state == TransactionLifecycleState::Committed.as_u8() {
                    return Err(HolonError::TransactionAlreadyCommitted {
                        tx_id: self.tx_id.value(),
                    });
                }
                Err(HolonError::TransactionNotOpen {
                    tx_id: self.tx_id.value(),
                    state: format!("Unknown({raw_state})"),
                })
            }
            TransactionOperation::MutateState | TransactionOperation::HostMutationEntry => {
                if raw_state != TransactionLifecycleState::Open.as_u8() {
                    if raw_state == TransactionLifecycleState::Committed.as_u8() {
                        return Err(HolonError::TransactionAlreadyCommitted {
                            tx_id: self.tx_id.value(),
                        });
                    }
                    return Err(HolonError::TransactionNotOpen {
                        tx_id: self.tx_id.value(),
                        state: format!("Unknown({raw_state})"),
                    });
                }

                if self.is_host_commit_in_progress() {
                    return Err(HolonError::TransactionCommitInProgress {
                        tx_id: self.tx_id.value(),
                    });
                }

                Ok(())
            }
        }
    }

    /// Commits the state of all staged holons and their relationships to the DHT.
    ///
    /// This function attempts to persist the state of all staged holons and their relationships
    /// to the distributed hash table (DHT). It can be called from both the client-side and the
    /// guest-side:
    /// - **On the client-side**: The call is delegated to the guest-side for execution, where the
    ///   actual DHT operations are performed.
    /// - **On the guest-side**: The commit process interacts directly with the DHT.
    ///
    /// The function returns either a `HolonError` (indicating a system-level failure) or a
    /// `CommitResponse`. If a `CommitResponse` is returned, it will indicate whether the commit
    /// was fully successful (`Complete`) or partially successful (`Incomplete`).
    ///
    /// # Commit Outcomes
    ///
    /// ## Complete Commit
    /// If the commit process fully succeeds:
    /// - The `CommitResponse` will have a `Complete` status.
    /// - All staged holons and their relationships are successfully persisted to the DHT.
    /// - The `CommitResponse` includes a list of all successfully saved holons, with their `record`
    /// (including their `LocalId`) populated.
    /// - The `space_manager`'s list of staged holons is cleared.
    ///
    /// ## Partial Commit
    /// If the commit process partially succeeds:
    /// - The `CommitResponse` will have an `Incomplete` status.
    /// - **No staged holons are removed** from the `space_manager`.
    /// - Holons that were successfully committed:
    ///     - Have their state updated to `Saved`.
    ///     - Include their saved node (indicating they were persisted).
    ///     - Are added to the `CommitResponse`'s `records` list.
    /// - Holons that were **not successfully committed**:
    ///     - Retain their previous state (unchanged).
    ///     - Have their `errors` vector populated with the errors encountered during the commit.
    ///     - Do **not** include a saved node.
    ///     - Are **not** added to the `CommitResponse`'s `records` list.
    /// - Correctable errors in the `errors` vector allow the `commit` call to be retried until the
    ///   process succeeds completely.
    ///
    /// ## Failure
    /// If the commit process fails entirely due to a system-level issue:
    /// - The function returns a `HolonError`.
    /// - No changes are made to the staged holons.
    ///
    /// # Arguments
    /// - `context`: The context to retrieve holon services.
    ///
    /// # Returns
    /// - `Ok(CommitResponse)`:
    ///     - If the commit process is successful (either completely or partially).
    ///     - Status distinguishes `Complete`, operationally `Incomplete`, and semantically `Rejected`.
    /// - `Err(HolonError)`:
    ///     - If a system-level failure prevents the commit process from proceeding.
    ///
    /// # Errors
    /// - Returns a `HolonError` if the commit operation encounters a system-level issue.
    ///
    pub fn commit(self: &Arc<Self>) -> Result<TransientReference, HolonError> {
        self.assert_allowed(TransactionOperation::CommitExecution)?;
        let staged_references = self.nursery.get_staged_references()?;
        let commit_response = self.get_holon_service().commit_internal(self, &staged_references)?;
        if self.should_transition_from_commit_response(&commit_response)? {
            self.transition_to_committed()?;
        }

        Ok(commit_response)
    }

    /// Loads holons from a loader set and applies terminal lifecycle semantics.
    ///
    /// This operation is commit-like by design: when the returned load response indicates
    /// `LoadCommitStatus = Complete`, this transaction transitions to `Committed`.
    pub fn load_holons_and_commit(
        self: &Arc<Self>,
        load_set: TransientReference,
    ) -> Result<TransientReference, HolonError> {
        self.assert_allowed(TransactionOperation::CommitExecution)?;
        let load_response = self.get_holon_service().load_holons_internal(self, load_set)?;
        if self.should_transition_from_load_response(&load_response)? {
            self.transition_to_committed_if_needed()?;
        }
        Ok(load_response)
    }

    /// Executes canonical loading and reconciles its authoritative terminal status.
    pub fn invoke_load_holons(
        self: &Arc<Self>,
        invocation: crate::dances::DanceInvocation,
    ) -> Result<crate::dances::DanceResponseReference, HolonError> {
        self.assert_allowed(TransactionOperation::CommitExecution)?;
        let response = self.get_holon_service().invoke_load_holons_internal(self, invocation)?;
        let reference: HolonReference = response.clone().into();
        let HolonReference::Transient(reference) = reference else {
            return Err(HolonError::InvalidParameter("HolonLoadResponse must be transient".into()));
        };
        if self.should_transition_from_load_response(&reference)? {
            self.transition_to_committed_if_needed()?;
        }
        Ok(response)
    }

    /// Populates saved state through the space-owned restricted cache-read context.
    pub fn ensure_cached(
        self: &Arc<Self>,
        ids: &[HolonId],
    ) -> Vec<crate::core_shared_objects::cache_population::CachePopulationError> {
        self.space_read_handle().ensure_cached(ids)
    }

    pub(crate) fn fetch_holons_internal(
        self: &Arc<Self>,
        ids: &[HolonId],
    ) -> Result<Vec<crate::core_shared_objects::cache_population::SavedHolonFetch>, HolonError>
    {
        self.get_holon_service().fetch_holons_internal(self, ids)
    }

    pub(crate) fn fetch_holon_internal(
        self: &Arc<Self>,
        id: &HolonId,
    ) -> Result<Holon, HolonError> {
        self.get_holon_service().fetch_holon_internal(self, id)
    }

    /// Materialize a retained runtime clone model in this transaction.
    ///
    /// Preserves membership IDs and performs ordinary default completion. Callers
    /// capturing a live snapshot may defer this work until the destination needs it.
    /// Independent source clones use `clone_holon`, which allocates fresh IDs.
    pub fn new_transient_from_clone_model(
        &self,
        holon_clone_model: HolonCloneModel,
    ) -> Result<TransientReference, HolonError> {
        self.assert_allowed(TransactionOperation::CreateTransient)?;
        let transient_service =
            Arc::clone(&self.transient_manager) as Arc<dyn TransientHolonBehavior + Send + Sync>;
        transient_service.new_from_clone_model(holon_clone_model)
    }

    /// Clones a reference into this transaction's transient pool.
    ///
    /// The source variant supplies its clone model: transient and staged sources
    /// preserve authored state; saved sources copy only declared relationships.
    /// The resulting clone belongs only to this destination context. Sources
    /// from another transaction resolve through their own bound handles.
    ///
    /// This operation imposes no source/destination space-equality check, but
    /// that does not establish support for direct foreign-space references or
    /// cross-space transport. Multi-space operation is not currently supported;
    /// cloning local mirrors of externally owned holons remains unspecified.
    pub fn clone_holon(
        self: &Arc<Self>,
        source: &HolonReference,
    ) -> Result<TransientReference, HolonError> {
        self.assert_allowed(TransactionOperation::CreateTransient)?;
        let mut model = source.holon_clone_model()?;
        if let Some(relationships) = model.relationships.take() {
            use crate::core_shared_objects::ReadableRelationship;
            model.relationships = Some(relationships.clone_for_new_source()?.into());
        }
        self.new_transient_from_clone_model(model)
    }

    /// Reads the persisted local-space designation without creating state or adopting authority.
    pub fn discover_local_holon_space(
        self: &Arc<Self>,
    ) -> Result<Option<HolonReference>, HolonError> {
        self.get_holon_service().discover_local_holon_space_internal(self)
    }

    pub fn ensure_local_holon_space(self: &Arc<Self>) -> Result<HolonReference, HolonError> {
        self.get_holon_service().ensure_local_holon_space_internal(self)
    }

    /// Queries the context-specific implementation backend without materializing code.
    pub fn visualizer_artifact_available(
        self: &Arc<Self>,
        visualizer: &HolonReference,
    ) -> Result<bool, HolonError> {
        self.get_holon_service().visualizer_artifact_available_internal(self, visualizer)
    }

    /// Resolve owner-directed bindings through the execution-context service.
    pub fn resolve_composition(
        self: &Arc<Self>,
        request: crate::dahn::composition::CompositionRequest,
    ) -> Result<HolonReference, HolonError> {
        self.get_holon_service().resolve_composition_internal(self, request)
    }

    /// Resolve Theme presentation data through the execution-context service.
    pub fn load_theme(
        self: &Arc<Self>,
        theme: &HolonReference,
    ) -> Result<HolonReference, HolonError> {
        self.get_holon_service().load_theme_internal(self, theme)
    }

    /// Resolve committed Usage configuration through the execution-context service.
    pub fn resolve_visualizer_usage(
        self: &Arc<Self>,
        visualizer: &HolonReference,
        subject_type: &HolonReference,
        slot: &HolonReference,
    ) -> Result<crate::dances::VisualizerUsageResolution, HolonError> {
        self.get_holon_service().resolve_visualizer_usage_internal(
            self,
            visualizer,
            subject_type,
            slot,
        )
    }

    /// Materializes the executable artifact for a selected Visualizer through
    /// the execution-context-specific Holon service.
    pub fn materialize_visualizer(
        self: &Arc<Self>,
        visualizer: &HolonReference,
    ) -> Result<HolonReference, HolonError> {
        self.get_holon_service().materialize_visualizer_internal(self, visualizer)
    }

    /// Retrieves verified artifact bytes for an opaque capability issued to
    /// this transaction by a materialization operation.
    pub fn fetch_artifact(
        self: &Arc<Self>,
        handle: &base_types::MapString,
    ) -> Result<base_types::MapBytes, HolonError> {
        self.get_holon_service().fetch_artifact_internal(self, handle)
    }

    /// Activates one semantically identified Dancer package through the
    /// context-specific Holon service strategy.
    pub fn activate_dancer(
        self: &Arc<Self>,
        package_identity: &base_types::MapString,
    ) -> Result<(), HolonError> {
        self.get_holon_service().activate_dancer_internal(self, package_identity)
    }

    /// Opens an isolated transaction in the same MAP space for a host-owned
    /// lifecycle operation. The caller's transaction remains open so its
    /// Dance response can be constructed after the isolated operation commits.
    pub fn open_isolated_transaction(
        self: &Arc<Self>,
    ) -> Result<Arc<TransactionContext>, HolonError> {
        self.space_manager
            .get_transaction_manager()
            .open_public_transaction(Arc::clone(&self.space_manager))
    }

    // ---------------------------------------------------------------------
    // Host Commit Ingress Guard
    // ---------------------------------------------------------------------

    /// Enforces host-side external mutation constraints.
    ///
    /// External write/mutation entrypoints are only valid while the transaction is
    /// `Open` and no host commit ingress is currently in progress.
    ///
    /// Read/query entrypoints are governed separately and are not blocked here.
    /// Returns whether host ingress currently holds the commit guard for this transaction.
    fn is_host_commit_in_progress(&self) -> bool {
        self.host_commit_in_progress.load(Ordering::Acquire)
    }

    /// Attempts to begin host-side commit ingress.
    ///
    /// Returns `true` only when the guard is acquired by this caller.
    pub(super) fn try_begin_host_commit_ingress(&self) -> bool {
        self.host_commit_in_progress
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Ends host-side commit ingress and releases the guard.
    pub(super) fn end_host_commit_ingress(&self) {
        self.host_commit_in_progress.store(false, Ordering::Release);
    }

    /// Acquires a scoped host-side commit ingress guard.
    ///
    /// Host-ingress concurrency guard only:
    /// Prevents external mutation requests from racing an in-flight commit.
    /// Not used by guest commit execution logic.
    pub fn begin_host_commit_ingress_guard(
        &self,
    ) -> Result<HostCommitExecutionGuard<'_>, HolonError> {
        let guard = HostCommitExecutionGuard::acquire(self)?;
        self.assert_allowed(TransactionOperation::CommitExecution)?;
        Ok(guard)
    }

    /// Fail-fast admission check for host-side external mutation ingress.
    ///
    /// This is intended for ingress routers/dispatchers to validate mutation
    /// policy before any request-building path that may perform side effects.
    pub fn ensure_host_mutation_entry_allowed(&self) -> Result<(), HolonError> {
        self.assert_allowed(TransactionOperation::HostMutationEntry)
    }

    // ---------------------------------------------------------------------
    // Public Execution Facades
    // ---------------------------------------------------------------------
    // These facades are the only public entrypoints for mutation and lookup
    // operations. They do not represent alternate execution surfaces —
    // they are thin, Arc-backed views over this TransactionContext.

    /// Returns a facade grouping all state-mutating operations.
    ///
    /// This method clones the underlying `Arc<TransactionContext>`.
    ///
    /// For repeated use, prefer capturing the facade once:
    ///
    /// ```ignore
    /// let mutation = ctx.mutation();
    /// for item in items {
    ///     mutation.stage_new_holon(item)?;
    /// }
    /// ```
    ///
    /// Instead of:
    ///
    /// ```ignore
    /// for item in items {
    ///     ctx.mutation().stage_new_holon(item)?; // Avoid repeated Arc::clone
    /// }
    /// ```
    ///
    /// Cloning `Arc` is inexpensive, but avoiding repeated clones in tight
    /// loops improves clarity and avoids unnecessary churn.
    pub fn mutation(self: &Arc<Self>) -> MutationFacade {
        MutationFacade {
            context: Arc::clone(self),
            holon_service: self.get_holon_service(),
            staging_service: self.get_staging_service(),
            transient_service: Arc::clone(&self.transient_manager)
                as Arc<dyn TransientHolonBehavior + Send + Sync>,
        }
    }

    /// Returns a facade grouping all indexed lookup operations.
    pub fn lookup(self: &Arc<Self>) -> LookupFacade {
        LookupFacade {
            context: Arc::clone(self),
            holon_service: self.get_holon_service(),
            staging_service: self.get_staging_service(),
            transient_service: Arc::clone(&self.transient_manager)
                as Arc<dyn TransientHolonBehavior + Send + Sync>,
        }
    }

    /// Constructs value/property products through the context-specific service strategy.
    pub fn construct_derived_descriptor(
        self: &Arc<Self>,
        target: HolonReference,
    ) -> Result<crate::descriptors::DerivedDescriptor, HolonError> {
        self.get_holon_service().construct_derived_descriptor_internal(self, target)
    }

    /// Resolves the complete effective schema through this context's service.
    /// Population runs in the guest even when initiated by a host consumer.
    pub fn construct_effective_holon_descriptor(
        self: &Arc<Self>,
        target: HolonReference,
    ) -> Result<crate::descriptors::EffectiveHolonDescriptor, HolonError> {
        self.get_holon_service().construct_effective_holon_descriptor_internal(self, target)
    }

    /// Initiates a dance request through the configured space-scoped initiator.
    pub async fn initiate_dance(
        self: &Arc<Self>,
        request: DanceRequest,
    ) -> Result<DanceResponse, HolonError> {
        let initiator = self.get_dance_initiator()?;
        Ok(initiator.initiate_dance(self, request).await)
    }

    /// Routes a canonical invocation through this Space's configured transport.
    pub async fn initiate_invocation(
        self: &Arc<Self>,
        invocation: crate::dances::DanceInvocation,
    ) -> Result<HolonReference, HolonError> {
        self.get_dance_initiator()?.initiate_invocation(self, invocation).await
    }

    /// Initiates a dance request originating from host ingress.
    ///
    /// For non-read-only ingress requests, this method enforces host mutation
    /// entry policy before dispatching the dance.
    pub async fn initiate_ingress_dance(
        self: &Arc<Self>,
        request: DanceRequest,
        is_read_only: bool,
    ) -> Result<DanceResponse, HolonError> {
        if !is_read_only {
            self.assert_allowed(TransactionOperation::HostMutationEntry)?;
        }

        self.initiate_dance(request).await
    }

    // ---------------------------------------------------------------------
    // Runtime Execution Services (formerly trait methods)
    // ---------------------------------------------------------------------

    /// Independent Space selections outlive this domain transaction and Session.
    pub fn lineage_registry(
        &self,
    ) -> Arc<crate::lineage_resolution::registry::LineageResolutionRegistry> {
        self.space_manager.lineage_registry()
    }

    /// Restores only the request-local guest participant, retaining its private owner.
    pub fn attach_lineage_registry(
        &self,
        registry: Arc<crate::lineage_resolution::registry::LineageResolutionRegistry>,
    ) {
        self.space_manager.attach_lineage_registry(registry);
    }

    /// Returns the holon service.
    pub(crate) fn get_holon_service(&self) -> Arc<dyn HolonServiceApi + Send + Sync> {
        self.space_manager.get_holon_service()
    }

    /// Returns the dance initiator.
    fn get_dance_initiator(&self) -> Result<Arc<dyn DanceInitiator>, HolonError> {
        self.space_manager.get_dance_initiator()
    }

    /// Returns the current space holon reference (if any).
    ///
    /// This version no longer reacquires `Arc<TransactionContext>` through
    /// `TransactionManager`. Instead, it requires `self: &Arc<Self>` so we
    /// can mint a handle directly.
    pub fn get_space_holon(self: &Arc<Self>) -> Result<Option<HolonReference>, HolonError> {
        let maybe_holon_id = self.space_manager.get_space_holon_id()?;

        let Some(holon_id) = maybe_holon_id else {
            return Ok(None);
        };

        Ok(Some(HolonReference::Smart(SmartReference::new_from_id(
            self.space_read_handle(),
            holon_id,
        ))))
    }

    /// Sets the space holon id.
    pub fn set_space_holon_id(&self, space_holon_id: HolonId) -> Result<(), HolonError> {
        self.space_manager.set_space_holon_id(space_holon_id)
    }

    // ---------------------------------------------------------------------
    // Manager Access
    // ---------------------------------------------------------------------

    /// Returns a strong reference to the space manager.
    pub(crate) fn space_manager(&self) -> Arc<HolonSpaceManager> {
        Arc::clone(&self.space_manager)
    }

    // Public accessors for staging/transient behaviors (transaction-scoped).
    fn get_staging_service(&self) -> Arc<dyn HolonStagingBehavior + Send + Sync> {
        Arc::clone(&self.nursery) as Arc<dyn HolonStagingBehavior + Send + Sync>
    }

    pub(crate) fn transient_manager_access(
        &self,
        _key: crate::reference_layer::transient_reference::TransientRefAccessKey,
    ) -> Arc<dyn TransientManagerAccess + Send + Sync> {
        Arc::clone(&self.transient_manager) as Arc<dyn TransientManagerAccess + Send + Sync>
    }

    pub(crate) fn nursery_access(
        &self,
        _key: crate::reference_layer::staged_reference::StagedRefAccessKey,
    ) -> Arc<dyn NurseryAccess + Send + Sync> {
        Arc::clone(&self.nursery) as Arc<dyn NurseryAccess + Send + Sync>
    }

    // Internal privileged accessors for reference resolution.
    fn transition_to_committed_if_needed(&self) -> Result<(), HolonError> {
        match self.transition_to_committed() {
            Ok(()) => Ok(()),
            Err(HolonError::TransactionAlreadyCommitted { .. }) => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn should_transition_from_commit_response(
        &self,
        commit_response_reference: &TransientReference,
    ) -> Result<bool, HolonError> {
        let status_value = commit_response_reference
            .property_value(CorePropertyTypeName::CommitRequestStatus.as_property_name())?;

        match status_value {
            Some(BaseValue::StringValue(status)) => match status.0.as_str() {
                "Complete" => Ok(true),
                "Incomplete" | "Rejected" => Ok(false),
                other => Err(HolonError::InvalidParameter(format!(
                    "Unexpected CommitRequestStatus value on CommitResponse: {}",
                    other
                ))),
            },
            Some(other) => Err(HolonError::InvalidType(format!(
                "CommitRequestStatus on CommitResponse must be a StringValue, found {:?}",
                other
            ))),
            None => Ok(false),
        }
    }

    fn should_transition_from_load_response(
        &self,
        load_response_reference: &TransientReference,
    ) -> Result<bool, HolonError> {
        let status_value = load_response_reference
            .property_value(CorePropertyTypeName::LoadCommitStatus.as_property_name())?;

        match status_value {
            Some(BaseValue::StringValue(status)) => match status.0.as_str() {
                "Complete" => Ok(true),
                "Incomplete" | "Rejected" | "Skipped" => Ok(false),
                other => Err(HolonError::InvalidParameter(format!(
                    "Unexpected LoadCommitStatus value on HolonLoadResponse: {}",
                    other
                ))),
            },
            Some(other) => Err(HolonError::InvalidType(format!(
                "LoadCommitStatus on HolonLoadResponse must be a StringValue, found {:?}",
                other
            ))),
            None => Ok(false),
        }
    }

    // ---------------------------------------------------------------------
    // State Import / Export
    // ---------------------------------------------------------------------

    pub fn export_staged_holons(&self) -> Result<HolonPool, HolonError> {
        self.nursery.export_staged_holons()
    }

    pub fn import_staged_holons(&self, staged_holons: HolonPool) -> Result<(), HolonError> {
        self.nursery.import_staged_holons(staged_holons)
    }

    /// Returns the exact nursery-staged set that `commit` will process.
    pub fn staged_references(&self) -> Result<Vec<StagedReference>, HolonError> {
        self.nursery.get_staged_references()
    }

    pub fn export_transient_holons(&self) -> Result<HolonPool, HolonError> {
        self.transient_manager.export_transient_holons()
    }

    pub(crate) fn update_transient_holons(
        &self,
        update: &mut dyn FnMut(&mut HolonPool) -> Result<(), HolonError>,
    ) -> Result<(), HolonError> {
        self.transient_manager.update_transient_holons(update)
    }

    pub fn import_transient_holons(&self, transient_holons: HolonPool) -> Result<(), HolonError> {
        self.transient_manager.import_transient_holons(transient_holons)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_shared_objects::{HolonCollection, RelationshipMap, ServiceRoutingPolicy};
    use crate::descriptors::test_support::{
        new_declared_relationship_descriptor_holon, new_holon_type_descriptor,
    };
    use crate::reference_layer::{HolonServiceApi, StagedReference, WritableHolon};
    use core_types::{HolonError, LocalId, RelationshipName};
    use std::any::Any;
    use type_names::CoreRelationshipTypeName;

    #[derive(Debug)]
    struct TestHolonService {
        response_status: &'static str,
    }

    fn unreachable_in_transaction_context_tests<T>() -> Result<T, HolonError> {
        Err(HolonError::NotImplemented("TestHolonService".to_string()))
    }

    impl HolonServiceApi for TestHolonService {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn commit_internal(
            &self,
            context: &Arc<TransactionContext>,
            _staged_references: &[StagedReference],
        ) -> Result<TransientReference, HolonError> {
            let mut response = context.mutation().new_holon(Some("CommitResponse".into()))?;
            response.with_property_value(
                CorePropertyTypeName::CommitRequestStatus,
                self.response_status,
            )?;
            Ok(response)
        }

        fn delete_holon_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _local_id: &LocalId,
        ) -> Result<(), HolonError> {
            unreachable_in_transaction_context_tests()
        }

        fn fetch_all_related_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _source_id: &HolonId,
        ) -> Result<RelationshipMap, HolonError> {
            unreachable_in_transaction_context_tests()
        }

        fn fetch_holon_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _id: &HolonId,
        ) -> Result<Holon, HolonError> {
            unreachable_in_transaction_context_tests()
        }

        fn fetch_related_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _source_id: &HolonId,
            _relationship_name: &RelationshipName,
        ) -> Result<HolonCollection, HolonError> {
            unreachable_in_transaction_context_tests()
        }

        fn get_all_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
        ) -> Result<HolonCollection, HolonError> {
            unreachable_in_transaction_context_tests()
        }

        fn invoke_load_holons_internal(
            &self,
            context: &Arc<TransactionContext>,
            invocation: crate::dances::DanceInvocation,
        ) -> Result<crate::dances::DanceResponseReference, HolonError> {
            use crate::descriptors::test_support::new_descriptor_holon;
            let HolonReference::Transient(request) = invocation.require_request()? else {
                unreachable!()
            };
            let mut response = self.load_holons_internal(context, request)?;
            let descriptor = new_descriptor_holon(
                context,
                "DanceResponseType.HolonType",
                "DanceResponseType",
                "Holon",
            )?;
            response.with_descriptor(descriptor.into())?;
            crate::dances::DanceResponseReference::new(response.into())
        }

        fn load_holons_internal(
            &self,
            context: &Arc<TransactionContext>,
            _bundle: TransientReference,
        ) -> Result<TransientReference, HolonError> {
            let mut response = context.mutation().new_holon(Some("LoadResponse".into()))?;
            response.with_property_value(
                CorePropertyTypeName::LoadCommitStatus,
                self.response_status,
            )?;
            Ok(response)
        }
    }

    fn build_context() -> Arc<TransactionContext> {
        build_context_with_status("Complete")
    }

    fn build_context_with_status(response_status: &'static str) -> Arc<TransactionContext> {
        let holon_service: Arc<dyn HolonServiceApi> =
            Arc::new(TestHolonService { response_status });
        let space_manager = HolonSpaceManager::new_with_managers(
            None,
            holon_service,
            None,
            ServiceRoutingPolicy::BlockExternal,
        );

        space_manager
            .get_transaction_manager()
            .open_public_transaction(Arc::clone(&space_manager))
            .expect("default transaction should open")
    }

    #[test]
    fn commit_response_status_controls_transaction_lifecycle() {
        for status in ["Rejected", "Incomplete", "Complete"] {
            let context = build_context_with_status(status);
            context.commit().expect("recognized status must return a response");
            assert_eq!(context.is_open(), status != "Complete", "status: {status}");
        }
    }

    #[test]
    fn load_response_status_controls_transaction_lifecycle() {
        for status in ["Rejected", "Incomplete", "Skipped", "Complete"] {
            let context = build_context_with_status(status);
            let set = context.mutation().new_holon(Some("LoadSet".into())).expect("load set");
            context.load_holons_and_commit(set).expect("recognized status must return a response");
            assert_eq!(context.is_open(), status != "Complete", "status: {status}");
        }
    }

    #[test]
    fn canonical_load_response_controls_lifecycle_and_retains_evidence() {
        use crate::dances::DanceInvocation;
        use crate::descriptors::test_support::new_descriptor_holon;
        for status in ["Rejected", "Incomplete", "Skipped", "Complete"] {
            let context = build_context_with_status(status);
            let request = context.mutation().new_holon(Some("request".into())).unwrap();
            let evidence = context.mutation().new_holon(Some("evidence".into())).unwrap();
            let staged = context.mutation().stage_new_holon(evidence).unwrap();
            let descriptor = new_descriptor_holon(
                &context,
                "DanceInvocation.HolonType",
                "DanceInvocation",
                "Holon",
            )
            .unwrap();
            let mut invocation = context.mutation().new_holon(Some("invocation".into())).unwrap();
            invocation.with_descriptor(descriptor.into()).unwrap();
            invocation.add_related_holons("Request", vec![request.into()]).unwrap();
            let response = context
                .invoke_load_holons(DanceInvocation::new(invocation.into()).unwrap())
                .unwrap();
            assert_eq!(context.is_open(), status != "Complete", "{status}");
            assert_eq!(
                response.as_holon_reference().property_value("LoadCommitStatus").unwrap(),
                Some(BaseValue::StringValue(status.into()))
            );
            assert_eq!(context.staged_references().unwrap(), vec![staged]);
        }
    }

    #[test]
    fn commit_execution_guard_sets_and_releases_flag() {
        let context = build_context();
        assert!(!context.is_host_commit_in_progress());

        {
            let _guard = context
                .begin_host_commit_ingress_guard()
                .expect("guard acquisition should succeed");
            assert!(context.is_host_commit_in_progress());
        }

        assert!(!context.is_host_commit_in_progress());
    }

    #[test]
    fn commit_execution_guard_rejects_reentrant_acquire() {
        let context = build_context();
        let _guard =
            context.begin_host_commit_ingress_guard().expect("first acquisition should succeed");

        let err = context
            .begin_host_commit_ingress_guard()
            .expect_err("second acquisition while held should fail");

        assert!(matches!(err, HolonError::TransactionCommitInProgress { .. }));
    }

    #[test]
    fn commit_execution_guard_releases_on_early_error_path() {
        let context = build_context();

        let result: Result<(), HolonError> = (|| {
            let _guard = context.begin_host_commit_ingress_guard()?;
            Err(HolonError::InvalidParameter("synthetic failure".into()))
        })();

        assert!(matches!(result, Err(HolonError::InvalidParameter(_))));
        assert!(
            !context.is_host_commit_in_progress(),
            "guard must be released even when scope exits through error"
        );
    }

    #[test]
    fn external_mutation_rejected_while_host_commit_ingress_active() {
        let context = build_context();
        let _guard =
            context.begin_host_commit_ingress_guard().expect("guard acquisition should succeed");

        assert!(
            context.assert_allowed(TransactionOperation::HostMutationEntry).is_err(),
            "external mutation should be rejected while commit ingress is active"
        );
    }

    #[test]
    fn saved_lineage_lookup_obeys_read_state_policy_and_service_default() {
        let context = build_context();
        let key = base_types::MapString("key".into());
        assert!(matches!(
            context.lookup().get_saved_lineage_roots_by_key(&key),
            Err(HolonError::NotImplemented(_))
        ));
        context.transition_to_committed().unwrap();
        assert!(matches!(
            context.lookup().get_saved_lineage_roots_by_key(&key),
            Err(HolonError::TransactionAlreadyCommitted { .. })
        ));
    }

    #[test]
    fn external_mutation_rejected_after_transaction_committed() {
        let context = build_context();
        context.transition_to_committed().expect("open transaction should transition to committed");

        assert!(
            context.assert_allowed(TransactionOperation::HostMutationEntry).is_err(),
            "external mutation should be rejected after committed"
        );
    }

    #[test]
    fn commit_execution_is_allowed_during_host_commit_ingress_when_open() {
        let context = build_context();
        let _guard =
            context.begin_host_commit_ingress_guard().expect("guard acquisition should succeed");

        assert!(
            context.assert_allowed(TransactionOperation::CommitExecution).is_ok(),
            "commit lifecycle check should succeed while open, even under ingress guard"
        );
    }

    #[test]
    fn commit_execution_is_rejected_after_transaction_committed() {
        let context = build_context();
        context.transition_to_committed().expect("open transaction should transition to committed");

        assert!(
            context.assert_allowed(TransactionOperation::CommitExecution).is_err(),
            "commit lifecycle check should reject committed transaction"
        );
    }

    #[test]
    fn create_transient_is_allowed_during_host_commit_ingress_when_open() {
        let context = build_context();
        let _guard =
            context.begin_host_commit_ingress_guard().expect("guard acquisition should succeed");

        assert!(
            context.assert_allowed(TransactionOperation::CreateTransient).is_ok(),
            "transient creation should remain allowed during host commit ingress"
        );
    }

    #[test]
    fn saved_usage_schema_anchor_remains_readable_after_commit() -> Result<(), HolonError> {
        use crate::core_shared_objects::holon::SavedHolon;
        use crate::ReadableHolon;
        use base_types::{BaseValue, MapInteger};
        use core_types::{HolonId, PropertyMap, PropertyName};
        let key = "VisualizerUsage.HolonType";
        let local_id = LocalId(vec![37; 39]);
        let saved = SavedHolon::new(
            local_id.clone(),
            PropertyMap::from([(PropertyName("Key".into()), BaseValue::StringValue(key.into()))]),
            None,
            MapInteger(1),
        );
        let context = crate::descriptors::test_support::build_context_with_saved_holons(
            vec![saved],
            Default::default(),
        );
        context.transition_to_committed()?;
        let anchor = crate::dahn::usage::anchor(&context, key)?;
        assert_eq!(anchor.holon_id()?, HolonId::Local(local_id));
        assert!(!context.is_open());
        assert!(matches!(
            context.lookup().get_saved_holon_by_key(&key.into()),
            Err(HolonError::TransactionAlreadyCommitted { .. })
        ));
        Ok(())
    }

    #[test]
    fn current_space_follows_renames_and_merges_but_rejects_forks_and_cycles() {
        use crate::core_shared_objects::holon::SavedHolon;
        use crate::descriptors::test_support::{
            build_context_with_saved_holons, replace_saved_relationship,
        };
        use crate::{agent_spaces::current_personal_space, ReadableHolon};
        use base_types::{MapInteger, ToBaseValue};
        use core_types::{HolonId, PropertyMap};
        use std::collections::HashMap;
        use type_names::ToPropertyName;
        use type_names::ToRelationshipName;
        let ids: Vec<_> = (1..=4).map(|n| LocalId(vec![n; 39])).collect();
        let context = build_context_with_saved_holons(
            ids.iter()
                .enumerate()
                .map(|(index, id)| {
                    let mut properties = PropertyMap::new();
                    properties.insert(
                        type_names::CorePropertyTypeName::Key.to_property_name(),
                        format!("space-{index}").to_base_value(),
                    );
                    SavedHolon::new(
                        id.clone(),
                        properties,
                        (index != 0).then(|| ids[0].clone()),
                        MapInteger(index as i64 + 1),
                    )
                })
                .collect(),
            HashMap::new(),
        );
        let holon_ids: Vec<_> = ids.into_iter().map(HolonId::Local).collect();
        context.set_space_holon_id(holon_ids[0].clone()).unwrap();
        let successor = type_names::CoreRelationshipTypeName::Successor.to_relationship_name();
        let set = |source: usize, targets: &[usize]| {
            replace_saved_relationship(
                &context,
                holon_ids[source].clone(),
                successor.clone(),
                targets.iter().map(|index| holon_ids[*index].clone()).collect(),
            )
        };
        set(0, &[1]);
        assert_eq!(current_personal_space(&context).unwrap().holon_id().unwrap(), holon_ids[1]);
        set(0, &[1, 2]);
        assert!(current_personal_space(&context).is_err());
        set(1, &[3]);
        set(2, &[3]);
        assert_eq!(current_personal_space(&context).unwrap().holon_id().unwrap(), holon_ids[3]);
        set(3, &[0]);
        assert!(current_personal_space(&context).is_err());
        set(3, &[]);
        context.transition_to_committed().unwrap();
        for _ in 0..2 {
            assert_eq!(current_personal_space(&context).unwrap().holon_id().unwrap(), holon_ids[3]);
            crate::dahn::PersonalPreferences::for_context(&context).unwrap();
        }
        assert!(!context.is_open());
        assert!(matches!(
            context.lookup().get_saved_holon_by_key(&"space-3".into()),
            Err(HolonError::TransactionAlreadyCommitted { .. })
        ));
    }

    #[test]
    fn retained_transient_lookups_are_allowed_after_commit_but_not_disposal() {
        let context = build_context();
        let key = base_types::MapString::from("retained-presentation-configuration");
        let transient = context.mutation().new_holon(Some(key.clone())).unwrap();
        let versioned_key = transient.versioned_key().unwrap();
        context.transition_to_committed().unwrap();
        assert_eq!(context.lookup().get_transient_holon_by_base_key(&key).unwrap(), transient);
        assert_eq!(
            context.lookup().get_transient_holon_by_versioned_key(&versioned_key).unwrap(),
            transient
        );
        assert_eq!(context.lookup().transient_count().unwrap(), 1);
        assert!(matches!(
            context.lookup().staged_count(),
            Err(HolonError::TransactionAlreadyCommitted { .. })
        ));
        assert!(matches!(
            context.lookup().get_saved_holon_by_key(&key),
            Err(HolonError::TransactionAlreadyCommitted { .. })
        ));
        context.dispose().unwrap();
        assert!(matches!(
            context.lookup().get_transient_holon_by_base_key(&key),
            Err(HolonError::TransactionNotOpen { .. })
        ));
        assert!(matches!(
            context.lookup().get_transient_holon_by_versioned_key(&versioned_key),
            Err(HolonError::TransactionNotOpen { .. })
        ));
        assert!(matches!(
            context.lookup().transient_count(),
            Err(HolonError::TransactionNotOpen { .. })
        ));
    }

    #[test]
    fn create_transient_is_allowed_after_transaction_committed() {
        let context = build_context();
        context.transition_to_committed().expect("open transaction should transition to committed");

        assert!(
            context.assert_allowed(TransactionOperation::CreateTransient).is_ok(),
            "transient creation should remain allowed after committed lifecycle state"
        );
    }

    #[test]
    fn clone_from_another_transaction_is_owned_by_destination() {
        let source_context = build_context();
        let destination_context = build_context();
        let mut source_type = new_holon_type_descriptor(
            &source_context,
            "cross-transaction-clone-source-type",
            "CrossTransactionCloneSource",
        )
        .expect("source type should be created");
        let described_by = new_declared_relationship_descriptor_holon(
            &source_context,
            "cross-transaction-clone-described-by",
            "DescribedBy",
            source_type.clone().into(),
            source_type.clone().into(),
        )
        .expect("DescribedBy declaration should be created");
        let described_by = source_context
            .mutation()
            .stage_new_holon(described_by)
            .expect("DescribedBy declaration should stage");
        source_type
            .add_related_holons(
                CoreRelationshipTypeName::InstanceRelationships,
                vec![described_by.into()],
            )
            .expect("source type should declare DescribedBy");
        let source_type = source_context
            .mutation()
            .stage_new_holon(source_type)
            .expect("source type should stage");
        let source = source_context
            .mutation()
            .new_holon(Some("cross-transaction-clone-source".into()))
            .expect("source transient should be created");
        let mut source = source;
        source.with_descriptor(source_type.into()).expect("source should be described");

        let clone = destination_context.clone_holon(&HolonReference::from(source.clone())).expect(
            "destination transaction should accept a readable source from another transaction",
        );

        assert_eq!(
            source.key().expect("source key should be readable"),
            clone.key().expect("clone key should be readable"),
            "the clone should carry source content"
        );
        destination_context
            .mutation()
            .stage_new_holon(clone)
            .expect("the destination transaction must resolve and stage its own clone");
    }

    #[test]
    fn clone_holon_preserves_undescribed_transient_and_staged_input() {
        let source_context = build_context();
        let destination_context = build_context();
        let mut source =
            source_context.mutation().new_holon(Some("undescribed-clone-source".into())).unwrap();
        let target = source_context.mutation().new_holon(Some("raw-target".into())).unwrap();
        let target = source_context.mutation().stage_new_holon(target).unwrap();
        source.add_related_holons("PendingRelationship", vec![target.clone().into()]).unwrap();
        let staged = source_context.mutation().stage_new_holon(source.clone()).unwrap();

        for source in [HolonReference::from(source), HolonReference::from(staged)] {
            let mut cloned = destination_context.clone_holon(&source).unwrap();
            assert_eq!(cloned.key().unwrap(), source.key().unwrap());
            assert!(matches!(
                cloned.holon_descriptor(),
                Err(HolonError::MissingDescribedBy { .. })
            ));
            assert_eq!(
                cloned.related_holons("PendingRelationship").unwrap().read().unwrap().get_members(),
                &vec![HolonReference::from(target.clone())]
            );
            cloned
                .remove_related_holons("PendingRelationship", vec![target.clone().into()])
                .unwrap();
            assert_eq!(
                source
                    .related_holons("PendingRelationship")
                    .unwrap()
                    .read()
                    .unwrap()
                    .get_members()
                    .len(),
                1
            );
            destination_context.mutation().stage_new_holon(cloned).unwrap();
        }
    }
}
