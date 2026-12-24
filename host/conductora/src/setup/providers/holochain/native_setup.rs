//! Trusted in-process conductor transport for packaged first-cell provisioning.
use crate::{config::providers::holochain::HolochainConfig, runtime::RuntimeInitiatorState};
use core_types::HolonError;
use holochain_client::CellInfo;
use holons_boundary::envelopes::{DanceRequestEnvelope, DanceResponseEnvelope};
use holons_trust_channel::{DanceEnvelopeTransport, TrustChannel};
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use tauri_plugin_holochain::{InstallAppPayload, NativeZomeCaller};

#[derive(Debug)]
struct NativeDanceTransport(NativeZomeCaller);

#[async_trait::async_trait]
impl DanceEnvelopeTransport for NativeDanceTransport {
    async fn initiate_dance_envelope(
        &self,
        envelope: DanceRequestEnvelope,
    ) -> Result<DanceResponseEnvelope, HolonError> {
        self.0.call(envelope).await.map_err(|e| HolonError::ConductorError(e.to_string()))
    }
}

pub async fn setup(handle: &AppHandle, config: &HolochainConfig) -> anyhow::Result<()> {
    let (passphrase, configuration) = super::plugins::runtime_configuration("holochain", config)?;
    let backend = handle.state::<crate::setup::native_backend::NativeBackend>();
    let first_startup = backend.take_initial_startup();
    let runtime = backend.start(passphrase, configuration).await?;
    anyhow::ensure!(runtime.backend_only, "Packaged startup requires native-only conductor access");
    handle
        .state::<crate::setup::application_launcher::ApplicationSessionState>()
        .mark_activating_holochain_app()
        .map_err(anyhow::Error::msg)?;
    let upgrade = first_startup && std::env::args_os().any(|arg| arg == "--upgrade-coordinators");
    anyhow::ensure!(
        !upgrade || cfg!(all(feature = "local-constitution", debug_assertions)),
        "Explicit local coordinator upgrade requires the packaged local-constitution build"
    );
    let caller = initialize_app_with_upgrade(
        &runtime,
        &config.app_id,
        &handle.path().resource_dir()?.join("resources/map-holons.happ"),
        upgrade,
    )
    .await?;
    *handle
        .state::<RuntimeInitiatorState>()
        .write()
        .map_err(|e| anyhow::anyhow!(e.to_string()))? =
        Some(Arc::new(TrustChannel::new(Arc::new(NativeDanceTransport(caller)))));
    Ok(())
}

/// Fixed app/role/cell admission shared by startup and the native-boundary test.
#[cfg(test)]
async fn initialize_app(
    runtime: &tauri_plugin_holochain::HolochainRuntime,
    app_id: &str,
    happ_path: &std::path::Path,
) -> anyhow::Result<NativeZomeCaller> {
    initialize_app_with_upgrade(runtime, app_id, happ_path, false).await
}

