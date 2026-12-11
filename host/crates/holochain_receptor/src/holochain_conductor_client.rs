use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use holochain_types::prelude::{FunctionName, ZomeName};
use serde_bytes::ByteBuf;

use crate::conductor_dance_caller::ConductorDanceCaller;
use async_trait::async_trait;
use base_types::MapString;
use client_shared_types::holon_space::{DeprecatedHolonSpace, SpaceInfo};
use core_types::{commit_abort::CommitAbort, HolonError};
use holochain_client::{
    AdminWebsocket, AgentPubKey, AppInfo, AppWebsocket, CellInfo, ExternIO, SerializedBytes,
    ZomeCallTarget,
};
use holons_boundary::envelopes::{DanceRequestEnvelope, DanceResponseEnvelope};
use holons_boundary::{DanceResponseWire, ResponseBodyWire};
use holons_core::dances::ResponseStatusCode;
use holons_trust_channel::DanceEnvelopeTransport;

/// Minimal conductor client for POC.
/// Most functionality is stubbed or simplified.
#[derive(Debug, Clone)]
pub struct HolochainConductorClient {
    pub app_ws: Arc<Mutex<Option<AppWebsocket>>>,
    pub admin_ws: Arc<Mutex<Option<AdminWebsocket>>>,
    pub rolename: String,
    pub zomename: String,
    pub zomefunction: String,
    pub agent: AgentPubKey,
}

impl HolochainConductorClient {
    // NOTE: I have had to put this back to make the UI work - needs to be refactored properly later
    pub async fn get_all_spaces(&self) -> Result<SpaceInfo, HolonError> {
        let app_websocket_clone: AppWebsocket = {
            let app_ws_guard = self.app_ws.lock().unwrap();
            app_ws_guard
                .as_ref()
                .ok_or_else(|| {
                    HolonError::FailedToBorrow(
                        "Service is not yet initialized with AppSocket.".into(),
                    )
                })?
                .clone()
        }; // MutexGuard is dropped here as it goes out of scope

        // Now, use the cloned websocket to get the AppInfo.
        let app_info_response = app_websocket_clone.app_info().await;

        match app_info_response {
            Ok(Some(app_info)) => {
                // Successfully retrieved AppInfo, now convert it.
                let space_info = convert_to_space_info(app_info)?;
                tracing::info!("[ReceptorService] Successfully retrieved space info.");
                Ok(space_info)
            }
            Ok(None) => {
                // The zome call succeeded but returned no AppInfo.
                tracing::error!("[ReceptorService] AppInfo not found for this app.");
                Err(HolonError::NotImplemented("AppInfo not found for this app.".into()))
            }
            Err(e) => {
                // The zome call itself failed.
                tracing::error!("[ReceptorService] Error getting AppInfo: {:?}", e);
                Err(HolonError::NotImplemented(format!(
                    "Failed to get AppInfo from conductor: {:?}",
                    e
                )))
            }
        }
    }
}

#[async_trait]
impl DanceEnvelopeTransport for HolochainConductorClient {
    async fn initiate_dance_envelope(
        &self,
        envelope: DanceRequestEnvelope,
    ) -> Result<DanceResponseEnvelope, HolonError> {
        self.conductor_dance_call(envelope).await
    }
}

