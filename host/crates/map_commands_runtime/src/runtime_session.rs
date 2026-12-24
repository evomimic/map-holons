use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use core_types::HolonError;
use holons_client::{ClientSession, SessionReceptor};
use holons_core::core_shared_objects::space_manager::HolonSpaceManager;
use holons_core::core_shared_objects::transactions::{TransactionContext, TxId};
use holons_core::TransientReference;

use crate::ExecutionPolicy;

/// Host execution/recovery coordinator spanning successive space cache Sessions.
/// Its registry ownership prevents cycles; HolonSpaceManager owns cache retirement.
/// The active/archived ClientSessions below are transaction recovery lifetimes,
/// not the saved-state cache Sessions ended by reset.
pub struct RuntimeSession {
    lineage_registry: Arc<holons_core::lineage_resolution::registry::LineageResolutionRegistry>,
    pub(crate) discoveries: crate::discovery_evidence::DiscoveryEvidence,
    pub(crate) usage_transactions: crate::usage_transactions::UsageTransactions,
    descriptor_registry: Arc<
        holons_core::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry,
    >,
    visualizer_evaluations:
        Arc<holons_core::dahn::evaluation_registry::VisualizerEvaluationRegistry>,
    space_manager: Arc<HolonSpaceManager>,
    recovery: Option<Arc<SessionReceptor>>,
    admissions:
        std::sync::Mutex<HashMap<TxId, Arc<crate::transaction_admission::TransactionAdmission>>>,
    active_sessions: RwLock<HashMap<TxId, Arc<ClientSession>>>,
    archived_sessions: RwLock<HashMap<TxId, Arc<ClientSession>>>,
}

impl RuntimeSession {
    pub fn new(
        space_manager: Arc<HolonSpaceManager>,
        recovery: Option<Arc<SessionReceptor>>,
    ) -> Self {
        let descriptor_registry = Arc::new(
            holons_core::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry::new(
                &space_manager,
            ),
        );
        space_manager.attach_descriptor_registry(&descriptor_registry);
        let visualizer_evaluations =
            Arc::new(holons_core::dahn::evaluation_registry::VisualizerEvaluationRegistry::new(
                &space_manager,
            ));
        space_manager.attach_visualizer_evaluations(&visualizer_evaluations);
        Self {
            visualizer_evaluations,
            lineage_registry: space_manager.lineage_registry(),
            descriptor_registry,
            discoveries: Default::default(),
            usage_transactions: Default::default(),
            space_manager,
            recovery,
            admissions: Default::default(),
            active_sessions: RwLock::new(HashMap::new()),
            archived_sessions: RwLock::new(HashMap::new()),
        }
    }

    /// Retained semantic decisions have a different owner from descriptor projections.
    pub fn visualizer_evaluations(
        &self,
    ) -> &Arc<holons_core::dahn::evaluation_registry::VisualizerEvaluationRegistry> {
        &self.visualizer_evaluations
    }

    /// Independent lineage selections survive domain and descriptor Session replacement.
    pub fn lineage_registry(
        &self,
    ) -> &Arc<holons_core::lineage_resolution::registry::LineageResolutionRegistry> {
        &self.lineage_registry
    }

    pub fn descriptor_registry(
        &self,
    ) -> &Arc<holons_core::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry>
    {
        &self.descriptor_registry
    }

    /// Environment replacement must not discard a staged or uncertain transaction.
    /// Empty observation transactions may finish against their old context; their
    /// presentation results are invalidated separately by the native lifecycle.
    pub fn ensure_environment_change_safe(&self) -> Result<(), HolonError> {
        use holons_core::core_shared_objects::transactions::TransactionLifecycleState;
        let mut sessions: Vec<_> = self
            .active_sessions
            .read()
            .map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?
            .values()
            .cloned()
            .collect();
        sessions.extend(
            self.archived_sessions
                .read()
                .map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?
                .values()
                .cloned(),
        );
        for session in sessions {
            let context = session.context();
            match context.lifecycle_state() {
                TransactionLifecycleState::OutcomeUnknown => {
                    return Err(HolonError::InvalidState(
                        "Uncertain transaction work prevents changing environments".into(),
                    ))
                }
                TransactionLifecycleState::Open if !context.staged_references()?.is_empty() => {
                    return Err(HolonError::InvalidState(
                        "Retained transaction work prevents changing environments".into(),
                    ))
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn restore_open_sessions(&self) -> Result<usize, HolonError> {
        let Some(recovery) = self.recovery.clone() else {
            return Ok(0);
        };

        let r = recovery.as_ref();
        let tx_ids = r.list_open_sessions()?;

        let mut restored = 0usize;
        let mut active = self.active_sessions.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on active_sessions: {}",
                e
            ))
        })?;

        for tx_id in tx_ids {
            let session = Arc::new(ClientSession::recover(
                Arc::clone(&self.space_manager),
                Some(Arc::clone(&recovery)),
                tx_id,
            )?);

            active.insert(session.tx_id(), session);
            restored += 1;
        }

        Ok(restored)
    }

