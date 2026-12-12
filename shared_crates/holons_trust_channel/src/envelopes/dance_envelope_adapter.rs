use core_types::{BaseValue, HolonId, PropertyName, RelationshipName};
use holons_boundary::DanceRequestWire;
use holons_boundary::HolonReferenceWire;
use holons_boundary::envelopes::{DanceEnvelopeRequest, DanceRequestEnvelope};
use holons_boundary::session_state::SessionStateWire;
use holons_core::HolonError;
use holons_core::core_shared_objects::transactions::{TransactionContext, TxId};
use holons_core::core_shared_objects::{Holon, HolonPool, ReadableHolonState};
use holons_core::dances::DanceRequest;
use holons_core::{HolonCollectionHandle, HolonReference};
use std::sync::{Arc, RwLock};

/// Adapter for translating runtime dance requests/responses into envelope transport types.
///
#[derive(Debug, Default)]
pub struct DanceEnvelopeAdapter;

/// Descriptor-registry capture boundary within request envelope construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryCaptureBoundary {
    Started,
    Finished,
}

impl DanceEnvelopeAdapter {
    /// Outbound: project runtime dance request + session into a transport envelope.
    pub fn build_request_envelope(
        context: &Arc<TransactionContext>,
        request: DanceRequest,
    ) -> Result<DanceRequestEnvelope, HolonError> {
        Self::build_request_envelope_with_observer(context, request, &mut |_| {})
    }

    /// Reports registry capture boundaries to the calling transport adapter.
    pub fn build_request_envelope_with_observer(
        context: &Arc<TransactionContext>,
        request: DanceRequest,
        observer: &mut impl FnMut(RegistryCaptureBoundary),
    ) -> Result<DanceRequestEnvelope, HolonError> {
        observer(RegistryCaptureBoundary::Started);
        let descriptor_registry = if request.dance_name.0 == "commit" {
            context
                .descriptor_registry()
                .map(|registry| holons_boundary::DescriptorRegistryWire::capture(&registry))
                .transpose()?
                .flatten()
        } else {
            None
        };
        observer(RegistryCaptureBoundary::Finished);
        let request_wire = DanceRequestWire::from(&request);
        let session = Some(Self::attach_session_state(context)?);
        Ok(DanceRequestEnvelope {
            lineage_registry: None,
            visualizer_evaluations: None,
            request: DanceEnvelopeRequest::Legacy(request_wire),
            session,
            descriptor_registry,
        })
    }

    /// Outbound: serializes staged and transient state into a wire payload.
    pub(crate) fn attach_session_state(
        context: &Arc<TransactionContext>,
    ) -> Result<SessionStateWire, HolonError> {
        SessionStateWire::from_context(context)
    }
}

/// Holds returned state independently until the mandatory result has been checked.
pub(crate) struct ReturnedDanceState {
    tx_id: TxId,
    staged: HolonPool,
    transient: HolonPool,
    space_id: Option<HolonId>,
    bootstrap: bool,
}

impl ReturnedDanceState {
    pub(crate) fn bind(
        context: &Arc<TransactionContext>,
        state: Option<SessionStateWire>,
    ) -> Result<Self, HolonError> {
        let state = state.ok_or_else(|| HolonError::InvalidWireFormat {
            wire_type: "InternalDanceResponseEnvelope".to_string(),
            reason: "Missing SessionStateWire".to_string(),
        })?;
        let response_tx_id = state
            .get_tx_id()
            .ok_or_else(|| HolonError::InvalidParameter("SessionState missing tx_id".into()))?;
        if response_tx_id != context.tx_id() {
            return Err(HolonError::CrossTransactionReference {
                reference_kind: "SessionState".to_string(),
                reference_id: format!("TxId={}", response_tx_id.value()),
                reference_tx: response_tx_id.value(),
                context_tx: context.tx_id().value(),
            });
        }
        let space_id = state
            .get_local_space_holon_wire()
            .as_ref()
            .map(space_holon_id_from_wire_reference)
            .transpose()?;
        let staged = state.get_staged_holons().clone().bind(context)?;
        let transient = state.get_transient_holons().clone().bind(context)?;
        let bootstrap = context.is_bootstrap_provisioning();
        if bootstrap {
            let Some(HolonReference::Staged(space)) = context.get_space_holon()? else {
                return Err(HolonError::InvalidState(
                    "Missing original bootstrap designation".into(),
                ));
            };
            if !state.is_bootstrap_provisioning()
                || state.bootstrap_space() != space_id.is_none().then(|| (&space).into())
            {
                return Err(HolonError::InvalidState(
                    "Inconsistent returned bootstrap designation".into(),
                ));
            }
        }
        Ok(Self { tx_id: response_tx_id, staged, transient, space_id, bootstrap })
    }