/// Round-trip the zome call
#[async_trait]
impl ConductorDanceCaller for HolochainConductorClient {
    async fn conductor_dance_call(
        &self,
        request: DanceRequestEnvelope,
    ) -> Result<DanceResponseEnvelope, HolonError> {
        let is_load_holons = request.request.transport_label() == "load_holons";
        let is_lineage_resolution =
            matches!(request.request.transport_label(), "resolve_lineage" | "refresh_lineage");
        let may_persist = request.is_atomic_persistence();
        let tx_id =
            request.session.as_ref().and_then(|state| state.get_tx_id()).map(|id| id.value());
        let unsent = |error: HolonError| {
            if may_persist {
                HolonError::PersistenceNotExecuted(Box::new(error))
            } else {
                error
            }
        };
        let profiling = std::env::var_os("MAP_PROFILE").is_some();
        let dance_name = profiling.then(|| request.request.transport_label().to_owned());
        let round_trip_started = Instant::now();

        // --- Serialize request ---
        let payload: ExternIO = match ExternIO::encode(request) {
            Ok(p) => p,
            Err(e) => {
                return Err(unsent(HolonError::ConductorError(format!(
                    "Encoding dance envelope failed: {e:?}"
                ))));
            }
        };

        let encode_ms = round_trip_started.elapsed().as_secs_f64() * 1000.0;
        let request_bytes = payload.as_bytes().len();
        // This includes the entire envelope. Snapshot-only serialization would require a
        // second encoding pass and is intentionally unavailable.
        if profiling && dance_name.as_deref() == Some("commit") {
            tracing::info!(
                "[commit-host-shipping] envelope_encode_us={} envelope_bytes={}",
                round_trip_started.elapsed().as_micros(),
                payload.as_bytes().len()
            );
        }

        // --- Clone websocket (POC safe) ---
        let ws = {
            let guard = self
                .app_ws
                .lock()
                .map_err(|error| unsent(HolonError::FailedToAcquireLock(error.to_string())))?;
            guard.as_ref().cloned()
        };

        let Some(app_ws) = ws else {
            return Err(unsent(HolonError::ServiceNotAvailable(
                "AppSocket not initialized".into(),
            )));
        };

        // --- Make zome call ---
        let zome_call_started_at = Instant::now();
        if is_load_holons {
            tracing::info!("[PERF-688] conductor_zome_call: load_holons_started");
        }
        let result = app_ws
            .call_zome(
                ZomeCallTarget::RoleName(self.rolename.clone()),
                ZomeName::from(self.zomename.clone()),
                FunctionName::from(self.zomefunction.clone()),
                payload,
            )
            .await;
        if is_load_holons {
            tracing::info!(
                "[PERF-688] conductor_zome_call: load_holons_returned_ms={} success={}",
                zome_call_started_at.elapsed().as_millis(),
                result.is_ok(),
            );
        }

        if let Some(dance) = dance_name.as_deref() {
            tracing::debug!(
                target: "map_profile",
                guest_dance = %dance,
                encode_ms,
                call_ms = zome_call_started_at.elapsed().as_secs_f64() * 1000.0,
                succeeded = result.is_ok()
            );
        }
        let extern_io = result.map_err(|error| {
            if may_persist {
                classify_persistence_error(error, tx_id)
            } else {
                map_conductor_error(error)
            }
        })?;

        let decode_started = Instant::now();
        let decoded = ExternIO::decode::<DanceResponseEnvelope>(&extern_io);
        if dance_name.as_deref() == Some("commit") {
            tracing::info!(target: "map_profile",
                "[commit-client-transport] encode_ms={} call_ms={} decode_ms={} total_ms={} response_bytes={} success={}",
                encode_ms, decode_started.duration_since(zome_call_started_at).as_secs_f64() * 1000.0,
                decode_started.elapsed().as_secs_f64() * 1000.0,
                round_trip_started.elapsed().as_secs_f64() * 1000.0, extern_io.as_bytes().len(), decoded.is_ok());
        }
        if profiling && is_lineage_resolution {
            tracing::info!("[lineage-transport] outbound_bytes={} inbound_bytes={} encode_ms={} decode_us={} total_us={}",request_bytes,extern_io.as_bytes().len(),encode_ms,decode_started.elapsed().as_micros(),round_trip_started.elapsed().as_micros());
        }
        match decoded {
            Ok(decoded) => Ok(decoded),
            Err(error) => {
                let reason = format!("Failed to decode dance envelope response: {error:?}");
                Err(if may_persist {
                    HolonError::PersistenceOutcomeUnknown(reason)
                } else {
                    HolonError::ConductorError(reason)
                })
            }
        }
    }
}

/// Minimal helper for consistent error formatting.
#[allow(dead_code)]
fn server_error_response_wire(msg: String) -> DanceResponseEnvelope {
    let response = DanceResponseWire {
        status_code: ResponseStatusCode::ServerError,
        description: MapString(msg),
        error: None,
        body: ResponseBodyWire::None,
        descriptor: None,
    };
    DanceResponseEnvelope {
        lineage_invalidations: None,
        lineage_registry: None,
        visualizer_evaluations: None,
        descriptor_registry: None,
        response: holons_boundary::envelopes::DanceEnvelopeResponse::Legacy(response),
        session: None,
    }
}

// NOTE: I have had to put this back to make the UI work - needs to be refactored properly later
pub fn convert_to_space_info(app_info: AppInfo) -> Result<SpaceInfo, HolonError> {
    let mut space_info = SpaceInfo::new();

    for (role, cells) in app_info.cell_info.iter() {
        for cell_info in cells {
            match cell_info {
                CellInfo::Provisioned(provisioned_cell) => {
                    let sprops = DeprecatedHolonSpace {
                        id: provisioned_cell.cell_id.dna_hash().to_string(),
                        name: provisioned_cell.name.clone(),
                        branch_id: Some(provisioned_cell.cell_id.dna_hash().to_string()),
                        receptor_id: "holochain".to_string(),
                        space_type: role.to_string(),
                        description: "holochain_cell".to_string(), // Adjust as necessary
                        descriptor_id: None,
                        origin_holon_id: provisioned_cell.cell_id.dna_hash().to_string(), // Adjust if you have a way to derive this
                        metadata: Some(to_bytebuf(
                            provisioned_cell.dna_modifiers.properties.clone(),
                        )),
                        enabled: true,
                    };
                    space_info.add_space(role.clone(), sprops);
                }
                CellInfo::Cloned(cloned_cell) => {
                    let sprops = DeprecatedHolonSpace {
                        id: cloned_cell.cell_id.dna_hash().to_string(),
                        name: cloned_cell.name.clone(),
                        branch_id: None,
                        receptor_id: "holochain".to_string(),
                        space_type: role.to_string(), // Adjust as necessary
                        description: "holochain_cloned_cell".to_string(), // Adjust as necessary
                        descriptor_id: None,
                        origin_holon_id: cloned_cell.cell_id.dna_hash().to_string(), // Adjust if you have a way to derive this
                        metadata: Some(to_bytebuf(cloned_cell.dna_modifiers.properties.clone())),
                        enabled: cloned_cell.enabled,
                    };
                    space_info.add_space(role.clone(), sprops);
                }
                _ => {
                    // Handle other cell types if necessary
                }
            }
        }
    }
    Ok(space_info)
}

