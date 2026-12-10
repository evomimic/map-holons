use holons_core::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry;
use std::sync::Arc;

use hdk::prelude::*;

use crate::dances_guest::dancer::dispatch_dance;
use crate::guest_context::init_guest_context_with_registry;

use base_types::MapString;
use core_types::{HolonError, HolonId};
use holons_boundary::envelopes::{
    DanceEnvelopeRequest, DanceEnvelopeResponse, DanceRequestEnvelope, DanceResponseEnvelope,
};
use holons_boundary::session_state::{SerializableHolonPool, SessionStateWire};
use holons_boundary::{DanceRequestWire, DanceResponseWire, HolonReferenceWire, ResponseBodyWire};
use holons_core::{
    core_shared_objects::transactions::TransactionContext, dances::ResponseStatusCode,
};

/// Adapter entrypoint for the internal dance envelope.
///
/// This function is responsible for ingress binding, runtime dispatch, and egress projection.
#[hdk_extern]
pub fn dance_adapter(envelope: DanceRequestEnvelope) -> ExternResult<DanceResponseEnvelope> {
    let DanceRequestEnvelope {
        request,
        session,
        descriptor_registry,
        visualizer_evaluations,
        lineage_registry,
    } = envelope;
    if lineage_registry.is_some()
        && !matches!(&request, DanceEnvelopeRequest::Legacy(r) if matches!(r.dance_name.0.as_str(), "resolve_lineage" | "refresh_lineage"))
    {
        return Ok(create_error_response_envelope(
            HolonError::InvalidParameter("Lineage carrier requires a consuming operation".into()),
            session,
        ));
    }
    if descriptor_registry.is_some()
        && !matches!(&request, DanceEnvelopeRequest::Legacy(request) if request.dance_name.0 == "commit")
    {
        return Ok(create_error_response_envelope(
            HolonError::InvalidParameter("Registry transaction state is Commit-only".into()),
            session,
        ));
    }
    let request = match request {
        DanceEnvelopeRequest::Invocation { invocation } => {
            return Ok(execute_invocation_envelope(invocation, session, visualizer_evaluations))
        }
        DanceEnvelopeRequest::Legacy(request) => request,
    };
    if visualizer_evaluations.is_some() {
        return Ok(create_error_response_envelope(
            HolonError::InvalidParameter(
                "Evaluation carrier requires canonical composition".into(),
            ),
            session,
        ));
    }
    let dance_name = request.dance_name.clone();
    let is_load_holons = dance_name.0 == "load_holons";
    let total_started_at = performance_timestamp_micros();

    // ---- ingress validation ----
    let validation_started_at = performance_timestamp_micros();
    if let Err(status_code) = validate_request(&request) {
        let response_wire = DanceResponseWire {
            status_code,
            description: MapString("Invalid Request".to_string()),
            error: None,
            body: ResponseBodyWire::None,
            descriptor: None,
        };

        return Ok(DanceResponseEnvelope {
            lineage_invalidations: None,
            lineage_registry: None,
            visualizer_evaluations: None,
            descriptor_registry: None,
            response: DanceEnvelopeResponse::Legacy(response_wire),
            session,
        });
    }
    let validation_micros = elapsed_micros(validation_started_at);

    // ---- context hydration ----
    let session_state = match session.as_ref() {
        Some(state) => state,
        None => {
            let error = HolonError::InvalidWireFormat {
                wire_type: "InternalDanceRequestEnvelope".to_string(),
                reason: "Missing SessionStateWire".to_string(),
            };
            return Ok(create_error_response_envelope(error, session));
        }
    };

    let hydration_started_at = performance_timestamp_micros();
    let (context, _registry) = match initialize_context_from_session_state(
        session_state,
        descriptor_registry,
        dance_name.0 == "commit",
        dance_name.0 == "discover_local_holon_space"
            && matches!(request.dance_type, holons_boundary::DanceTypeWire::Standalone)
            && matches!(request.body, holons_boundary::RequestBodyWire::None),
    ) {
        Ok(ctx) => ctx,
        Err(error) => return Ok(create_error_response_envelope(error, session)),
    };
    let _lineage_owner = if let Some(wire) = lineage_registry {
        match wire.bind(&context) {
            Ok(registry) => {
                context.attach_lineage_registry(registry.clone());
                Some(registry)
            }
            Err(error) => return Ok(create_error_response_envelope(error, session)),
        }
    } else if matches!(
        dance_name.0.as_str(),
        "resolve_lineage" | "refresh_lineage" | "commit" | "load_holons" | "delete_holon"
    ) {
        Some(context.lineage_registry())
    } else {
        None
    };
    let hydration_micros = elapsed_micros(hydration_started_at);

    // ---- bind wire -> runtime ----
    let request_binding_started_at = performance_timestamp_micros();
    let bound_request = match request.bind(&context) {
        Ok(bound) => bound,
        Err(error) => return Ok(create_error_response_envelope(error, session)),
    };
    let request_binding_micros = elapsed_micros(request_binding_started_at);

    // ---- dispatch ----
    let dispatch_started_at = performance_timestamp_micros();
    let response_runtime = dispatch_dance(&context, bound_request);
    let dispatch_micros = elapsed_micros(dispatch_started_at);

    // ---- project runtime -> wire ----
    let response_projection_started_at = performance_timestamp_micros();
    let response_wire = DanceResponseWire::from(&response_runtime);
    let response_projection_micros = elapsed_micros(response_projection_started_at);

    // ---- export session state ----
    let session_export_started_at = performance_timestamp_micros();
    let response_session = restore_session_state_from_context(&context);
    let session_export_micros = elapsed_micros(session_export_started_at);

    let descriptor_registry = if dance_name.0 == "commit" {
        let started = performance_timestamp_micros();
        let captured = context.descriptor_registry().and_then(|registry| {
            match holons_boundary::DescriptorRegistryWire::capture(&registry) {
                Ok(snapshot) => snapshot,
                Err(error) => {
                    warn!("Commit registry return capture failed: {error}");
                    None
                }
            }
        });
        if cfg!(feature = "commit-performance-profiling") {
            let bytes = captured
                .as_ref()
                .and_then(|snapshot| ExternIO::encode(snapshot).ok())
                .map(|bytes| bytes.as_bytes().len())
                .unwrap_or_default();
            info!(
                "[commit-registry-return-capture] elapsed_us={} payload_bytes={}",
                elapsed_micros(started),
                bytes
            );
        }
        captured
    } else {
        None
    };

    if cfg!(feature = "commit-performance-profiling")
        && (is_load_holons || dance_name.0 == "commit")
    {
        info!(
            "[PERF-688] guest_dance_adapter: validation_ms={} hydration_ms={} request_binding_ms={} dispatch_ms={} response_projection_ms={} session_export_ms={} total_ms={}",
            validation_micros / 1_000,
            hydration_micros / 1_000,
            request_binding_micros / 1_000,
            dispatch_micros / 1_000,
            response_projection_micros / 1_000,
            session_export_micros / 1_000,
            elapsed_micros(total_started_at) / 1_000,
        );
    }

    if cfg!(feature = "commit-performance-profiling") && dance_name.0 == "commit" {
        info!("[commit-adapter] hydration_us={} request_binding_us={} dispatch_us={} response_projection_us={} session_export_us={} total_us={}",
            hydration_micros, request_binding_micros, dispatch_micros, response_projection_micros,
            session_export_micros, elapsed_micros(total_started_at));
    }

    let lineage_registry = if matches!(dance_name.0.as_str(), "resolve_lineage" | "refresh_lineage")
    {
        holons_boundary::LineageRegistryWire::capture_return(&context.lineage_registry()).ok()
    } else {
        None
    };
    Ok(DanceResponseEnvelope {
        lineage_invalidations: if matches!(
            dance_name.0.as_str(),
            "commit" | "load_holons" | "delete_holon"
        ) {
            context.lineage_registry().invalidated_lineages().ok()
        } else {
            None
        },
        lineage_registry,
        visualizer_evaluations: None,
        descriptor_registry,
        response: DanceEnvelopeResponse::Legacy(response_wire),
        session: response_session,
    })
}