    pub(crate) fn adopt(
        self,
        context: &Arc<TransactionContext>,
        complete: bool,
    ) -> Result<(), HolonError> {
        if let Some(HolonReference::Staged(space)) = context.get_space_holon()? {
            let candidate = self.staged.get_holon_by_id(&space.temporary_id())?;
            let candidate =
                candidate.read().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
            let Holon::Staged(staged) = &*candidate else {
                return Err(HolonError::InvalidState(
                    "Bootstrap candidate missing from Nursery".into(),
                ));
            };
            use holons_core::core_shared_objects::holon::StagedState;
            let valid = match (complete, staged.get_staged_state()) {
                (true, StagedState::Committed(id)) => self.space_id == Some(HolonId::Local(id)),
                (false, StagedState::ForCreate) => self.space_id.is_none(),
                _ => false,
            };
            if !valid || staged.versioned_source_id_ref().is_some() {
                return Err(HolonError::InvalidState(
                    "Returned Space disagrees with bootstrap publication".into(),
                ));
            }
        }

        context.adopt_dance_state(self.staged, self.transient, self.space_id)
    }

    fn response_holon(&self, reference: &HolonReference) -> Result<Arc<RwLock<Holon>>, HolonError> {
        let HolonReference::Transient(reference) = reference else {
            return Err(HolonError::InvalidType(
                "Expected a transient persistence response".into(),
            ));
        };
        if reference.tx_id() != self.tx_id {
            return Err(HolonError::InvalidHolonReference(
                "Persistence result must belong to the returning transaction".into(),
            ));
        }
        self.transient.get_holon_by_id(&reference.temporary_id())
    }

    /// Checks the mandatory result against returned pools before adoption. The guest
    /// executor validates the canonical response descriptor against its dance contract.
    pub(crate) fn publication_completed(
        &self,
        reference: &HolonReference,
        load: bool,
        canonical: bool,
    ) -> Result<bool, HolonError> {
        let response = self.response_holon(reference)?;
        if canonical {
            let descriptors = response_members(&response, "DescribedBy")?;
            match descriptors.as_slice() {
                [HolonReference::Smart(_)] => {}
                [HolonReference::Transient(descriptor)] if descriptor.tx_id() == self.tx_id => {
                    self.transient.get_holon_by_id(&descriptor.temporary_id())?;
                }
                [HolonReference::Staged(descriptor)] if descriptor.tx_id() == self.tx_id => {
                    self.staged.get_holon_by_id(&descriptor.temporary_id())?;
                }
                _ => {
                    return Err(HolonError::InvalidType(
                        "Expected one canonical persistence response descriptor".into(),
                    ));
                }
            }
        }
        if load {
            let status = response_status(&response, "LoadCommitStatus")?;
            let complete = match status.as_str() {
                "Skipped" => {
                    if response_members(&response, "LoadCommitResponse")?.is_empty() {
                        return Ok(false);
                    }
                    return Err(HolonError::InvalidParameter(
                        "Skipped load includes a Commit result".into(),
                    ));
                }
                "Complete" => true,
                "Rejected" => false,
                _ => return Err(HolonError::InvalidParameter("Invalid LoadCommitStatus".into())),
            };
            let commit = self.related_response(&response, "LoadCommitResponse")?;
            if commit_completed(&commit)? != complete {
                return Err(HolonError::InvalidParameter(
                    "LoadCommitStatus disagrees with LoadCommitResponse".into(),
                ));
            }
            if complete && self.bootstrap {
                let published = response_members(&commit, "SavedHolons")?;
                if published
                    .iter()
                    .filter(|member| {
                        matches!(member, HolonReference::Smart(saved)
                    if Some(saved.holon_id()) == self.space_id)
                    })
                    .count()
                    != 1
                {
                    return Err(HolonError::InvalidState(
                        "Bootstrap must publish its designated Space exactly once".into(),
                    ));
                }
            }
            Ok(complete)
        } else if canonical {
            let commit = self.related_response(&response, "ResponseBody")?;
            commit_completed(&commit)
        } else {
            commit_completed(&response)
        }
    }

