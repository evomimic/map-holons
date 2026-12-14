use async_trait::async_trait;
use holons_core::core_shared_objects::transactions::TransactionContext;
use holons_core::dances::{DanceRequest, DanceResponse};
use std::sync::Arc;
use std::time::Instant;
use tracing::{debug, info};

use crate::dance_envelope_transport::DanceEnvelopeTransport;
use crate::envelopes::dance_envelope_adapter::{
    DanceEnvelopeAdapter, RegistryCaptureBoundary, ReturnedDanceState,
};
use holons_boundary::envelopes::DanceEnvelopeResponse;
use holons_core::HolonError;
use holons_core::dances::dance_initiator::DanceInitiator;
use holons_core::dances::{ResponseBody, ResponseStatusCode};

/// The TrustChannel coordinates envelope flow for outbound and inbound Dances.
///
/// It wraps an inner envelope transport backend and applies runtime <-> envelope
/// conversion before and after the core invocation.
#[derive(Debug, Clone)]
pub struct TrustChannel {
    backend: std::sync::Arc<dyn DanceEnvelopeTransport + Send + Sync>,
}

impl TrustChannel {
    /// Constructs a new TrustChannel around a backend envelope transport.
    pub fn new(backend: std::sync::Arc<dyn DanceEnvelopeTransport + Send + Sync>) -> Self {
        Self { backend }
    }
}

/// Effects are authoritative persistence evidence, independent of optional cache
/// products. Missing effects after a potentially mutating dispatch are uncertain.
fn reconcile_lineage_effects(
    context: &Arc<TransactionContext>,
    effects: Option<Vec<core_types::LineageId>>,
    may_persist: bool,
) {
    let registry = context.lineage_registry();
    if let Some(roots) = effects {
        for root in roots {
            if let Err(error) = registry.invalidate(&root) {
                tracing::warn!("Lineage persistence invalidation failed: {error}");
            }
        }
    } else if may_persist {
        if let Err(error) = registry.invalidate_all() {
            tracing::warn!("Uncertain persistence invalidation failed: {error}");
        }
    }
}

fn outcome_unknown(error: HolonError) -> HolonError {
    match error {
        HolonError::PersistenceOutcomeUnknown(_) => error,
        other => HolonError::PersistenceOutcomeUnknown(other.to_string()),
    }
}

fn confirmed_no_publication(error: &HolonError) -> bool {
    matches!(error, HolonError::PersistenceNotExecuted(_) | HolonError::CommitAborted { .. })
}

