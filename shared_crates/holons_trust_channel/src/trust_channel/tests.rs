//! Response adoption for persistence dances: which returned state the host adopts,
//! which lifecycle state it enters, and which cache effects it applies.

use crate::{DanceEnvelopeTransport, TrustChannel};
use core_types::{HolonError, HolonId, LineageId, LocalId, RelationshipName};
use holons_boundary::envelopes::{
    DanceEnvelopeResponse, DanceRequestEnvelope, DanceResponseEnvelope,
};
use holons_boundary::{
    DanceResponseWire, DescriptorRegistryWire, ResponseBodyWire, SessionStateWire,
};
use holons_core::core_shared_objects::space_manager::HolonSpaceManager;
use holons_core::core_shared_objects::transactions::{
    TransactionContext, TransactionLifecycleState, TxId,
};
use holons_core::core_shared_objects::{Holon, HolonCollection, RelationshipMap};
use holons_core::dances::dance_initiator::DanceInitiator;
use holons_core::dances::{DanceRequest, DanceType, RequestBody, ResponseStatusCode};
use holons_core::{
    HolonReference, HolonServiceApi, ReadableHolon, ServiceRoutingPolicy, StagedReference,
    TransientReference, WritableHolon,
};
use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

/// Holon service for contexts whose state lives only in their transient and staged pools.
/// Every storage operation fails, so a test cannot silently reach persistence.
#[derive(Debug)]
struct PoolOnlyService;

fn no_storage<T>() -> Result<T, HolonError> {
    Err(HolonError::NotImplemented("PoolOnlyService storage".into()))
}

impl HolonServiceApi for PoolOnlyService {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn commit_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &[StagedReference],
    ) -> Result<TransientReference, HolonError> {
        no_storage()
    }
    fn delete_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &LocalId,
    ) -> Result<(), HolonError> {
        no_storage()
    }
    fn fetch_all_related_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
    ) -> Result<RelationshipMap, HolonError> {
        no_storage()
    }
    fn fetch_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
    ) -> Result<Holon, HolonError> {
        no_storage()
    }
    fn fetch_related_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
        _: &RelationshipName,
    ) -> Result<HolonCollection, HolonError> {
        no_storage()
    }
    fn get_all_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
    ) -> Result<HolonCollection, HolonError> {
        no_storage()
    }
    fn load_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: TransientReference,
    ) -> Result<TransientReference, HolonError> {
        no_storage()
    }
}

fn pool_only_space() -> Arc<HolonSpaceManager> {
    HolonSpaceManager::new_with_managers(
        None,
        Arc::new(PoolOnlyService),
        None,
        ServiceRoutingPolicy::BlockExternal,
    )
}

fn open_context() -> Arc<TransactionContext> {
    let space = pool_only_space();
    space.get_transaction_manager().open_public_transaction(space.clone()).unwrap()
}

/// Polls a future whose transport replies without suspending.
fn ready<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("test transport must complete synchronously"),
    }
}

#[derive(Debug)]
struct Reply(Result<DanceResponseEnvelope, HolonError>);

#[async_trait::async_trait]
impl DanceEnvelopeTransport for Reply {
    async fn initiate_dance_envelope(
        &self,
        _: DanceRequestEnvelope,
    ) -> Result<DanceResponseEnvelope, HolonError> {
        self.0.clone()
    }
}

#[test]
fn load_adoption_requires_consistent_commit_evidence() {
    for (status, commit_status, expected) in [
        ("Complete", Some("Complete"), TransactionLifecycleState::Committed),
        ("Rejected", Some("Rejected"), TransactionLifecycleState::Open),
        ("Skipped", None, TransactionLifecycleState::Open),
        ("Complete", None, TransactionLifecycleState::OutcomeUnknown),
        ("Complete", Some("Rejected"), TransactionLifecycleState::OutcomeUnknown),
        ("Skipped", Some("Complete"), TransactionLifecycleState::OutcomeUnknown),
    ] {
        let context = open_context();
        let draft = context.mutation().new_holon(Some("host draft".into())).unwrap();
        let pre_call_pool = context.export_transient_holons().unwrap();
        let mut result = context.mutation().new_holon(Some("load result".into())).unwrap();
        result.with_property_value("LoadCommitStatus", status).unwrap();
        if let Some(commit_status) = commit_status {
            let mut commit = context.mutation().new_holon(None).unwrap();
            commit.with_property_value("CommitRequestStatus", commit_status).unwrap();
            result.add_related_holons("LoadCommitResponse", vec![commit.into()]).unwrap();
        }
        let state = SessionStateWire::from_context(&context).unwrap();
        context.import_transient_holons(pre_call_pool).unwrap();
        let trust = TrustChannel::new(Arc::new(Reply(Ok(DanceResponseEnvelope {
            session: Some(state),
            response: DanceEnvelopeResponse::Legacy(DanceResponseWire {
                status_code: ResponseStatusCode::OK,
                description: "returned load state".into(),
                error: None,
                body: ResponseBodyWire::HolonReference(HolonReference::from(result.clone()).into()),
                descriptor: None,
            }),
            lineage_invalidations: Some(Vec::new()),
            descriptor_registry: None,
            lineage_registry: None,
            visualizer_evaluations: None,
        }))));

        let response = ready(trust.initiate_dance(
            &context,
            DanceRequest::new("load_holons".into(), DanceType::Standalone, RequestBody::None),
        ));
        let unknown = expected == TransactionLifecycleState::OutcomeUnknown;
        assert_eq!(context.lifecycle_state(), expected, "{status}/{commit_status:?}");
        assert_eq!(result.key().is_ok(), !unknown);
        assert_eq!(draft.key().unwrap(), Some("host draft".into()));
        if unknown {
            assert!(matches!(response.error, Some(HolonError::PersistenceOutcomeUnknown(_))));
        } else {
            assert!(response.error.is_none());
        }
    }
}