    fn related_response(
        &self,
        response: &RwLock<Holon>,
        relationship: &str,
    ) -> Result<Arc<RwLock<Holon>>, HolonError> {
        let members = response_members(response, relationship)?;
        let [body] = members.as_slice() else {
            return Err(HolonError::InvalidType(format!("Expected one {relationship} result")));
        };
        self.response_holon(body)
    }
}

fn response_status(response: &RwLock<Holon>, property: &str) -> Result<String, HolonError> {
    let response =
        response.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
    if !matches!(&*response, Holon::Transient(_)) {
        return Err(HolonError::InvalidType(
            "Persistence response pool entry is not transient".into(),
        ));
    }
    match response.property_value(&PropertyName(property.into()))? {
        Some(BaseValue::StringValue(value)) => Ok(value.0),
        _ => Err(HolonError::InvalidParameter(format!("Missing or invalid {property}"))),
    }
}

fn commit_completed(response: &RwLock<Holon>) -> Result<bool, HolonError> {
    let complete = match response_status(response, "CommitRequestStatus")?.as_str() {
        "Complete" => true,
        "Rejected" => false,
        _ => return Err(HolonError::InvalidParameter("Invalid CommitRequestStatus".into())),
    };
    let saved = response_collection(response, "SavedHolons")?;
    let saved = saved.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
    let saved = saved.get_members();
    if (!complete && !saved.is_empty())
        || saved.iter().any(|reference| !matches!(reference, HolonReference::Smart(_)))
    {
        return Err(HolonError::InvalidType("Invalid SavedHolons in CommitResponse".into()));
    }
    Ok(complete)
}

fn response_members(
    response: &RwLock<Holon>,
    relationship: &str,
) -> Result<Vec<HolonReference>, HolonError> {
    let collection = response_collection(response, relationship)?;
    let collection =
        collection.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
    Ok(collection.get_members().clone())
}

fn response_collection(
    response: &RwLock<Holon>,
    relationship: &str,
) -> Result<HolonCollectionHandle, HolonError> {
    response
        .read()
        .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?
        .related_holons(&RelationshipName(relationship.into()))
}

// TEMPORARY: remove once SessionState stores HolonId directly
/// Extracts the persisted holon id from a wire reference suitable for anchoring the space holon.
///
/// The space holon must always be persisted, so only SmartReferenceWire is accepted.
fn space_holon_id_from_wire_reference(
    reference_wire: &HolonReferenceWire,
) -> Result<HolonId, HolonError> {
    match reference_wire {
        HolonReferenceWire::Smart(smart_wire) => Ok(smart_wire.holon_id().clone()),
        other => Err(HolonError::InvalidHolonReference(format!(
            "Space holon must be a SmartReferenceWire; got {:?}",
            other
        ))),
    }
}