/// Hydrates and binds canonical ingress using the same transaction-state boundary as legacy calls.
fn execute_invocation_envelope(
    invocation: HolonReferenceWire,
    session: Option<SessionStateWire>,
    evaluations_wire: Option<holons_boundary::VisualizerEvaluationsWire>,
) -> DanceResponseEnvelope {
    use holons_core::dances::{execute_dance_v2_locally, DanceInvocation};
    use holons_core::WritableHolon;
    let profile = cfg!(feature = "descriptor-performance-profiling");
    let timestamp = || if profile { performance_timestamp_micros() } else { None };
    let elapsed = |start| if profile { elapsed_micros(start) } else { 0 };
    let total_started = timestamp();
    let context = session
        .as_ref()
        .ok_or_else(|| HolonError::InvalidParameter("Missing SessionStateWire".into()))
        .and_then(|state| initialize_context_from_session_state(state, None, false, false));
    let (context, _registry) = match context {
        Ok(context) => context,
        Err(error) => {
            return DanceResponseEnvelope {
                lineage_invalidations: None,
                lineage_registry: None,
                visualizer_evaluations: None,
                descriptor_registry: None,
                response: DanceEnvelopeResponse::Reference { result: Err(error) },
                session,
            }
        }
    };
    let hydration_us = elapsed(total_started);
    let request_started = timestamp();
    let mut evaluations = None;
    let mut constructing = false;
    let mut may_persist = false;
    let mut request_us = 0;
    let mut execute_us = 0;
    let mut output_us = 0;
    let _lineage_owner = context.lineage_registry();
    let result = (|| {
        let mut reference = invocation.bind(&context)?;
        reference.with_property_value("InvocationSource", "TrustChannel")?;
        let invocation = DanceInvocation::new(reference)?;
        let invocation_name = invocation.dance_name()?.to_string();
        let composition = invocation_name == "ResolveComposition";
        may_persist = matches!(invocation_name.as_str(), "Commit" | "LoadHolons" | "DeleteHolon");
        if evaluations_wire.is_some() && !composition {
            return Err(HolonError::InvalidParameter(
                "Evaluation carrier requires ResolveComposition".into(),
            ));
        }
        if composition {
            let registry = match evaluations_wire {
                Some(wire) => wire.bind(&context)?,
                None => {
                    return Err(HolonError::InvalidParameter(
                        "Composition requires evaluation carrier".into(),
                    ))
                }
            };
            context.attach_visualizer_evaluations(&registry);
            evaluations = Some(registry);
        }
        constructing = invocation.dance_name()?.to_string()
            == type_names::CoreHolonTypeName::ConstructEffectiveHolonDescriptor.as_holon_name().0;
        if constructing {
            holons_validation::validate_transient_contract(
                &context,
                &invocation.require_request()?,
            )?;
        }
        request_us = elapsed(request_started);
        let execute_started = timestamp();
        let response = execute_dance_v2_locally(&context, invocation)?;
        execute_us = elapsed(execute_started);
        let output_started = timestamp();
        // Construction enforces its invariants while assembling the derived graph.
        // Exhaustive output conformance belongs in tests, not this performance path.
        let reference: holons_core::HolonReference = response.into();
        let projected = HolonReferenceWire::from(&reference);
        output_us = elapsed(output_started);
        Ok(projected)
    })();
    let export_started = timestamp();
    let session = restore_session_state_from_context(&context);
    if profile && constructing {
        let export_us = elapsed(export_started);
        warn!("[effective-descriptor-profile] phase=envelope hydration_us={} request_validation_us={} execute_us={} response_projection_us={} export_us={} total_us={} success={}",
            hydration_us, request_us, execute_us, output_us, export_us, elapsed(total_started), result.is_ok());
    }
    let (result, visualizer_evaluations) = match (result, evaluations) {
        (Ok(result), Some(registry)) => {
            match holons_boundary::VisualizerEvaluationsWire::capture(&registry) {
                Ok(carrier) => (Ok(result), Some(carrier)),
                Err(error) => (Err(error), None),
            }
        }
        (result, _) => (result, None),
    };
    DanceResponseEnvelope {
        lineage_invalidations: if may_persist {
            context.lineage_registry().invalidated_lineages().ok()
        } else {
            None
        },
        lineage_registry: None,
        visualizer_evaluations,
        descriptor_registry: None,
        response: DanceEnvelopeResponse::Reference { result },
        session,
    }
}