#[async_trait]
impl DanceInitiator for TrustChannel {
    async fn initiate_dance(
        &self,
        context: &Arc<TransactionContext>,
        request: DanceRequest,
    ) -> DanceResponse {
        let consumes_lineage =
            matches!(request.dance_name.0.as_str(), "resolve_lineage" | "refresh_lineage");
        let is_commit = request.dance_name.0 == "commit";
        let is_load_holons = request.dance_name.0 == "load_holons";
        let atomic = is_commit || is_load_holons;
        let delete = request.dance_name.0 == "delete_holon";
        let mut attempt = match atomic.then(|| context.begin_persistence_attempt()).transpose() {
            Ok(attempt) => attempt,
            Err(error) => return DanceResponse::from_error(error),
        };
        let total_started_at = Instant::now();
        // --- Outbound runtime -> envelope -----------------------------------------
        let request_envelope_started_at = Instant::now();
        let mut capture_started = None;
        let mut request_envelope = match DanceEnvelopeAdapter::build_request_envelope_with_observer(
            &context,
            request,
            &mut |boundary| {
                if !is_commit {
                    return;
                }
                match boundary {
                    RegistryCaptureBoundary::Started => capture_started = Some(Instant::now()),
                    RegistryCaptureBoundary::Finished => {
                        if let Some(started) = capture_started.take() {
                            info!(
                                "[commit-registry-capture] elapsed_us={}",
                                started.elapsed().as_micros()
                            );
                        }
                    }
                }
            },
        ) {
            Ok(envelope) => envelope,
            Err(error) if atomic => {
                return DanceResponse::from_error(HolonError::PersistenceNotExecuted(Box::new(
                    error,
                )));
            }
            Err(error) => return DanceResponse::from_error(error),
        };
        let lineage_basis = if consumes_lineage {
            let started = Instant::now();
            match holons_boundary::LineageRegistryWire::capture(&context.lineage_registry()) {
                Ok((basis, wire)) => {
                    info!(
                        "[lineage-registry-capture] population={} capture_us={}",
                        context.lineage_registry().population().unwrap_or_default(),
                        started.elapsed().as_micros()
                    );
                    request_envelope.lineage_registry = Some(wire);
                    Some(basis)
                }
                Err(error) => return DanceResponse::from_error(error),
            }
        } else {
            None
        };
        let request_envelope_millis = request_envelope_started_at.elapsed().as_millis();

        debug!("TrustChannel::initiate_dance() — prepared envelope request");

        // --- Transmit via backend --------------------------------------------
        let backend_started_at = Instant::now();
        if let Some(attempt) = &mut attempt {
            attempt.dispatch();
        }
        let response_envelope = match self.backend.initiate_dance_envelope(request_envelope).await {
            Ok(envelope) => envelope,
            Err(error) => {
                if let Some(attempt) = &mut attempt {
                    if confirmed_no_publication(&error) {
                        attempt.settle();
                    } else {
                        return DanceResponse::from_error(outcome_unknown(error));
                    }
                }
                reconcile_lineage_effects(context, None, delete);
                return DanceResponse::from_error(error);
            }
        };
        let backend_millis = backend_started_at.elapsed().as_millis();

        // Validate the mandatory response against the returned pools before replacing host state.
        let response_binding_started_at = Instant::now();
        let returned_lineage = response_envelope.lineage_registry;
        let adoption = (|| {
            let DanceEnvelopeResponse::Legacy(wire) = response_envelope.response else {
                return Err(HolonError::InvalidParameter("Expected legacy Dance response".into()));
            };
            let mut response = wire.bind(context)?;
            let state = ReturnedDanceState::bind(context, response_envelope.session)?;
            let mut complete = false;
            if atomic {
                let ResponseBody::HolonReference(reference) = &response.body else {
                    return Err(response.error.unwrap_or_else(|| {
                        HolonError::InvalidType(
                            "Persistence response is missing its mandatory result".into(),
                        )
                    }));
                };
                if response.status_code != ResponseStatusCode::OK || response.error.is_some() {
                    return Err(HolonError::InvalidParameter(
                        "Unsuccessful persistence envelope".into(),
                    ));
                }
                complete = state.publication_completed(reference, is_load_holons, false)?;
            }

            state.adopt(context, complete)?;
            if complete {
                context.accept_publication()?;
            }
            if let Some(attempt) = &mut attempt {
                attempt.settle();
            }
            if complete || !atomic {
                reconcile_lineage_effects(
                    context,
                    response_envelope.lineage_invalidations,
                    complete || delete,
                );
            }
            // Both validated Commit dispositions can return saved descriptor products.
            if is_commit {
                if let Some(registry) = response_envelope.descriptor_registry {
                    let started = Instant::now();
                    match registry.bind_return(context) {
                        Ok(products) => response.returned_descriptor_products = products,
                        Err(error) => {
                            tracing::warn!("Discarding invalid Commit registry return: {error}")
                        }
                    }
                    info!(
                        "[commit-registry-return-binding] elapsed_us={}",
                        started.elapsed().as_micros()
                    );
                }
            }
            Ok(response)
        })();
        let response = match adoption {
            Ok(response) => response,
            Err(error) if atomic => return DanceResponse::from_error(outcome_unknown(error)),
            Err(error) => {
                reconcile_lineage_effects(context, None, delete);
                return DanceResponse::from_error(error);
            }
        };
        if let (Some(basis), Some(wire)) = (lineage_basis, returned_lineage) {
            // Domain hydration and persisted invalidation precede optional adoption.
            let started = Instant::now();
            match wire
                .bind(context)
                .and_then(|candidate| context.lineage_registry().adopt(&basis, &candidate))
            {
                Ok(adopted) => info!(
                    "[lineage-registry-return] adopted={} binding_merge_us={}",
                    adopted,
                    started.elapsed().as_micros()
                ),
                Err(error) => {
                    tracing::warn!("Discarding optional lineage registry return: {error}")
                }
            }
        }
        let response_binding_millis = response_binding_started_at.elapsed().as_millis();

        if consumes_lineage {
            info!(
                "[lineage-resolution] request_envelope_us={} backend_us={} response_binding_ms={} total_us={}",
                request_envelope_millis * 1000,
                backend_millis * 1000,
                response_binding_millis,
                total_started_at.elapsed().as_micros()
            );
        }
        if is_load_holons {
            info!(
                "[PERF-688] trust_channel: request_envelope_ms={} backend_ms={} response_binding_ms={} total_ms={}",
                request_envelope_millis,
                backend_millis,
                response_binding_millis,
                total_started_at.elapsed().as_millis(),
            );
        }

        debug!("TrustChannel::initiate_dance() — got response: {:?}", response.summarize());
        response
    }
    async fn initiate_invocation(
        &self,
        context: &Arc<TransactionContext>,
        invocation: holons_core::dances::DanceInvocation,
    ) -> Result<holons_core::HolonReference, holons_core::HolonError> {
        use holons_boundary::HolonReferenceWire;
        use holons_boundary::envelopes::{DanceEnvelopeRequest, DanceRequestEnvelope};
        let invocation_name = invocation.dance_name()?.to_string();
        let composition = invocation_name == "ResolveComposition";
        let load = invocation_name == "LoadHolons";
        let atomic = load || invocation_name == "Commit";
        let delete = invocation_name == "DeleteHolon";
        let mut attempt = atomic.then(|| context.begin_persistence_attempt()).transpose()?;
        let evaluations = if composition { context.visualizer_evaluations() } else { None };
        // Capture is clock-free and performs no source graph reads inside this async boundary.
        let carrier = evaluations
            .as_ref()
            .map(|r| holons_boundary::VisualizerEvaluationsWire::capture(r))
            .transpose()?;
        let envelope = DanceRequestEnvelope {
            lineage_registry: None,
            visualizer_evaluations: carrier,
            descriptor_registry: None,
            request: DanceEnvelopeRequest::Invocation {
                invocation: HolonReferenceWire::from(invocation.as_holon_reference()),
                atomic_persistence: atomic,
            },
            session: Some(DanceEnvelopeAdapter::attach_session_state(context).map_err(
                |error| {
                    if atomic { HolonError::PersistenceNotExecuted(Box::new(error)) } else { error }
                },
            )?),
        };
        if let Some(attempt) = &mut attempt {
            attempt.dispatch();
        }
        let response = match self.backend.initiate_dance_envelope(envelope).await {
            Ok(response) => response,
            Err(error) => {
                if let Some(attempt) = &mut attempt {
                    if confirmed_no_publication(&error) {
                        attempt.settle();
                    } else {
                        return Err(outcome_unknown(error));
                    }
                }
                reconcile_lineage_effects(context, None, delete);
                return Err(error);
            }
        };
        if atomic {
            let adoption = (|| {
                let DanceEnvelopeResponse::Reference { result } = response.response else {
                    return Err(HolonError::InvalidParameter(
                        "Expected canonical persistence response".into(),
                    ));
                };
                let result = result?.bind(context)?;
                let state = ReturnedDanceState::bind(context, response.session)?;
                let complete = state.publication_completed(&result, load, true)?;
                state.adopt(context, complete)?;
                if complete {
                    context.accept_publication()?;
                }
                if let Some(attempt) = &mut attempt {
                    attempt.settle();
                }
                if complete {
                    reconcile_lineage_effects(context, response.lineage_invalidations, true);
                }
                Ok(result)
            })();
            return adoption.map_err(outcome_unknown);
        }
        let state = ReturnedDanceState::bind(context, response.session)?;
        // Ordinary dances can return local diagnostic evidence after a failed execution.
        state.adopt(context, false)?;
        reconcile_lineage_effects(context, response.lineage_invalidations, delete);
        match response.response {
            DanceEnvelopeResponse::Reference { result } => {
                let result = result?.bind(context)?;
                if let Some(registry) = evaluations {
                    let returned = response
                        .visualizer_evaluations
                        .ok_or_else(|| {
                            HolonError::InvalidParameter(
                                "Composition response omitted evaluation carrier".into(),
                            )
                        })?
                        .bind(context)?;
                    registry.adopt(&returned)?;
                } else if response.visualizer_evaluations.is_some() {
                    return Err(HolonError::InvalidParameter(
                        "Unrequested evaluation carrier".into(),
                    ));
                }
                Ok(result)
            }
            _ => Err(HolonError::InvalidParameter("Expected canonical Dance response".into())),
        }
    }
}

#[cfg(test)]
mod tests;