    pub async fn begin_transaction(&self) -> Result<TxId, HolonError> {
        let session = Arc::new(ClientSession::open_new(
            Arc::clone(&self.space_manager),
            self.recovery.clone(),
        )?);

        session.persist("begin_transaction", false, false, None, None).await?;

        let tx_id = session.tx_id();
        let mut active = self.active_sessions.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on active_sessions: {}",
                e
            ))
        })?;
        active.insert(tx_id, session);

        Ok(tx_id)
    }

    /// Registers an already-opened recovered client session into the active pool.
    ///
    /// This is the seam startup recovery uses after reopening a transaction
    /// with its preserved `TxId`.
    pub fn register_recovered_session(
        &self,
        session: Arc<ClientSession>,
    ) -> Result<TxId, HolonError> {
        let tx_id = session.tx_id();

        let mut active = self.active_sessions.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on active_sessions: {}",
                e
            ))
        })?;
        active.insert(tx_id, session);

        Ok(tx_id)
    }

    pub fn get_transaction(&self, tx_id: &TxId) -> Result<Arc<TransactionContext>, HolonError> {
        if let Some(context) = self.descriptor_registry.owned_context(*tx_id) {
            return Ok(context);
        }
        Ok(Arc::clone(self.get_client_session(tx_id)?.context()))
    }

    pub fn get_client_session(&self, tx_id: &TxId) -> Result<Arc<ClientSession>, HolonError> {
        {
            let active = self.active_sessions.read().map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on active_sessions: {}",
                    e
                ))
            })?;
            if let Some(session) = active.get(tx_id) {
                return Ok(Arc::clone(session));
            }
        }

        let archived = self.archived_sessions.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on archived_sessions: {}",
                e
            ))
        })?;

        archived.get(tx_id).cloned().ok_or_else(|| {
            HolonError::InvalidParameter(format!(
                "No transaction found for tx_id={}",
                tx_id.value()
            ))
        })
    }

    pub async fn persist_success(
        &self,
        tx_id: &TxId,
        description: &str,
        policy: ExecutionPolicy,
    ) -> Result<(), HolonError> {
        if let Ok(session) = self.get_client_session(tx_id) {
            session
                .persist(
                    description,
                    policy.disable_undo,
                    policy.snapshot_after,
                    policy.marker_id,
                    policy.label,
                )
                .await?;
        }
        Ok(())
    }

    pub async fn commit_transaction(&self, tx_id: &TxId) -> Result<TransientReference, HolonError> {
        let session = self.get_client_session(tx_id)?;
        let transient_ref = session.context().commit()?;

        session.cleanup().await?;
        self.archive_transaction(tx_id)?;

        Ok(transient_ref)
    }

    pub async fn undo_last(&self, tx_id: &TxId) -> Result<(), HolonError> {
        if let Ok(session) = self.get_client_session(tx_id) {
            session.undo_last().await?;
        }
        Ok(())
    }

    pub async fn redo_last(&self, tx_id: &TxId) -> Result<(), HolonError> {
        if let Ok(session) = self.get_client_session(tx_id) {
            session.redo_last().await?;
        }
        Ok(())
    }

    pub async fn undo_to_marker(&self, tx_id: &TxId, marker_id: &str) -> Result<(), HolonError> {
        if let Ok(session) = self.get_client_session(tx_id) {
            session.undo_to_marker(marker_id).await?;
        }
        Ok(())
    }

    pub async fn redo_to_marker(&self, tx_id: &TxId, marker_id: &str) -> Result<(), HolonError> {
        if let Ok(session) = self.get_client_session(tx_id) {
            session.redo_to_marker(marker_id).await?;
        }
        Ok(())
    }

    pub fn archive_transaction(&self, tx_id: &TxId) -> Result<(), HolonError> {
        let mut active = self.active_sessions.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on active_sessions: {}",
                e
            ))
        })?;
        let mut archived = self.archived_sessions.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on archived_sessions: {}",
                e
            ))
        })?;

        if let Some(session) = active.remove(tx_id) {
            archived.insert(*tx_id, session);
        }

        Ok(())
    }

    pub(crate) fn admission(
        &self,
        tx_id: TxId,
    ) -> Result<Arc<crate::transaction_admission::TransactionAdmission>, HolonError> {
        let mut admissions =
            self.admissions.lock().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
        Ok(Arc::clone(admissions.entry(tx_id).or_default()))
    }

    /// Drop pools and recovery data only after excluding all active commands.
    pub async fn dispose_transaction(&self, tx_id: &TxId) -> Result<(), HolonError> {
        let session = self.get_client_session(tx_id)?;
        self.admission(*tx_id)?.dispose()?;
        self.discoveries.release_transaction(tx_id)?;
        self.usage_transactions.release_context(*tx_id)?;
        session.context().dispose()?;
        session.cleanup().await?;
        self.active_sessions
            .write()
            .map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?
            .remove(tx_id);
        self.archived_sessions
            .write()
            .map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?
            .remove(tx_id);
        Ok(())
    }

    pub fn space_manager(&self) -> &Arc<HolonSpaceManager> {
        &self.space_manager
    }
}