fn performance_timestamp_micros() -> Option<i64> {
    crate::performance::timestamp_micros()
}

fn elapsed_micros(started_at: Option<i64>) -> i64 {
    started_at
        .zip(performance_timestamp_micros())
        .map(|(started_at, completed_at)| completed_at.saturating_sub(started_at))
        .unwrap_or_default()
}

/// Backward-compatible extern name until host config is fully switched.
#[hdk_extern]
pub fn dance(envelope: DanceRequestEnvelope) -> ExternResult<DanceResponseEnvelope> {
    dance_adapter(envelope)
}

fn create_error_response_envelope(
    error: HolonError,
    session: Option<SessionStateWire>,
) -> DanceResponseEnvelope {
    let error_message = format!("Dance adapter failure: {}", error);

    let response_wire = DanceResponseWire {
        status_code: ResponseStatusCode::from(error.clone()),
        description: MapString(error_message),
        error: Some(error),
        body: ResponseBodyWire::None,
        descriptor: None,
    };

    DanceResponseEnvelope {
        lineage_invalidations: None,
        lineage_registry: None,
        visualizer_evaluations: None,
        descriptor_registry: None,
        response: DanceEnvelopeResponse::Legacy(response_wire),
        session,
    }
}

fn initialize_context_from_session_state(
    session_state: &SessionStateWire,
    registry: Option<holons_boundary::DescriptorRegistryWire>,
    profile_commit: bool,
    discovery: bool,
) -> Result<(Arc<TransactionContext>, Option<Arc<EffectiveHolonDescriptorRegistry>>), HolonError> {
    let tx_id = session_state.get_tx_id().ok_or(HolonError::InvalidWireFormat {
        wire_type: "SessionStateWire".to_string(),
        reason: "Missing tx_id".to_string(),
    })?;

    let local_space_holon_id = match session_state.get_local_space_holon_wire() {
        Some(reference_wire) => Some(space_holon_id_from_wire_reference(&reference_wire)?),
        None => None,
    };

    let transient_holons = session_state.get_transient_holons().clone();
    let staged_holons = session_state.get_staged_holons().clone();

    let (context, registry) = init_guest_context_with_registry(
        transient_holons,
        staged_holons,
        local_space_holon_id.clone(),
        tx_id,
        session_state.is_restricted_cache_read() || discovery,
        registry,
        profile_commit,
    )?;

    // Discovery is the sole empty-Space read and cannot restore bootstrap privileges.
    let bootstrap_provisioning = session_state.is_bootstrap_provisioning() && !discovery;
    if local_space_holon_id.is_none() && !bootstrap_provisioning && !discovery {
        return Err(HolonError::InvalidState(
            "ordinary transaction is missing its persisted local HolonSpace".to_string(),
        ));
    }
    if bootstrap_provisioning {
        context.enable_bootstrap_provisioning();
    }
    Ok((context, registry))
}

