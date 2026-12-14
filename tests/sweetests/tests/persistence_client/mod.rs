#![allow(dead_code)]

use holochain_client::{
    AdminWebsocket, AllowedOrigins, AppWebsocket, AuthorizeSigningCredentialsPayload,
    ClientAgentSigner, GrantedFunctions, IssueAppAuthenticationTokenPayload, WebsocketConfig,
};
use holochain_receptor::holochain_conductor_client::HolochainConductorClient;
use holons_test::harness::helpers::PROBE_APP_ID;
use holons_test::MockConductorConfig;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub async fn app_client(
    backend: &MockConductorConfig,
    function: &str,
) -> Arc<HolochainConductorClient> {
    client_with_grant(backend, function, GrantedFunctions::All).await
}

pub async fn client_with_grant(
    backend: &MockConductorConfig,
    function: &str,
    functions: GrantedFunctions,
) -> Arc<HolochainConductorClient> {
    connect(backend, function, functions, None).await
}

/// Opens a real app websocket through a loopback relay that can drop the next submitted request.
pub async fn client_with_interrupt(
    backend: &MockConductorConfig,
    function: &str,
) -> (Arc<HolochainConductorClient>, Arc<AtomicBool>) {
    let interrupt = Arc::new(AtomicBool::new(false));
    let client = connect(backend, function, GrantedFunctions::All, Some(interrupt.clone())).await;
    (client, interrupt)
}

async fn connect(
    backend: &MockConductorConfig,
    function: &str,
    functions: GrantedFunctions,
    interrupt: Option<Arc<AtomicBool>>,
) -> Arc<HolochainConductorClient> {
    let admin_port = backend.conductor.get_arbitrary_admin_websocket_port().unwrap();
    let admin = AdminWebsocket::connect(("localhost", admin_port), None).await.unwrap();
    let app_port = admin
        .attach_app_interface(0, None, AllowedOrigins::Any, Some(PROBE_APP_ID.into()))
        .await
        .unwrap();
    let token = admin
        .issue_app_auth_token(IssueAppAuthenticationTokenPayload::for_installed_app_id(
            PROBE_APP_ID.into(),
        ))
        .await
        .unwrap()
        .token;
    let signer = ClientAgentSigner::default();
    let cell_id = backend.cell.cell_id().clone();
    let credentials = admin
        .authorize_signing_credentials(AuthorizeSigningCredentialsPayload {
            cell_id: cell_id.clone(),
            functions: Some(functions),
        })
        .await
        .unwrap();
    signer.add_credentials(cell_id, credentials);
    let endpoint = if let Some(interrupt) = interrupt {
        interrupted_endpoint(app_port, interrupt).await
    } else {
        ("localhost", app_port).to_owned()
    };
    let app = AppWebsocket::connect_with_config(
        endpoint,
        local_websocket_config(),
        token,
        signer.into(),
        None,
    )
    .await
    .unwrap();
    let role = app.app_info().await.unwrap().unwrap().cell_info.into_keys().next().unwrap();
    Arc::new(HolochainConductorClient {
        agent: backend.agent.clone(),
        app_ws: Arc::new(Mutex::new(Some(app))),
        admin_ws: Arc::new(Mutex::new(Some(admin))),
        rolename: role,
        zomename: "holons".into(),
        zomefunction: function.into(),
    })
}

/// Mirrors Conductora's app websocket settings: a cold Core Schema bootstrap is one zome call
/// that can outlast the client's one-minute default and return a frame above 16 MiB.
fn local_websocket_config() -> Arc<WebsocketConfig> {
    let mut config = WebsocketConfig::CLIENT_DEFAULT;
    config.default_request_timeout = std::time::Duration::from_secs(60 * 10);
    config.max_frame_size = config.max_message_size;
    Arc::new(config)
}

async fn interrupted_endpoint(app_port: u16, interrupt: Arc<AtomicBool>) -> (&'static str, u16) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut app, _) = listener.accept().await?;
        let mut conductor = TcpStream::connect(("localhost", app_port)).await?;
        let mut request = [0; 4096];
        let mut response = [0; 4096];
        loop {
            tokio::select! {
                size = app.read(&mut request) => {
                    let size = size?;
                    if size == 0 {
                        break;
                    }
                    conductor.write_all(&request[..size]).await?;
                    if interrupt.swap(false, Ordering::AcqRel) {
                        break;
                    }
                }
                size = conductor.read(&mut response) => {
                    let size = size?;
                    if size == 0 {
                        break;
                    }
                    app.write_all(&response[..size]).await?;
                }
            }
        }
        Ok::<(), std::io::Error>(())
    });
    ("127.0.0.1", port)
}

/// Simulates loss of the mandatory result after the conductor returned usable pools.
#[derive(Debug)]
pub struct MissingPersistenceResult(pub Arc<HolochainConductorClient>);

#[async_trait::async_trait]
impl holons_trust_channel::DanceEnvelopeTransport for MissingPersistenceResult {
    async fn initiate_dance_envelope(
        &self,
        request: holons_boundary::envelopes::DanceRequestEnvelope,
    ) -> Result<holons_boundary::envelopes::DanceResponseEnvelope, core_types::HolonError> {
        use holons_boundary::envelopes::DanceEnvelopeResponse;

        let persistence = request.is_atomic_persistence();
        let mut response = self.0.initiate_dance_envelope(request).await?;
        if persistence {
            assert!(response.session.is_some());
            match &mut response.response {
                DanceEnvelopeResponse::Legacy(result) => {
                    assert_eq!(result.status_code, holons_core::dances::ResponseStatusCode::OK);
                    result.body = holons_boundary::ResponseBodyWire::None;
                }
                DanceEnvelopeResponse::Reference { result } => {
                    assert!(result.is_ok());
                    *result = Err(core_types::HolonError::InvalidWireFormat {
                        wire_type: "canonical persistence result".into(),
                        reason: "test fault: unusable result".into(),
                    });
                }
            }
        }
        Ok(response)
    }
}