#[test]
fn publication_evidence_controls_host_adoption_and_invalidation() {
    let owner_space = pool_only_space();
    let owner = owner_space
        .get_transaction_manager()
        .open_private_restricted_cache_read_transaction_with_id(
            owner_space.clone(),
            TxId::from_str("400").unwrap(),
        )
        .unwrap();
    let registry_root = owner.mutation().new_holon(None).unwrap();
    let registry_return = DescriptorRegistryWire {
        root: registry_root.temporary_id(),
        owner: SessionStateWire::from_context(&owner).unwrap(),
    };
    owner.dispose().unwrap();

    for case in ["Complete", "Rejected", "Abort", "Unsent", "Unusable", "ErrorEnvelope"] {
        let context = open_context();
        let retained = context.mutation().new_holon(Some("host draft".into())).unwrap();
        let pre_call_pool = context.export_transient_holons().unwrap();
        let mut result = context.mutation().new_holon(Some("guest result".into())).unwrap();
        result
            .with_property_value(
                "CommitRequestStatus",
                if case == "Rejected" { "Rejected" } else { "Complete" },
            )
            .unwrap();
        let state = SessionStateWire::from_context(&context).unwrap();
        context.import_transient_holons(pre_call_pool).unwrap();
        let root = LineageId(LocalId(vec![1]));
        let lineage_registry = context.lineage_registry();
        let abort = HolonError::CommitAborted {
            error: Box::new(HolonError::CommitFailure("fixture".into())),
            candidate: None,
        };
        let reply = match case {
            "Abort" => Err(abort.clone()),
            "Unsent" => Err(HolonError::PersistenceNotExecuted(Box::new(
                HolonError::ServiceNotAvailable("fixture".into()),
            ))),
            _ => Ok(DanceResponseEnvelope {
                session: Some(state),
                response: DanceEnvelopeResponse::Legacy(DanceResponseWire {
                    status_code: ResponseStatusCode::OK,
                    description: "returned state".into(),
                    error: (case == "ErrorEnvelope").then_some(abort.clone()),
                    body: if case == "Unusable" {
                        ResponseBodyWire::None
                    } else {
                        ResponseBodyWire::HolonReference(
                            HolonReference::from(result.clone()).into(),
                        )
                    },
                    descriptor: None,
                }),
                lineage_invalidations: Some(vec![root.clone()]),
                descriptor_registry: Some(registry_return.clone()),
                lineage_registry: None,
                visualizer_evaluations: None,
            }),
        };
        let trust = TrustChannel::new(Arc::new(Reply(reply)));
        let session_before = context.space_read_handle().session().unwrap();
        let response = ready(trust.initiate_dance(
            &context,
            DanceRequest::new("commit".into(), DanceType::Standalone, RequestBody::None),
        ));
        assert_eq!(
            lineage_registry.invalidated_lineages().unwrap(),
            if case == "Complete" { vec![root] } else { vec![] }
        );
        let (expected_state, adopted) = match case {
            "Complete" => (TransactionLifecycleState::Committed, true),
            "Rejected" => (TransactionLifecycleState::Open, true),
            "Unusable" | "ErrorEnvelope" => (TransactionLifecycleState::OutcomeUnknown, false),
            _ => (TransactionLifecycleState::Open, false),
        };
        assert_eq!(context.lifecycle_state(), expected_state, "{case}");
        assert_eq!(result.key().is_ok(), adopted, "{case}");
        assert_eq!(response.returned_descriptor_products.is_some(), adopted, "{case}");
        assert_eq!(retained.key().unwrap(), Some("host draft".into()));
        assert_eq!(
            session_before.check_active().is_err(),
            expected_state == TransactionLifecycleState::OutcomeUnknown,
        );
        match case {
            "Abort" => assert_eq!(response.error, Some(abort)),
            "Unsent" => {
                assert!(matches!(response.error, Some(HolonError::PersistenceNotExecuted(_))))
            }
            "Unusable" | "ErrorEnvelope" => {
                assert!(matches!(response.error, Some(HolonError::PersistenceOutcomeUnknown(_))))
            }
            _ => assert!(response.error.is_none()),
        }
    }
}