/// Restores the session_state wire payload from context.
///
/// NOTE: State restoration is **best-effort**. If exporting staged/transient holons
/// or reading the local space holon fails (e.g., due to lock acquisition errors),
/// this function logs the error and returns `None` instead of panicking.
fn restore_session_state_from_context(
    context: &Arc<TransactionContext>,
) -> Option<SessionStateWire> {
    // ---- export staged holons ----
    let serializable_staged_pool = match context.export_staged_holons() {
        Ok(pool) => SerializableHolonPool::from(&pool),
        Err(error) => {
            warn!("Failed to export staged holons while restoring session state: {:?}", error);
            return None;
        }
    };

    // ---- export transient holons ----
    let serializable_transient_pool = match context.export_transient_holons() {
        Ok(pool) => SerializableHolonPool::from(&pool),
        Err(error) => {
            warn!("Failed to export transient holons while restoring session state: {:?}", error);
            return None;
        }
    };

    // ---- resolve local space holon ----
    let local_space_holon = match context.get_space_holon() {
        Ok(space_opt) => space_opt,
        Err(error) => {
            warn!("Failed to read local space holon while restoring session state: {:?}", error);
            return None;
        }
    };

    let mut state = SessionStateWire::new(
        serializable_transient_pool,
        serializable_staged_pool,
        local_space_holon.map(HolonReferenceWire::from),
        Some(context.tx_id()),
    );
    state.set_restricted_cache_read(context.is_restricted_cache_read());
    Some(state)
}

fn validate_request(_request: &DanceRequestWire) -> Result<(), ResponseStatusCode> {
    // TODO: Add additional validation checks for dance_name, dance_type, etc.
    Ok(())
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