async fn initialize_app_with_upgrade(
    runtime: &tauri_plugin_holochain::HolochainRuntime,
    app_id: &str,
    happ_path: &std::path::Path,
    upgrade: bool,
) -> anyhow::Result<NativeZomeCaller> {
    let admin = runtime.native_administration();
    let apps = admin.list_apps().await?;
    anyhow::ensure!(apps.len() <= 1, "Packaged startup supports one installed application");
    let existing = apps.into_iter().next();
    anyhow::ensure!(
        !upgrade || existing.is_some(),
        "Coordinator upgrade requires an existing application; it cannot provision an installation"
    );
    if let Some(app) = &existing {
        anyhow::ensure!(app.installed_app_id == app_id, "Unexpected installed application");
    } else {
        let agent = admin.generate_agent_pub_key().await?;
        admin
            .install_app(InstallAppPayload {
                agent_key: Some(agent),
                roles_settings: None,
                network_seed: None,
                source: tauri_plugin_holochain::AppBundleSource::Path(happ_path.to_path_buf()),
                installed_app_id: Some(app_id.to_string()),
                ignore_genesis_failure: false,
                restore_from_dht: false,
            })
            .await?;
    }
    let app = admin
        .list_apps()
        .await?
        .into_iter()
        .find(|app| app.installed_app_id == app_id)
        .ok_or_else(|| anyhow::anyhow!("Packaged app is missing after installation"))?;
    if upgrade {
        let started = std::time::Instant::now();
        let changed = admin.upgrade_packaged_coordinators(&app, happ_path).await?;
        tracing::info!(
            changed,
            elapsed_ms = started.elapsed().as_millis(),
            "[UPGRADE] Explicit coordinator-only upgrade completed"
        );
    } else {
        admin.verify_packaged_app(&app, happ_path).await?;
    }
    let app = admin.enable_app(app_id.to_string()).await?;
    let cells: Vec<_> = app.cell_info.values().flatten().collect();
    anyhow::ensure!(
        app.cell_info.len() == 1 && app.cell_info.contains_key("map_holons") && cells.len() == 1,
        "Packaged startup requires exactly the approved role/cell"
    );
    let CellInfo::Provisioned(cell) = cells[0] else {
        anyhow::bail!("Cloned and deferred cells are outside the supported configuration")
    };
    Ok(runtime.native_dance_caller(cell.cell_id.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::{
        core_schema_bootstrap::{prepare_core_schema, CoreSchemaStartup},
        space_imports::prepare_space_imports,
    };
    use base_types::ToBaseValue;
    use holons_core::{descriptors::Descriptor, reference_layer::ReadableHolon};
    use map_commands_runtime::{
        personal_constitution::{
            inspect_target, PersonalConstitution, PersonalName, SovereigntyObservation,
        },
        Runtime, RuntimeSession,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use type_names::{
        AgentSpaceHolonTypeName, AgentSpacePropertyTypeName, AgentSpaceRelationshipTypeName,
        CoreRelationshipTypeName,
    };

    #[derive(Debug)]
    struct CountingTransport {
        inner: NativeDanceTransport,
        loads: Arc<AtomicUsize>,
        discoveries: Arc<AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl DanceEnvelopeTransport for CountingTransport {
        async fn initiate_dance_envelope(
            &self,
            request: DanceRequestEnvelope,
        ) -> Result<DanceResponseEnvelope, HolonError> {
            if request.request.transport_label() == "load_holons" {
                self.loads.fetch_add(1, Ordering::SeqCst);
            }
            if request.request.transport_label() == "discover_local_holon_space" {
                self.discoveries.fetch_add(1, Ordering::SeqCst);
            }
            self.inner.initiate_dance_envelope(request).await
        }
    }
    use tauri_plugin_holochain::{
        vec_to_locked, AllowedOrigins, HolochainRuntime, HolochainRuntimeConfig,
    };

    /// Exercise the same backend owner/selection operations used by native reset.
    /// Window identity and IPC admission are covered independently by shell tests.
    #[tokio::test(flavor = "multi_thread")]
    async fn in_process_reset_retains_old_space_and_reactivation_reopens_exact_identity() {
        use crate::setup::native_backend::NativeBackend;
        use welcome::{environment, host::EnvironmentChange};
        let base = tempdir::TempDir::new("map-backend-reset").unwrap();
        let resources = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources");
        let happ = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../happ/workdir/map-holons.happ");
        let backend = NativeBackend::default();
        let loads = Arc::new(AtomicUsize::new(0));
        fn configuration(root: std::path::PathBuf) -> HolochainRuntimeConfig {
            let mut network = tauri_plugin_holochain::NetworkConfig::default();
            network.bootstrap_url = url2::Url2::parse("http://127.0.0.1:1");
            network.relay_url = url2::Url2::parse("https://127.0.0.1:1");
            HolochainRuntimeConfig::new(root, network).backend_only(true)
        }
        async fn open(
            backend: &NativeBackend,
            base: &std::path::Path,
            resources: &std::path::Path,
            happ: &std::path::Path,
            loads: Arc<AtomicUsize>,
            first_startup: bool,
        ) -> (
            Runtime,
            core_types::HolonId,
            core_types::HolonId,
            holochain_client::AgentPubKey,
            CoreSchemaStartup,
        ) {
            assert_eq!(backend.take_initial_startup(), first_startup);
            let conductor = backend
                .start(
                    vec_to_locked(vec![]),
                    configuration(environment::selected_root(base).unwrap()),
                )
                .await
                .unwrap();
            let caller = initialize_app(&conductor, "map_holons", happ).await.unwrap();
            let author = conductor.native_administration().list_apps().await.unwrap()[0]
                .agent_pub_key
                .clone();
            let transport = CountingTransport {
                inner: NativeDanceTransport(caller),
                loads,
                discoveries: Arc::new(AtomicUsize::new(0)),
            };
            let manager = holons_client::init_client_runtime(Some(Arc::new(TrustChannel::new(
                Arc::new(transport),
            ))));
            let runtime = Runtime::new(Arc::new(RuntimeSession::new(manager, None)));
            let phase =
                prepare_core_schema(&runtime, resources.parent().unwrap(), None).await.unwrap();
            prepare_space_imports(&runtime, resources.parent().unwrap(), phase, None)
                .await
                .unwrap();
            let created =
                PersonalConstitution::default().prepare_initial_space(&runtime).await.unwrap();
            assert_eq!(created, phase == CoreSchemaStartup::Provisioned);
            let space_id = inspect_target(&runtime).await.unwrap().space;
            let tx = runtime.session().begin_transaction().await.unwrap();
            let context = runtime.session().get_transaction(&tx).unwrap();
            let space = holons_core::agent_spaces::current_personal_space(&context).unwrap();
            let holons_core::agent_spaces::SovereignAgent::Agent(person) =
                holons_core::agent_spaces::sovereign_agent(&space).unwrap()
            else {
                panic!("saved association")
            };
            let person_id = person.holon_id().unwrap();
            assert_eq!(person.key().unwrap(), None);
            for property in ["FirstName", "MiddleName", "LastName"] {
                assert_eq!(person.property_value(property).unwrap(), None);
            }
            for relationship in ["HasInterior", "OwnedBy"] {
                let related = person.related_holons(relationship).unwrap();
                let related = related.read().unwrap();
                assert_eq!(related.get_members().len(), 1);
                assert_eq!(related.get_members()[0].holon_id().unwrap(), space_id);
            }
            runtime.session().archive_transaction(&tx).unwrap();
            runtime.session().ensure_environment_change_safe().unwrap();
            (runtime, space_id, person_id, author, phase)
        }
        let original_root = environment::selected_root(base.path()).unwrap();
        let (old_runtime, old_space, old_person, old_author, phase) =
            open(&backend, base.path(), &resources, &happ, loads.clone(), true).await;
        assert_eq!(phase, CoreSchemaStartup::Provisioned);
        assert!(backend
            .start(vec_to_locked(vec![]), configuration(original_root.clone()))
            .await
            .is_err());
        assert!(backend
            .stop_and_select(base.path(), &EnvironmentChange::Saved("../escape".into()))
            .await
            .is_err());
        assert_eq!(inspect_target(&old_runtime).await.unwrap().space, old_space);
        let fresh_root =
            backend.stop_and_select(base.path(), &EnvironmentChange::Fresh).await.unwrap();
        assert_ne!(fresh_root, original_root);
        assert!(original_root.is_dir());
        let (_fresh_runtime, fresh_space, fresh_person, fresh_author, phase) =
            open(&backend, base.path(), &resources, &happ, loads.clone(), false).await;
        assert_eq!(phase, CoreSchemaStartup::Provisioned);
        assert_ne!(fresh_space, old_space);
        assert_ne!(fresh_person, old_person);
        assert_ne!(fresh_author, old_author);
        let before_reactivation = loads.load(Ordering::SeqCst);
        let reopened = backend
            .stop_and_select(base.path(), &EnvironmentChange::Saved("local-constitution".into()))
            .await
            .unwrap();
        assert_eq!(reopened, original_root);
        let (_runtime, space, person, author, phase) =
            open(&backend, base.path(), &resources, &happ, loads.clone(), false).await;
        assert_eq!(phase, CoreSchemaStartup::OpenedExisting);
        assert_eq!(space, old_space);
        assert_eq!(person, old_person);
        assert_eq!(author, old_author);
        assert_eq!(
            loads.load(Ordering::SeqCst),
            before_reactivation,
            "reactivation must not replay imports"
        );
        assert!(fresh_root.is_dir());
        backend.stop().await.unwrap();
    }

    /// Real persistent conductor and packaged hApp; no test keystore, probes or external ingress.
    /// This is a mechanism test, not a packaged WebView/security-assurance test.
    #[tokio::test(flavor = "multi_thread")]
    async fn native_only_personal_constitution_preserves_space_identity_on_reopen() {
        let started = std::time::Instant::now();
        let checkpoint =
            |phase: &str| eprintln!("[personal-space test] {phase}: {:?}", started.elapsed());
        let root = std::env::temp_dir().join(format!(
            "map-native-boundary-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let resources = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources");
        let happ = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../happ/workdir/map-holons.happ");
        let configuration = || {
            let packaged: serde_json::Value =
                serde_json::from_str(include_str!("../../../config/storage.packaged.json"))
                    .unwrap();
            let config: HolochainConfig =
                serde_json::from_value(packaged["storage_providers"]["holochain_packaged"].clone())
                    .unwrap();
            let mut network =
                crate::setup::providers::holochain::plugins::network_config_from_storage_config(
                    &config,
                );
            network.bootstrap_url = url2::Url2::parse("http://127.0.0.1:1");
            network.relay_url = url2::Url2::parse("https://127.0.0.1:1");
            HolochainRuntimeConfig::new(root.clone(), network).backend_only(true)
        };
        let loads = Arc::new(AtomicUsize::new(0));
        let discoveries = Arc::new(AtomicUsize::new(0));
        let conductor =
            HolochainRuntime::launch(vec_to_locked(vec![]), configuration()).await.unwrap();
        assert!(conductor.conductor_handle.get_arbitrary_admin_websocket_port().is_none());
        assert!(conductor.conductor_handle.list_app_interfaces().await.unwrap().is_empty());
        assert!(conductor.admin_websocket().await.is_err());
        assert!(conductor.app_websocket("map_holons".into(), AllowedOrigins::Any).await.is_err());
        assert!(HolochainRuntime::launch(vec_to_locked(vec![]), configuration()).await.is_err());
        let caller = initialize_app(&conductor, "map_holons", &happ).await.unwrap();
        checkpoint("conductor ready");
        let author =
            conductor.native_administration().list_apps().await.unwrap()[0].agent_pub_key.clone();
        let initiator = Arc::new(TrustChannel::new(Arc::new(CountingTransport {
            inner: NativeDanceTransport(caller),
            loads: loads.clone(),
            discoveries: discoveries.clone(),
        })));
        let manager = holons_client::init_client_runtime(Some(initiator));
        let runtime = Runtime::new(Arc::new(RuntimeSession::new(manager.clone(), None)));
        let resource_root = resources.parent().unwrap();
        assert!(
            inspect_target(&runtime).await.is_err(),
            "no Space has been provisioned or adopted"
        );
        assert_eq!(loads.load(Ordering::SeqCst), 0);
        assert_eq!(discoveries.load(Ordering::SeqCst), 0);
        assert_eq!(
            prepare_core_schema(&runtime, resource_root, None).await.unwrap(),
            CoreSchemaStartup::Provisioned
        );
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        assert_eq!(discoveries.load(Ordering::SeqCst), 1);
        checkpoint("foundation provisioned");
        // Open does not inspect or replay import files. A missing dependency is
        // resolved by its consumer, not by revalidating the saved foundation.
        prepare_space_imports(
            &runtime,
            &root.join("no-import-files-on-open"),
            CoreSchemaStartup::OpenedExisting,
            None,
        )
        .await
        .unwrap();
        // Agent Spaces is part of bootstrap; observing the unclaimed Space
        // does not depend on importing the application definitions.
        let before_imports = inspect_target(&runtime).await.unwrap();
        assert_eq!(before_imports.sovereignty, SovereigntyObservation::NoAssociationObserved);
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        prepare_space_imports(&runtime, resource_root, CoreSchemaStartup::Provisioned, None)
            .await
            .unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 2, "bootstrap plus Space Navigator import");
        let target = inspect_target(&runtime).await.unwrap();
        assert_eq!(target, before_imports, "application imports preserve Space and sovereignty");
        let id = target.space;
        assert!(
            map_commands_runtime::application_launch::select_application_launch(
                &runtime,
                map_commands_runtime::application_launch::LaunchRequirement::AcquiredSpace,
                |_| Ok(())
            )
            .await
            .is_err(),
            "unclaimed spaces cannot launch acquired Navigator"
        );
        assert_eq!(discoveries.load(Ordering::SeqCst), 1, "status reuses the adopted Space");
        let tx = runtime.session().begin_transaction().await.unwrap();
        let context = runtime.session().get_transaction(&tx).unwrap();
        let descriptor_id = context
            .lookup()
            .get_saved_holon_by_key(
                &AgentSpaceHolonTypeName::PersonAgent
                    .descriptor_key(AgentSpaceHolonTypeName::BioSocialAgent),
            )
            .unwrap()
            .holon_id();
        let staged_agent = holons_core::agent_spaces::stage_personal_agent(
            &context,
            PersonalName {
                last_name: Some("Agent-only fixture".into()),
                first_name: None,
                middle_name: None,
            },
        )
        .unwrap();
        assert_eq!(staged_agent.key().unwrap(), None);
        assert_eq!(
            context.staged_references().unwrap().len(),
            1,
            "generic Agent staging must not stage a Space rename"
        );
        assert_eq!(context.get_space_holon().unwrap().unwrap().holon_id().unwrap(), id);
        runtime.session().dispose_transaction(&tx).await.unwrap();
        checkpoint("generic Agent staging verified");
        drop(context);
        let baseline = loads.load(Ordering::SeqCst);
        // Create in the same runtime that provisioned the foundation, matching Welcome.
        // This test-owned conductor has no production admission or Keychain claim.
        let admission = PersonalConstitution::default();
        assert!(admission.available());
        assert!(admission.prepare_initial_space(&runtime).await.unwrap());
        // Repeated native setup observes the saved association without creating another Agent.
        assert!(!admission.prepare_initial_space(&runtime).await.unwrap());
        checkpoint("personal identities committed");
        // This runtime observed an empty inverse before Commit. Welcome must
        // now observe saved membership instead of reusing that cached absence.
        let after_creation = inspect_target(&runtime).await.unwrap();
        let personal_space_id = after_creation.space.clone();
        assert_eq!(personal_space_id, id);
        assert_eq!(
            discoveries.load(Ordering::SeqCst),
            1,
            "fresh membership must not rediscover Space identity"
        );
        assert_eq!(after_creation.sovereignty, SovereigntyObservation::AssociationPresent);
        let verify_tx = runtime.session().begin_transaction().await.unwrap();
        let verify_context = runtime.session().get_transaction(&verify_tx).unwrap();
        let designated_space = verify_context.discover_local_holon_space().unwrap().unwrap();
        assert_eq!(designated_space.holon_id().unwrap(), id);
        let space = holons_core::agent_spaces::current_personal_space(&verify_context).unwrap();
        assert_eq!(space.holon_id().unwrap(), personal_space_id);
        let owns = space
            .related_holons_with_hint(
                CoreRelationshipTypeName::Owns,
                holons_core::RelationshipReadHint::RequireFresh,
            )
            .unwrap();
        assert!(
            owns.read()
                .unwrap()
                .get_members()
                .iter()
                .any(|member| member.holon_id().unwrap() == descriptor_id),
            "the personal Space must retain access to its foundation contents"
        );
        assert_eq!(space.key().unwrap(), None);
        for (relationship, expected) in [("AffordsDancer", 1), ("OffersTheme", 3)] {
            assert_eq!(
                space
                    .related_holons_with_hint(
                        relationship,
                        holons_core::RelationshipReadHint::RequireFresh
                    )
                    .unwrap()
                    .read()
                    .unwrap()
                    .get_members()
                    .len(),
                expected
            );
        }
        for property in ["DisplayName", "Description"] {
            assert_eq!(space.property_value(property).unwrap(), None);
        }
        let current = holons_core::SmartReference::new_from_id(
            verify_context.space_read_handle(),
            personal_space_id.clone(),
        );
        assert_eq!(current.lineage_root_id().unwrap(), id);
        let owners = space
            .related_holons_with_hint(
                AgentSpaceRelationshipTypeName::IsInteriorOf,
                holons_core::RelationshipReadHint::RequireFresh,
            )
            .unwrap();
        let person = {
            let owners = owners.read().unwrap();
            assert_eq!(owners.get_members().len(), 1);
            owners.get_members()[0].clone()
        };
        let created_id = person.holon_id().unwrap();
        assert_eq!(
            holons_core::dahn::PersonalPreferences::for_context(&verify_context)
                .unwrap()
                .agent
                .unwrap()
                .holon_id()
                .unwrap(),
            created_id,
            "personal configuration authority follows the designated Space"
        );
        assert_eq!(person.key().unwrap(), None);
        assert_eq!(person.property_value(AgentSpacePropertyTypeName::LastName).unwrap(), None);
        assert_eq!(person.property_value(AgentSpacePropertyTypeName::FirstName).unwrap(), None);
        assert_eq!(person.property_value(AgentSpacePropertyTypeName::MiddleName).unwrap(), None);
        for name in [
            type_names::ToRelationshipName::to_relationship_name(
                AgentSpaceRelationshipTypeName::HasInterior,
            ),
            type_names::ToRelationshipName::to_relationship_name(CoreRelationshipTypeName::OwnedBy),
        ] {
            let related = person
                .related_holons_with_hint(&name, holons_core::RelationshipReadHint::RequireFresh)
                .unwrap();
            assert_eq!(related.read().unwrap().get_members().len(), 1);
            let expected = if name
                == type_names::ToRelationshipName::to_relationship_name(
                    AgentSpaceRelationshipTypeName::HasInterior,
                ) {
                &personal_space_id
            } else {
                &id
            };
            assert_eq!(&related.read().unwrap().get_members()[0].holon_id().unwrap(), expected);
        }
        assert_eq!(person.holon_descriptor().unwrap().holon().holon_id().unwrap(), descriptor_id);
        runtime.session().archive_transaction(&verify_tx).unwrap();
        let launch = map_commands_runtime::application_launch::select_application_launch(
            &runtime,
            map_commands_runtime::application_launch::LaunchRequirement::AcquiredSpace,
            |_| Ok(()),
        )
        .await
        .unwrap();
        assert_eq!(launch.space, personal_space_id);
        assert_eq!(launch.agent, Some(created_id.clone()));
        assert!(launch.home.is_some());
        checkpoint("designated Space and Navigator verified");
        assert_eq!(loads.load(Ordering::SeqCst), baseline, "Navigator launch does not import");
        assert_eq!(discoveries.load(Ordering::SeqCst), 1, "Navigator reuses adopted Space");

        assert!(admission
            .submit(
                &runtime,
                PersonalName {
                    last_name: Some("Another".into()),
                    first_name: None,
                    middle_name: None
                },
            )
            .await
            .is_err());
        assert_eq!(loads.load(Ordering::SeqCst), baseline);
        // Match the reviewed-file SDK path: prepare, then invoke on the named
        // saved Space rather than the infrastructure's adopted root version.
        let load_tx = runtime.session().begin_transaction().await.unwrap();
        let load_context = runtime.session().get_transaction(&load_tx).unwrap();
        let designated_space =
            holons_core::agent_spaces::current_personal_space(&load_context).unwrap();
        use holons_core::WritableHolon;
        use map_commands_contract::{MapCommand, MapResult, TransactionAction, TransactionCommand};
        use map_commands_runtime::ExecutionPolicy;
        let prepared = runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: load_context.clone(),
                    action: TransactionAction::PrepareHolons {
                        content_set: core_types::ContentSet {
                            files_to_load: vec![core_types::FileData {
                                filename: "book-person-inverse.json".into(),
                                raw_contents: std::fs::read_to_string(resources.join(
                                    "../../../generated/json-imports/test/book-person-inverse.json",
                                ))
                                .unwrap(),
                            }],
                        },
                    },
                }),
                ExecutionPolicy::default(),
            )
            .await
            .unwrap();
        let MapResult::Reference(prepared) = prepared else { panic!("prepared load set") };
        let descriptor = load_context
            .lookup()
            .get_saved_holon_by_key(&"DanceInvocation.HolonType".into())
            .unwrap();
        let mut invocation = load_context.mutation().new_holon(None).unwrap();
        invocation.with_descriptor(descriptor.into()).unwrap();
        invocation.with_property_value("DanceName", "LoadHolons").unwrap();
        invocation.add_related_holons("AffordingHolon", vec![designated_space]).unwrap();
        invocation.add_related_holons("Request", vec![prepared]).unwrap();
        let invocation = holons_core::dances::DanceInvocation::new(invocation.into()).unwrap();
        let response = runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: load_context.clone(),
                    action: TransactionAction::DanceV2 { invocation },
                }),
                ExecutionPolicy::default(),
            )
            .await
            .expect("reviewed import must be afforded by the designated personal Space");
        let MapResult::Reference(response) = response else { panic!("load response") };
        assert_eq!(
            response.property_value("LoadCommitStatus").unwrap(),
            Some("Complete".to_base_value())
        );
        let inspector_tx = runtime.session().begin_transaction().await.unwrap();
        let inspector = runtime.session().get_transaction(&inspector_tx).unwrap();
        let saved = |key: &str| -> holons_core::HolonReference {
            inspector.lookup().get_saved_holon_by_key(&key.into()).unwrap().into()
        };
        let selected = holons_core::dahn::select_visualizer(
            &load_context,
            holons_core::dahn::contract::VisualizerSelectionRequest {
                value_holder: None,
                subject: response.clone(),
                owner: holons_core::dahn::contract::VisualizerOwner::Visualizer(saved(
                    "PathInspector.RootedNavigationVisualizer",
                )),
                slot: saved("PathInspector.RootNodeSlot"),
                theme: saved("Demo1.DeepOceanTheme"),
                requested_kind: holons_core::dahn::contract::VisualizerKind::Node,
            },
        )
        .expect("committed response selection must remain available");
        let blocked_composition = runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: load_context.clone(),
                    action: TransactionAction::ResolveComposition {
                        request: holons_core::dahn::composition::CompositionRequest {
                            value_holder: None,
                            owner: selected.selected,
                            subject: response.clone(),
                            theme: saved("Demo1.DeepOceanTheme"),
                            demand_slot: None,
                            collection_source: None,
                        },
                    },
                }),
                ExecutionPolicy::default(),
            )
            .await
            .expect_err("a new metadata query must not run in the committed loader");
        assert!(matches!(blocked_composition, HolonError::TransactionAlreadyCommitted { .. }));
        let types = response.related_holons("DescribedBy").unwrap();
        let types = types.read().unwrap().get_members().clone();
        assert_eq!(types.len(), 1);
        let mut witness = inspector.mutation().new_holon(None).unwrap();
        witness.with_descriptor(types[0].clone()).unwrap();
        let response_schema = response.effective_descriptor().unwrap();
        response_schema.available_singular_relationships(&response).unwrap();
        response_schema.available_plural_relationships(&response).unwrap();
        response_schema.afforded_dances().unwrap();
        let selected = holons_core::dahn::select_visualizer(
            &load_context,
            holons_core::dahn::contract::VisualizerSelectionRequest {
                value_holder: None,
                subject: response.clone(),
                owner: holons_core::dahn::contract::VisualizerOwner::Visualizer(saved(
                    "PathInspector.RootedNavigationVisualizer",
                )),
                slot: saved("PathInspector.RootNodeSlot"),
                theme: saved("Demo1.DeepOceanTheme"),
                requested_kind: holons_core::dahn::contract::VisualizerKind::Node,
            },
        )
        .unwrap();
        for _ in 0..2 {
            let composition = runtime.execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: inspector.clone(),
                    action: TransactionAction::ResolveComposition {
                        request: holons_core::dahn::composition::CompositionRequest {
            value_holder: None,
                            owner: selected.selected.clone(),
                            subject: witness.clone().into(),
                            theme: saved("Demo1.DeepOceanTheme"),
                            demand_slot: None,
                            collection_source: None,
                        },
                    },
                }), ExecutionPolicy::default(),
            ).await.expect("initial inspection and retry query metadata through the presentation transaction");
            let MapResult::ResolvedComposition(composition) = composition else {
                panic!("resolved composition")
            };
            assert!(composition
                .data
                .subject_properties
                .iter()
                .any(|property| property.name == "LoadCommitStatus"));
            assert_eq!(
                response.property_value("LoadCommitStatus").unwrap(),
                Some("Complete".to_base_value())
            );
            assert!(!load_context.is_open());
        }
        runtime.session().archive_transaction(&inspector_tx).unwrap();
        drop(inspector);
        runtime.session().archive_transaction(&load_tx).unwrap();
        let loaded_read_tx = runtime.session().begin_transaction().await.unwrap();
        let loaded_read = runtime.session().get_transaction(&loaded_read_tx).unwrap();
        loaded_read
            .lookup()
            .get_saved_holon_by_key(&"BookAuthorInverseSchema".into())
            .expect("reviewed import must be visible through a fresh transaction");
        runtime.session().archive_transaction(&loaded_read_tx).unwrap();
        drop(loaded_read);
        checkpoint("reviewed import on designated Space verified");
        drop(load_context);
        drop(runtime);
        drop(manager);
        conductor.shutdown().await.unwrap();
        drop(conductor);

        // Only this test-owned installation is changed. Production cutover's
        // authenticated roll-forward/fault cases are tested in credential_custody.
        std::fs::write(root.join(".credential-cutover"), b"interrupted fixture").unwrap();
        assert!(HolochainRuntime::launch(vec_to_locked(vec![]), configuration()).await.is_err());
        std::fs::remove_file(root.join(".credential-cutover")).unwrap();
        let protected = vec_to_locked(vec![8; 32]);
        let wrappers = tauri_plugin_holochain::credential_custody::prepare_passphrase_transition(
            &root,
            vec_to_locked(vec![]),
            protected.clone(),
        )
        .await
        .unwrap();
        std::fs::write(
            root.join("keystore/lair-keystore-config.yaml"),
            wrappers.lair_configuration,
        )
        .unwrap();
        std::fs::write(root.join("conductor/databases/db.key"), wrappers.database_key_file)
            .unwrap();
        assert!(HolochainRuntime::launch(vec_to_locked(vec![]), configuration()).await.is_err());
        let conductor = HolochainRuntime::launch(protected.clone(), configuration()).await.unwrap();
        let caller = initialize_app(&conductor, "map_holons", &happ).await.unwrap();
        assert_eq!(
            conductor.native_administration().list_apps().await.unwrap()[0].agent_pub_key,
            author
        );
        let manager = holons_client::init_client_runtime(Some(Arc::new(TrustChannel::new(
            Arc::new(CountingTransport {
                inner: NativeDanceTransport(caller),
                loads: loads.clone(),
                discoveries: discoveries.clone(),
            }),
        ))));
        let runtime = Runtime::new(Arc::new(RuntimeSession::new(manager.clone(), None)));
        let baseline = loads.load(Ordering::SeqCst);
        assert_eq!(
            prepare_core_schema(&runtime, resource_root, None).await.unwrap(),
            CoreSchemaStartup::OpenedExisting
        );
        prepare_space_imports(&runtime, resource_root, CoreSchemaStartup::OpenedExisting, None)
            .await
            .unwrap();
        assert!(!PersonalConstitution::default().prepare_initial_space(&runtime).await.unwrap());
        let reopened = inspect_target(&runtime).await.unwrap();
        assert_eq!(reopened.space, personal_space_id);
        assert_eq!(
            discoveries.load(Ordering::SeqCst),
            2,
            "one guest discovery per cold host runtime"
        );
        assert_eq!(reopened.sovereignty, SovereigntyObservation::AssociationPresent);
        checkpoint("first cold restart verified");
        assert!(!welcome::lifecycle::blockers(&reopened).is_empty());
        let tx = runtime.session().begin_transaction().await.unwrap();
        let context = runtime.session().get_transaction(&tx).unwrap();
        let reopened_space = holons_core::agent_spaces::current_personal_space(&context).unwrap();
        assert_eq!(reopened_space.key().unwrap(), None);
        let reopened_owns = reopened_space
            .related_holons_with_hint(
                CoreRelationshipTypeName::Owns,
                holons_core::RelationshipReadHint::RequireFresh,
            )
            .unwrap();
        assert!(reopened_owns
            .read()
            .unwrap()
            .get_members()
            .iter()
            .any(|member| member.holon_id().unwrap() == descriptor_id));
        let holons_core::agent_spaces::SovereignAgent::Agent(reopened_person) =
            holons_core::agent_spaces::sovereign_agent(&reopened_space).unwrap()
        else {
            panic!("expected the retained sovereign Agent")
        };
        assert_eq!(reopened_person.holon_id().unwrap(), created_id);
        assert_eq!(
            holons_core::SmartReference::new_from_id(
                context.space_read_handle(),
                reopened_person.holon_id().unwrap()
            )
            .lineage_root_id()
            .unwrap(),
            created_id
        );
        assert_eq!(reopened_person.key().unwrap(), None);
        for relationship in ["HasInterior", "OwnedBy"] {
            let related = reopened_person.related_holons(relationship).unwrap();
            let related = related.read().unwrap();
            assert_eq!(related.get_members().len(), 1);
            assert_eq!(related.get_members()[0].holon_id().unwrap(), personal_space_id);
        }
        assert_eq!(
            context
                .lookup()
                .get_saved_holon_by_key(
                    &AgentSpaceHolonTypeName::PersonAgent
                        .descriptor_key(AgentSpaceHolonTypeName::BioSocialAgent)
                )
                .unwrap()
                .holon_id(),
            descriptor_id
        );
        assert!(!context.is_bootstrap_provisioning());
        runtime.session().archive_transaction(&tx).unwrap();
        drop(context);
        // A package/version mismatch must not trigger a replacement Space or reload.
        let incompatible = root.join("incompatible-resources");
        let destination = incompatible.join("resources/core-schema-bootstrap");
        std::fs::create_dir_all(&destination).unwrap();
        let mut manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(resources.join("core-schema-bootstrap/manifest.json")).unwrap(),
        )
        .unwrap();
        manifest["core_schema_key"] = "Unsupported Core Schema version".into();
        std::fs::write(destination.join("manifest.json"), serde_json::to_vec(&manifest).unwrap())
            .unwrap();
        assert!(prepare_core_schema(&runtime, &incompatible, None).await.is_err());
        assert_eq!(inspect_target(&runtime).await.unwrap().space, personal_space_id);
        assert_eq!(
            loads.load(Ordering::SeqCst),
            baseline,
            "Open, missing dependencies and incompatible state must never replay imports"
        );
        drop(runtime);
        assert!(conductor.conductor_handle.get_arbitrary_admin_websocket_port().is_none());
        assert!(conductor.conductor_handle.list_app_interfaces().await.unwrap().is_empty());
        drop(manager);
        conductor.shutdown().await.unwrap();
        drop(conductor);

        // Reconstruct host caches and the conductor after the PersonAgent commit.
        let conductor = HolochainRuntime::launch(protected, configuration()).await.unwrap();
        let caller = initialize_app(&conductor, "map_holons", &happ).await.unwrap();
        let manager = holons_client::init_client_runtime(Some(Arc::new(TrustChannel::new(
            Arc::new(CountingTransport {
                inner: NativeDanceTransport(caller),
                loads: loads.clone(),
                discoveries: discoveries.clone(),
            }),
        ))));
        let reopened_runtime = Runtime::new(Arc::new(RuntimeSession::new(manager.clone(), None)));
        assert_eq!(
            prepare_core_schema(&reopened_runtime, resource_root, None).await.unwrap(),
            CoreSchemaStartup::OpenedExisting
        );
        prepare_space_imports(
            &reopened_runtime,
            resource_root,
            CoreSchemaStartup::OpenedExisting,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            conductor.native_administration().list_apps().await.unwrap()[0].agent_pub_key,
            author
        );
        assert!(!PersonalConstitution::default()
            .prepare_initial_space(&reopened_runtime)
            .await
            .unwrap());
        let observed = inspect_target(&reopened_runtime).await.unwrap();
        assert_eq!(observed.space, personal_space_id);
        assert_eq!(discoveries.load(Ordering::SeqCst), 3, "warm status adds no guest discovery");
        assert_eq!(observed.sovereignty, SovereigntyObservation::AssociationPresent);
        checkpoint("second cold restart verified");
        // A new backend admission object after restart must also refuse constitution.
        assert!(PersonalConstitution::default()
            .submit(
                &reopened_runtime,
                PersonalName {
                    last_name: Some("Repeat".into()),
                    first_name: None,
                    middle_name: None
                },
            )
            .await
            .is_err());
        let tx = reopened_runtime.session().begin_transaction().await.unwrap();
        let context = reopened_runtime.session().get_transaction(&tx).unwrap();
        let retained_designation = context.discover_local_holon_space().unwrap().unwrap();
        assert_eq!(retained_designation.holon_id().unwrap(), id);
        let retained_space = holons_core::agent_spaces::current_personal_space(&context).unwrap();
        assert_eq!(retained_space.holon_id().unwrap(), personal_space_id);
        let association = retained_space
            .related_holons_with_hint(
                AgentSpaceRelationshipTypeName::IsInteriorOf,
                holons_core::RelationshipReadHint::RequireFresh,
            )
            .unwrap();
        let retained_person = {
            let association = association.read().unwrap();
            assert_eq!(association.get_members().len(), 1);
            association.get_members()[0].clone()
        };
        assert_eq!(retained_person.holon_id().unwrap(), created_id);
        assert_eq!(retained_person.key().unwrap(), None);
        assert_eq!(
            holons_core::SmartReference::new_from_id(
                context.space_read_handle(),
                retained_person.holon_id().unwrap()
            )
            .lineage_root_id()
            .unwrap(),
            created_id
        );
        for relationship in ["HasInterior", "OwnedBy"] {
            let related = retained_person.related_holons(relationship).unwrap();
            let related = related.read().unwrap();
            assert_eq!(related.get_members().len(), 1);
            assert_eq!(related.get_members()[0].holon_id().unwrap(), personal_space_id);
        }
        assert_eq!(
            retained_person.property_value(AgentSpacePropertyTypeName::LastName).unwrap(),
            None
        );
        assert_eq!(loads.load(Ordering::SeqCst), baseline);
        reopened_runtime.session().archive_transaction(&tx).unwrap();
        conductor.shutdown().await.unwrap();
        drop(conductor);
        std::fs::remove_dir_all(root).unwrap();
    }
}