impl std::fmt::Debug for RuntimeSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let active_count = self.active_sessions.read().map(|g| g.len()).unwrap_or(0);
        let archived_count = self.archived_sessions.read().map(|g| g.len()).unwrap_or(0);

        f.debug_struct("RuntimeSession")
            .field("active_sessions", &active_count)
            .field("archived_sessions", &archived_count)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::any::Any;

    use core_types::{HolonError, HolonId, LocalId, RelationshipName};
    use holons_core::core_shared_objects::{
        Holon, HolonCollection, RelationshipMap, ServiceRoutingPolicy,
    };
    use holons_core::reference_layer::{HolonServiceApi, StagedReference, TransientReference};

    use super::*;

    #[derive(Debug)]
    struct TestHolonService;

    fn unreachable_in_runtime_session_tests<T>() -> Result<T, HolonError> {
        Err(HolonError::NotImplemented("TestHolonService".to_string()))
    }

    impl HolonServiceApi for TestHolonService {
        fn as_any(&self) -> &dyn Any {
            self
        }

        fn commit_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _staged_references: &[StagedReference],
        ) -> Result<TransientReference, HolonError> {
            unreachable_in_runtime_session_tests()
        }

        fn delete_holon_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _local_id: &LocalId,
        ) -> Result<(), HolonError> {
            unreachable_in_runtime_session_tests()
        }

        fn fetch_all_related_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _source_id: &HolonId,
        ) -> Result<RelationshipMap, HolonError> {
            unreachable_in_runtime_session_tests()
        }

        fn fetch_holon_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _id: &HolonId,
        ) -> Result<Holon, HolonError> {
            unreachable_in_runtime_session_tests()
        }

        fn fetch_related_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _source_id: &HolonId,
            _relationship_name: &RelationshipName,
        ) -> Result<HolonCollection, HolonError> {
            unreachable_in_runtime_session_tests()
        }

        fn get_all_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
        ) -> Result<HolonCollection, HolonError> {
            unreachable_in_runtime_session_tests()
        }

        fn load_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _bundle: TransientReference,
        ) -> Result<TransientReference, HolonError> {
            unreachable_in_runtime_session_tests()
        }
    }

    fn build_test_space_manager() -> Arc<HolonSpaceManager> {
        let holon_service: Arc<dyn HolonServiceApi> = Arc::new(TestHolonService);
        HolonSpaceManager::new_with_managers(
            None,
            holon_service,
            None,
            ServiceRoutingPolicy::BlockExternal,
        )
    }

    fn tx_id(value: u64) -> TxId {
        serde_json::from_value(serde_json::json!(value)).expect("tx_id should deserialize")
    }

    fn insert_recovered_transaction(
        session: &RuntimeSession,
        recovered_tx_id: TxId,
    ) -> Arc<ClientSession> {
        let recovered_session = Arc::new(
            ClientSession::recover(
                Arc::clone(session.space_manager()),
                None,
                recovered_tx_id.value().to_string(),
            )
            .expect("recovered session should open"),
        );

        session
            .register_recovered_session(Arc::clone(&recovered_session))
            .expect("recovered session should register");

        recovered_session
    }

    #[test]
    fn recovered_transaction_is_retrievable_from_active_pool() {
        let space_manager = build_test_space_manager();
        let session = RuntimeSession::new(space_manager, None);
        let recovered_tx_id = tx_id(41);

        let recovered_session = insert_recovered_transaction(&session, recovered_tx_id);

        let lookup = session
            .get_transaction(&recovered_tx_id)
            .expect("recovered transaction lookup should succeed");

        assert!(
            Arc::ptr_eq(recovered_session.context(), &lookup),
            "runtime session should return the recovered context stored for the tx"
        );
    }

    #[test]
    fn archived_recovered_transaction_remains_retrievable() {
        let space_manager = build_test_space_manager();
        let session = RuntimeSession::new(space_manager, None);
        let recovered_tx_id = tx_id(77);

        let recovered_session = insert_recovered_transaction(&session, recovered_tx_id);
        session.archive_transaction(&recovered_tx_id).expect("archive should succeed");

        let lookup = session
            .get_transaction(&recovered_tx_id)
            .expect("archived recovered transaction lookup should succeed");

        assert!(
            Arc::ptr_eq(recovered_session.context(), &lookup),
            "archived recovered transaction should still resolve to the original context"
        );
    }

    #[tokio::test]
    async fn begin_transaction_after_recovered_context_uses_higher_tx_id() {
        let space_manager = build_test_space_manager();
        let session = RuntimeSession::new(space_manager, None);
        let recovered_tx_id = tx_id(120);

        insert_recovered_transaction(&session, recovered_tx_id);

        let new_tx_id =
            session.begin_transaction().await.expect("new transaction should open after recovery");

        assert!(
            new_tx_id.value() > recovered_tx_id.value(),
            "new tx_id should advance beyond the recovered tx_id to avoid collisions"
        );
    }
    #[tokio::test]
    async fn disposal_excludes_active_commands_and_releases_pools() {
        let session = RuntimeSession::new(build_test_space_manager(), None);
        let id = session.begin_transaction().await.unwrap();
        let context = session.get_transaction(&id).unwrap();
        let reference = context.mutation().new_holon(Some("retained-request".into())).unwrap();
        let retained: holons_core::HolonReference = reference.clone().into();
        let snapshot = session
            .discoveries
            .retain(
                id,
                map_commands_contract::VisualizerSelectionRequest {
                    value_holder: None,
                    subject: retained.clone(),
                    requested_kind: map_commands_contract::VisualizerKind::Structure,
                    owner: map_commands_contract::VisualizerOwner::Visualizer(retained.clone()),
                    slot: retained.clone(),
                    theme: retained,
                },
                &map_commands_contract::VisualizerDiscovery {
                    candidates: vec![],
                    current_selection: None,
                    ancestry: vec![],
                    stop_reason: map_commands_contract::DiscoveryStopReason::LineageExhausted,
                    snapshot: None,
                },
            )
            .unwrap();
        let admission = session.admission(id).unwrap();
        let lease = admission.enter(false).unwrap();
        assert!(session.dispose_transaction(&id).await.is_err());
        drop(lease);
        session.dispose_transaction(&id).await.unwrap();
        assert!(session.get_transaction(&id).is_err());
        assert!(admission.enter(false).is_err());
        assert_eq!(
            context.lifecycle_state(),
            holons_core::core_shared_objects::transactions::TransactionLifecycleState::Disposed
        );
        assert!(holons_core::ReadableHolon::key(&reference).is_err());
        let destination_id = session.begin_transaction().await.unwrap();
        let destination = session.get_transaction(&destination_id).unwrap();
        assert!(session.discoveries.project(&destination, &snapshot).is_err());
        session.dispose_transaction(&destination_id).await.unwrap();
    }

    #[tokio::test]
    async fn load_admission_requires_preparation_and_never_resets_after_execution() {
        let session = RuntimeSession::new(build_test_space_manager(), None);
        let id = session.begin_transaction().await.unwrap();
        let context = session.get_transaction(&id).unwrap();
        let request = holons_core::HolonReference::Transient(
            context.mutation().new_holon(Some("retained-request".into())).unwrap(),
        );
        let admission = session.admission(id).unwrap();
        let lease = admission.enter(true).unwrap();
        assert!(admission.submit(&request).is_err());
        admission.prepared(request.clone()).unwrap();
        admission.submit(&request).unwrap();
        assert!(admission.submit(&request).is_err());
        assert!(admission.enter(true).is_err());
        assert!(admission.dispose().is_err());
        drop(lease);
        // Non-Complete leaves the transaction open without re-enabling submission.
        assert!(context.is_open());
        assert!(admission.enter(true).is_err());
        assert!(admission.enter(false).is_ok());
        session.dispose_transaction(&id).await.unwrap();
    }
    #[tokio::test]
    async fn rollback_readmits_only_the_original_prepared_load() {
        let session = RuntimeSession::new(build_test_space_manager(), None);
        let id = session.begin_transaction().await.unwrap();
        let context = session.get_transaction(&id).unwrap();
        let request: holons_core::HolonReference =
            context.mutation().new_holon(Some("prepared".into())).unwrap().into();
        let different = context.mutation().new_holon(Some("different".into())).unwrap().into();
        let admission = session.admission(id).unwrap();
        let lease = admission.enter_load().unwrap();
        admission.prepared(request.clone()).unwrap();
        admission.submit(&request).unwrap();
        admission.allow_resubmission_after_abort().unwrap();
        drop(lease);

        assert!(admission.enter(true).is_err());
        let retry = admission.enter_load().unwrap();
        assert!(admission.submit(&different).is_err());
        admission.submit(&request).unwrap();
        drop(retry);
        assert!(admission.enter_load().is_err());
    }

    #[tokio::test]
    async fn competing_submission_claims_have_exactly_one_winner() {
        let session = RuntimeSession::new(build_test_space_manager(), None);
        let id = session.begin_transaction().await.unwrap();
        let context = session.get_transaction(&id).unwrap();
        let request = holons_core::HolonReference::Transient(
            context.mutation().new_holon(Some("submission".into())).unwrap(),
        );
        let admission = session.admission(id).unwrap();
        let _lease = admission.enter(true).unwrap();
        admission.prepared(request.clone()).unwrap();
        let barrier = std::sync::Barrier::new(8);
        let winners = std::thread::scope(|scope| {
            let attempts: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        admission.submit(&request).is_ok()
                    })
                })
                .collect();
            attempts.into_iter().map(|attempt| usize::from(attempt.join().unwrap())).sum::<usize>()
        });
        assert_eq!(winners, 1);
    }
}

#[cfg(test)]
mod environment_change_tests {
    use super::*;
    #[tokio::test]
    async fn environment_change_refuses_staged_and_unknown_work_but_allows_empty_observers() {
        let session = RuntimeSession::new(holons_client::init_client_runtime(None), None);
        let observer = session.begin_transaction().await.unwrap();
        session.ensure_environment_change_safe().unwrap();
        session.archive_transaction(&observer).unwrap();
        let tx = session.begin_transaction().await.unwrap();
        let context = session.get_transaction(&tx).unwrap();
        let transient = context.mutation().new_holon(None).unwrap();
        context.mutation().stage_new_holon(transient).unwrap();
        assert!(session.ensure_environment_change_safe().is_err());
        session.archive_transaction(&tx).unwrap();
        assert!(
            session.ensure_environment_change_safe().is_err(),
            "archiving is retention, not disposal"
        );
        let session = RuntimeSession::new(holons_client::init_client_runtime(None), None);
        let unknown = session.begin_transaction().await.unwrap();
        session.get_transaction(&unknown).unwrap().mark_outcome_unknown();
        assert!(session.ensure_environment_change_safe().is_err());
        session.archive_transaction(&unknown).unwrap();
        assert!(session.ensure_environment_change_safe().is_err());
    }
}