fn to_bytebuf(sb: SerializedBytes) -> ByteBuf {
    // SerializedBytes implements `.bytes()` which gives you a reference to its Vec<u8>
    let v: Vec<u8> = sb.bytes().to_vec();
    ByteBuf::from(v)
}

/// Classifies typed transport and wire errors before presentation mapping erases evidence.
fn classify_persistence_error(
    error: holochain_client::ConductorApiError,
    tx_id: Option<u64>,
) -> HolonError {
    use holochain_client::ConductorApiError::*;
    match &error {
        FreshNonceError(_) | SignZomeCallError(_) | CellNotFound | AppNotFound => {
            HolonError::PersistenceNotExecuted(Box::new(HolonError::ConductorError(
                error.to_string(),
            )))
        }
        ExternalApiWireError(
            holochain_conductor_api::ExternalApiWireError::ZomeCallAuthenticationFailed(_)
            | holochain_conductor_api::ExternalApiWireError::ZomeCallUnauthorized(_),
        ) => HolonError::PersistenceNotExecuted(Box::new(HolonError::ConductorError(
            "Conductor rejected zome call credentials".into(),
        ))),
        ExternalApiWireError(
            holochain_conductor_api::ExternalApiWireError::InternalError(message)
            | holochain_conductor_api::ExternalApiWireError::RibosomeError(message),
        ) => tx_id
            .and_then(|id| CommitAbort::decode_conductor_error(message, id))
            .unwrap_or_else(|| HolonError::PersistenceOutcomeUnknown(error.to_string())),
        _ => HolonError::PersistenceOutcomeUnknown(error.to_string()),
    }
}

/// Preserve a known unavailable service without treating timeouts as failed commits.
fn map_conductor_error(error: holochain_client::ConductorApiError) -> HolonError {
    match error {
        holochain_client::ConductorApiError::WebsocketError(
            holochain_websocket::WebsocketError::Close(reason),
        ) => HolonError::ServiceNotAvailable(reason),
        holochain_client::ConductorApiError::IoError(ref io)
            if matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::NotConnected
                    | std::io::ErrorKind::BrokenPipe
            ) =>
        {
            HolonError::ServiceNotAvailable(error.to_string())
        }
        other => HolonError::ConductorError(format!("Zome call failed: {other:?}")),
    }
}

#[cfg(test)]
mod persistence_error_tests {
    use super::*;
    #[test]
    fn pending_socket_close_is_unknown_and_signing_failure_is_unsent() {
        use holochain_client::ConductorApiError;
        let closed = ConductorApiError::WebsocketError(holochain_websocket::WebsocketError::Close(
            "closed".into(),
        ));
        assert!(matches!(
            classify_persistence_error(closed, Some(7)),
            HolonError::PersistenceOutcomeUnknown(_)
        ));
        let signing = ConductorApiError::SignZomeCallError("missing signer".into());
        assert!(matches!(
            classify_persistence_error(signing, Some(7)),
            HolonError::PersistenceNotExecuted(_)
        ));
    }

    #[test]
    fn internal_and_ribosome_errors_need_the_verified_outer_frame() {
        use holochain_conductor_api::ExternalApiWireError;
        let encoded = CommitAbort::encode(7, HolonError::CommitFailure("cause".into())).unwrap();
        let frame = format!("Wasm runtime error while working with Ribosome: RuntimeError: holons_guest::dances_guest::dance_adapter:5: Guest(\"{encoded}\")");
        for wire in [
            ExternalApiWireError::InternalError(frame.clone()),
            ExternalApiWireError::RibosomeError(frame),
        ] {
            assert!(matches!(
                classify_persistence_error(
                    holochain_client::ConductorApiError::ExternalApiWireError(wire),
                    Some(7)
                ),
                HolonError::CommitAborted { candidate: None, .. }
            ));
        }
        for message in [encoded, "InvalidCommit: The source chain has moved".into()] {
            let wire = ExternalApiWireError::InternalError(message);
            assert!(matches!(
                classify_persistence_error(
                    holochain_client::ConductorApiError::ExternalApiWireError(wire),
                    Some(7)
                ),
                HolonError::PersistenceOutcomeUnknown(_)
            ));
        }
    }
}
