//! Conductora-owned lifecycle state for first-space Core Schema provisioning.
//!
//! The loader job itself is deliberately internal to Conductora.  Normal IPC
//! ingress may observe this gate but cannot select bootstrap provisioning.

use anyhow::Context as _;
use core_types::{ContentSet, FileData, HolonError};
use holons_core::core_shared_objects::transactions::TransactionContext;
use holons_core::reference_layer::{HolonSpaceBehavior, ReadableHolon};
use map_commands_contract::{MapCommand, MapResult, TransactionAction, TransactionCommand};
use map_commands_runtime::{ExecutionPolicy, Runtime};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Component, Path};
use std::sync::Arc;
use std::sync::RwLock;
use std::time::Instant;
use tauri::{AppHandle, Manager};
use tracing::info;

use crate::{runtime::RuntimeState, setup::application_launcher::ApplicationSessionState};
use base_types::{BaseValue, ToBaseValue};
use holons_core::HolonReference;

// Tauri preserves the source `resources/` path below the runtime resource
// directory (including in dev mode under `target/debug/resources`).
const BUNDLE_DIRECTORY: &str = "resources/core-schema-bootstrap";
const MANIFEST_FILENAME: &str = "manifest.json";
const REQUIRED_BOOTSTRAP_PACKAGES: [&str; 13] = [
    "core",
    "validation",
    "dance",
    "dancer",
    "commands",
    "descriptor-runtime",
    "query",
    "query-dance",
    "design-tokens",
    "meta-design-system",
    "theme",
    "agent-spaces",
    "dahn",
];

#[derive(Debug, Deserialize)]
struct BootstrapManifest {
    release_identity: String,
    core_schema_key: String,
    packages: Vec<BootstrapPackage>,
    imports: Vec<BootstrapImport>,
}

#[derive(Debug, Deserialize)]
struct BootstrapPackage {
    name: String,
    import_directory: String,
}

#[derive(Debug, Deserialize)]
struct BootstrapImport {
    path: String,
    sha256: String,
}

/// The only process-local states in which Conductora may accept MAP work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreSchemaBootstrapPhase {
    /// Startup provisioning is running; normal command ingress is blocked.
    Bootstrapping,
    /// The existing or newly provisioned Space and supported Core identity were adopted.
    Ready,
    /// Provisioning failed; normal command ingress remains blocked.
    Failed,
}

/// Process-local gate that protects normal ingress until first-space
/// provisioning has completed.
#[derive(Debug)]
pub struct CoreSchemaBootstrapGate {
    phase: RwLock<CoreSchemaBootstrapPhase>,
}

impl Default for CoreSchemaBootstrapGate {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreSchemaBootstrapGate {
    /// Creates a closed gate for application startup.
    pub fn new() -> Self {
        Self { phase: RwLock::new(CoreSchemaBootstrapPhase::Bootstrapping) }
    }

    /// Returns the current bootstrap phase.
    pub fn phase(&self) -> Result<CoreSchemaBootstrapPhase, HolonError> {
        self.phase.read().map(|phase| *phase).map_err(|error| {
            HolonError::FailedToAcquireLock(format!(
                "CoreSchemaBootstrapGate lock poisoned: {error}"
            ))
        })
    }

    pub(crate) fn begin_environment_change(&self) -> Result<(), HolonError> {
        self.set_phase(CoreSchemaBootstrapPhase::Bootstrapping)
    }

    /// Opens normal ingress only after bootstrap readiness is verified.
    pub fn mark_ready(&self) -> Result<(), HolonError> {
        self.set_phase(CoreSchemaBootstrapPhase::Ready)
    }

    /// Retains a failed state so a running process cannot accept normal work
    /// after bootstrap has failed.
    pub fn mark_failed(&self) -> Result<(), HolonError> {
        self.set_phase(CoreSchemaBootstrapPhase::Failed)
    }

    /// Rejects normal ingress until provisioning has verified readiness.
    pub fn ensure_ready(&self) -> Result<(), HolonError> {
        match self.phase()? {
            CoreSchemaBootstrapPhase::Ready => Ok(()),
            CoreSchemaBootstrapPhase::Bootstrapping => Err(HolonError::ServiceNotAvailable(
                "Core Schema bootstrap is still in progress".to_string(),
            )),
            CoreSchemaBootstrapPhase::Failed => Err(HolonError::ServiceNotAvailable(
                "Core Schema bootstrap failed; restart after resolving the provisioning error"
                    .to_string(),
            )),
        }
    }

    fn set_phase(&self, phase: CoreSchemaBootstrapPhase) -> Result<(), HolonError> {
        let mut current = self.phase.write().map_err(|error| {
            HolonError::FailedToAcquireLock(format!(
                "CoreSchemaBootstrapGate lock poisoned: {error}"
            ))
        })?;
        *current = phase;
        Ok(())
    }
}

/// Startup chooses creation only when the persisted local designation is absent.
/// This describes space/content startup, not sovereign authorization or Dance readiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreSchemaStartup {
    Provisioned,
    OpenedExisting,
}

/// Resolves and adopts the local Space, using persisted discovery on a host cache miss.
/// Errors must never fall back to provisioning.
/// Finding the Space is not proof of sovereign acquisition or authorization.
fn discover_existing_space(context: &Arc<TransactionContext>) -> Result<bool, HolonError> {
    let Some(space) = context.discover_local_holon_space()? else { return Ok(false) };
    let discovered = space.holon_id()?;
    if let Some(adopted) = context.get_space_holon()? {
        if adopted.holon_id()? != discovered {
            return Err(HolonError::InvalidState(
                "Runtime Space differs from its persisted local designation".into(),
            ));
        }
    }
    context.set_space_holon_id(discovered)?;
    Ok(true)
}

/// Opens the persisted local Space or provisions it only when no designation or
/// partial authored state exists. This is intentionally called directly from
/// startup, never through a Tauri command.
pub async fn ensure_core_schema_space(handle: &AppHandle) -> anyhow::Result<CoreSchemaStartup> {
    let gate = handle
        .try_state::<CoreSchemaBootstrapGate>()
        .ok_or_else(|| anyhow::anyhow!("CoreSchemaBootstrapGate is not managed"))?;
    let runtime_state = handle
        .try_state::<RuntimeState>()
        .ok_or_else(|| anyhow::anyhow!("RuntimeState is not managed"))?;
    let runtime = runtime_state
        .read()
        .map_err(|error| anyhow::anyhow!("reading RuntimeState: {error}"))?
        .clone()
        .ok_or_else(|| anyhow::anyhow!("MAP Commands runtime is not initialized"))?;

    let resources = handle.path().resource_dir()?;
    let application = handle.state::<ApplicationSessionState>();
    let result = prepare_core_schema(&runtime, &resources, Some(&application)).await?;
    gate.mark_ready()?;
    Ok(result)
}

/// Shared startup implementation used by the packaged host and native lifecycle tests.
/// No caller may select bootstrap through IPC; absence is discovered from persisted state.
pub(crate) async fn prepare_core_schema(
    runtime: &Runtime,
    resource_root: &Path,
    application: Option<&ApplicationSessionState>,
) -> anyhow::Result<CoreSchemaStartup> {
    let bootstrap_started_at = Instant::now();
    let discovery_tx = runtime.session().begin_transaction().await?;
    let context = runtime.session().get_transaction(&discovery_tx)?;
    let transaction_ms = bootstrap_started_at.elapsed().as_millis();
    let discovery_started = Instant::now();
    let existing = discover_existing_space(&context);
    let discovery_ms = discovery_started.elapsed().as_millis();
    let cleanup_started = Instant::now();
    let archived = runtime.session().archive_transaction(&discovery_tx);
    tracing::info!("[OPEN] transaction_setup_ms={transaction_ms} local_space_discovery_ms={discovery_ms} transaction_cleanup_ms={}", cleanup_started.elapsed().as_millis());
    let existing =
        existing.context("Discovering the persisted local HolonSpace before Provision/Open")?;
    archived?;
    if existing {
        // Supported schema identity is checked without replaying its original validation/load.
        let root = resource_root.join(BUNDLE_DIRECTORY);
        let manifest: BootstrapManifest =
            serde_json::from_slice(&std::fs::read(root.join(MANIFEST_FILENAME))?)?;
        let compatibility_started = Instant::now();
        let verify_tx = runtime.session().begin_transaction().await?;
        let verify_context = runtime.session().get_transaction(&verify_tx)?;
        let verified = verify_context
            .lookup()
            .get_saved_holon_by_key(&manifest.core_schema_key.clone().into());
        let archived = runtime.session().archive_transaction(&verify_tx);
        verified.map_err(|error| match error {
            HolonError::HolonNotFound(_) => anyhow::Error::new(
                tauri_plugin_holochain::HolochainRuntimeError::IncompatibleEnvironment(format!(
                    "Existing local Space lacks the supported CoreSchema key {}; Open cannot reprovision or upgrade it: {error}", manifest.core_schema_key
                ))
            ),
            other => anyhow::Error::new(other).context("Reading the retained CoreSchema key"),
        })?;
        archived?;
        tracing::info!(
            "[OPEN] Supported CoreSchema identity lookup: {}ms",
            compatibility_started.elapsed().as_millis()
        );
        info!("Opened retained local Space without bootstrap import replay");
        return Ok(CoreSchemaStartup::OpenedExisting);
    }
    if runtime.session().space_manager().get_space_holon_id()?.is_some() {
        anyhow::bail!("Runtime Space has no persisted local designation; refusing replacement");
    }

    if let Some(application) = application {
        application.mark_preparing_core_schema().map_err(anyhow::Error::msg)?;
    }
    let input_started_at = Instant::now();
    let content_set = bootstrap_content_set_from_directory(&resource_root.join(BUNDLE_DIRECTORY))?;
    let input_millis = input_started_at.elapsed().as_millis();
    let tx_id = runtime.session().begin_transaction().await?;
    let context = runtime.session().get_transaction(&tx_id)?;
    context.enable_bootstrap_provisioning();
    context.stage_bootstrap_space()?;

    if let Some(application) = application {
        application.mark_loading_core_schema().map_err(anyhow::Error::msg)?;
    }
    let load_started_at = Instant::now();
    let result = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: context.clone(),
                action: TransactionAction::LoadHolons { content_set },
            }),
            ExecutionPolicy::default(),
        )
        .await;
    let load_millis = load_started_at.elapsed().as_millis();
    let result = result?;
    require_complete_load(&result, "Core Schema bootstrap").inspect_err(|error| {
        if let MapResult::Reference(response) = &result {
            match bootstrap_diagnostics(response) {
                Ok(details) => tracing::error!(%error, %details, "Core Schema bootstrap failed"),
                Err(cause) => tracing::warn!(%error, %cause, "Cannot read bootstrap diagnostics"),
            }
        }
    })?;
    runtime.session().archive_transaction(&tx_id)?;

    if let Some(application) = application {
        application.mark_verifying_core_schema().map_err(anyhow::Error::msg)?;
    }
    if runtime.session().space_manager().get_space_holon_id()?.is_none() {
        return Err(anyhow::anyhow!(
            "Core Schema bootstrap completed without injecting a LocalHolonSpace"
        ));
    }

    info!(
        "[PERF-688] conductora_bootstrap: input_ms={} load_and_commit_ms={} total_ms={}",
        input_millis,
        load_millis,
        bootstrap_started_at.elapsed().as_millis(),
    );
    Ok(CoreSchemaStartup::Provisioned)
}

/// Read the returned carriers locally. A rejected bootstrap can include the
/// keyless Space itself, which has no loader source or filename.
fn bootstrap_diagnostics(response: &HolonReference) -> Result<String, HolonError> {
    fn members(reference: &HolonReference, name: &str) -> Result<Vec<HolonReference>, HolonError> {
        let collection = reference.related_holons(name)?;
        let guard =
            collection.read().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
        Ok(guard.get_members().clone())
    }

    fn field(reference: &HolonReference, name: &str) -> Option<String> {
        match reference.property_value(name).ok()? {
            Some(BaseValue::StringValue(value)) => Some(value.0),
            _ => None,
        }
    }

    let mut findings = Vec::new();
    let mut rejected_count = 0;
    let commits = members(response, "LoadCommitResponse")?;
    for commit in &commits {
        for rejected in members(commit, "RejectedHolons")? {
            rejected_count += 1;
            let HolonReference::Staged(staged) = rejected else { continue };
            let key =
                staged.key()?.map(|key| key.0).unwrap_or_else(|| staged.reference_id_string());
            for finding in staged.validation_findings()? {
                let dependency = matches!(
                    finding.kind,
                    core_types::CommitValidationViolationKind::UnresolvedLocalDependency
                );
                findings
                    .push((dependency, format!("{key}: {:?}: {}", finding.kind, finding.message)));
            }
        }
        for carrier in members(commit, "HasValidationFinding")? {
            let subject = field(&carrier, "HolonIdentity").unwrap_or_else(|| "Commit".into());
            let kind = field(&carrier, "ViolationKind").unwrap_or_default();
            let message = field(&carrier, "Message").unwrap_or_default();
            findings.push((
                kind == "UnresolvedLocalDependency",
                format!("{subject}: {kind}: {message}"),
            ));
        }
    }
    // Loads skipped before Commit carry loader diagnostics only.
    if commits.is_empty() {
        for diagnostic in members(response, "HasDiagnostic")? {
            let source = field(&diagnostic, "Filename").unwrap_or_else(|| "Loader".into());
            let message = field(&diagnostic, "Message").unwrap_or_default();
            findings.push((false, format!("{source}: {message}")));
        }
    }
    let summary = field(response, "DanceSummary").unwrap_or_default();
    let count = findings.len();
    findings.sort();
    let details =
        findings.into_iter().take(20).map(|(_, text)| text).collect::<Vec<_>>().join("; ");
    Ok(format!("{summary} ({rejected_count} rejected holons, {count} findings): {details}"))
}

/// Only Complete permits lifecycle advancement. Failed loads retain their ordinary
/// transaction/result state for diagnostics and supported remediation/resubmission.
pub(crate) fn require_complete_load(result: &MapResult, label: &str) -> anyhow::Result<()> {
    let MapResult::Reference(response) = result else {
        anyhow::bail!("{label} returned no load response");
    };
    let status = response.property_value("LoadCommitStatus")?;
    if status != Some("Complete".to_base_value()) {
        anyhow::bail!("{label} did not complete: {status:?}; retained work requires remediation");
    }
    Ok(())
}

pub(crate) fn bootstrap_content_set_from_directory(
    bundle_directory: &Path,
) -> anyhow::Result<ContentSet> {
    let manifest_path = bundle_directory.join(MANIFEST_FILENAME);
    let manifest: BootstrapManifest = serde_json::from_slice(
        &std::fs::read(&manifest_path)
            .map_err(|error| anyhow::anyhow!("reading {}: {error}", manifest_path.display()))?,
    )
    .map_err(|error| anyhow::anyhow!("parsing {}: {error}", manifest_path.display()))?;

    if manifest.release_identity.is_empty()
        || manifest.core_schema_key.is_empty()
        || manifest.imports.is_empty()
        || manifest.packages.len() != REQUIRED_BOOTSTRAP_PACKAGES.len()
        || manifest
            .packages
            .iter()
            .map(|package| package.name.as_str())
            .ne(REQUIRED_BOOTSTRAP_PACKAGES)
        || manifest.packages.iter().any(|package| package.import_directory != package.name)
    {
        anyhow::bail!("Core Schema bootstrap manifest is incomplete or incompatible");
    }

    let mut files_to_load = Vec::with_capacity(manifest.imports.len());
    for import in manifest.imports {
        let relative_path = Path::new(&import.path);
        if relative_path.is_absolute()
            || relative_path
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            anyhow::bail!("bootstrap manifest contains unsafe import path {}", import.path);
        }

        let path = bundle_directory.join(relative_path);
        let raw_contents = std::fs::read_to_string(&path)
            .map_err(|error| anyhow::anyhow!("reading {}: {error}", path.display()))?;
        let actual_digest = sha256_hex(raw_contents.as_bytes());
        if actual_digest != import.sha256 {
            anyhow::bail!(
                "bootstrap import digest mismatch for {} (expected {}, found {})",
                import.path,
                import.sha256,
                actual_digest
            );
        }

        files_to_load.push(FileData { filename: import.path, raw_contents });
    }

    Ok(ContentSet { files_to_load })
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn only_complete_load_results_allow_startup_to_advance() -> Result<(), HolonError> {
        use holons_core::WritableHolon;
        let manager = holons_client::init_client_runtime(None);
        let context = manager.get_transaction_manager().open_public_transaction(manager.clone())?;
        for status in ["Complete", "Rejected", "Skipped", "Unknown"] {
            let mut result = context.mutation().new_holon(Some(status.into()))?;
            result.with_property_value("LoadCommitStatus", status)?;
            assert_eq!(
                require_complete_load(&MapResult::Reference(result.into()), "bootstrap").is_ok(),
                status == "Complete"
            );
        }
        let missing = context.mutation().new_holon(None)?;
        assert!(require_complete_load(&MapResult::Reference(missing.into()), "bootstrap").is_err());
        Ok(())
    }

    #[derive(Debug)]
    struct DiscoveryTransport {
        persisted: Option<core_types::HolonId>,
        adopt_during_discovery: Option<core_types::HolonId>,
    }

    #[async_trait::async_trait]
    impl holons_core::dances::DanceInitiator for DiscoveryTransport {
        async fn initiate_dance(
            &self,
            context: &Arc<TransactionContext>,
            request: holons_core::dances::DanceRequest,
        ) -> holons_core::dances::DanceResponse {
            use holons_core::dances::{DanceResponse, ResponseBody, ResponseStatusCode};
            assert_eq!(request.dance_name.0, "discover_local_holon_space");
            assert!(!context.is_bootstrap_provisioning());
            if let Some(adopted) = &self.adopt_during_discovery {
                context.set_space_holon_id(adopted.clone()).unwrap();
            }
            let body = self
                .persisted
                .clone()
                .map(|id| {
                    ResponseBody::HolonReference(holons_core::HolonReference::smart_from_id(
                        context.space_read_handle(),
                        id,
                    ))
                })
                .unwrap_or(ResponseBody::None);
            DanceResponse::new(ResponseStatusCode::OK, "Discovered".into(), body, None)
        }
    }

    #[test]
    fn startup_adopts_on_cache_miss_and_reuses_host_identity() -> Result<(), HolonError> {
        use core_types::{HolonId, LocalId};
        let id = HolonId::Local(LocalId(vec![8; 39]));
        for persisted in [None, Some(id.clone())] {
            let manager = holons_client::init_client_runtime(Some(Arc::new(DiscoveryTransport {
                persisted: persisted.clone(),
                adopt_during_discovery: None,
            })));
            let context =
                manager.get_transaction_manager().open_public_transaction(manager.clone())?;
            assert_eq!(discover_existing_space(&context)?, persisted.is_some());
            assert_eq!(manager.get_space_holon_id()?, persisted);
            assert!(!context.is_bootstrap_provisioning());
        }
        // An adopted identity resolves locally, without a guest transport.
        let manager = holons_client::init_client_runtime(None);
        let adopted = HolonId::Local(LocalId(vec![9; 39]));
        manager.set_space_holon_id(adopted.clone())?;
        let context = manager.get_transaction_manager().open_public_transaction(manager.clone())?;
        assert!(discover_existing_space(&context)?);
        assert_eq!(manager.get_space_holon_id()?, Some(adopted.clone()));

        // A conflicting adoption during a cold discovery still cannot be replaced.
        let manager = holons_client::init_client_runtime(Some(Arc::new(DiscoveryTransport {
            persisted: Some(id),
            adopt_during_discovery: Some(adopted.clone()),
        })));
        let context = manager.get_transaction_manager().open_public_transaction(manager.clone())?;
        assert!(discover_existing_space(&context).is_err());
        assert_eq!(manager.get_space_holon_id()?, Some(adopted));
        Ok(())
    }

    static TEMP_DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn temporary_bundle_directory() -> anyhow::Result<std::path::PathBuf> {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let sequence = TEMP_DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!(
            "conductora-bootstrap-{}-{}-{}",
            std::process::id(),
            timestamp,
            sequence
        ));
        fs::create_dir_all(&directory)?;
        Ok(directory)
    }

    #[test]
    fn gate_rejects_ingress_until_marked_ready() {
        let gate = CoreSchemaBootstrapGate::new();

        assert!(gate.ensure_ready().is_err());
        gate.mark_ready().expect("mark ready");
        assert!(gate.ensure_ready().is_ok());
    }

    #[test]
    fn failed_gate_remains_closed() {
        let gate = CoreSchemaBootstrapGate::new();

        gate.mark_failed().expect("mark failed");
        assert_eq!(gate.phase().expect("phase"), CoreSchemaBootstrapPhase::Failed);
        assert!(gate.ensure_ready().is_err());
    }

    #[test]
    fn bundle_reader_accepts_manifest_selected_imports() -> anyhow::Result<()> {
        let directory = temporary_bundle_directory()?;
        let imports = directory.join("imports");
        fs::create_dir_all(&imports)?;
        let contents = "{\"holons\":[]}";
        let digest = sha256_hex(contents.as_bytes());
        fs::write(imports.join("core.json"), contents)?;
        fs::write(
            directory.join(MANIFEST_FILENAME),
            format!(
                "{{\"release_identity\":\"MAP Core Schema-v0.0.11\",\"core_schema_key\":\"MAP Core Schema-v0.0.11\",\"packages\":[{{\"name\":\"core\",\"import_directory\":\"core\"}},{{\"name\":\"validation\",\"import_directory\":\"validation\"}},{{\"name\":\"dance\",\"import_directory\":\"dance\"}},{{\"name\":\"dancer\",\"import_directory\":\"dancer\"}},{{\"name\":\"commands\",\"import_directory\":\"commands\"}},{{\"name\":\"descriptor-runtime\",\"import_directory\":\"descriptor-runtime\"}},{{\"name\":\"query\",\"import_directory\":\"query\"}},{{\"name\":\"query-dance\",\"import_directory\":\"query-dance\"}},{{\"name\":\"design-tokens\",\"import_directory\":\"design-tokens\"}},{{\"name\":\"meta-design-system\",\"import_directory\":\"meta-design-system\"}},{{\"name\":\"theme\",\"import_directory\":\"theme\"}},{{\"name\":\"agent-spaces\",\"import_directory\":\"agent-spaces\"}},{{\"name\":\"dahn\",\"import_directory\":\"dahn\"}}],\"imports\":[{{\"path\":\"imports/core.json\",\"sha256\":\"{digest}\"}}]}}"
            ),
        )?;

        let content_set = bootstrap_content_set_from_directory(&directory)?;
        assert_eq!(content_set.files_to_load.len(), 1);
        assert_eq!(content_set.files_to_load[0].filename, "imports/core.json");

        fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn bundle_reader_rejects_digest_mismatch() -> anyhow::Result<()> {
        let directory = temporary_bundle_directory()?;
        let imports = directory.join("imports");
        fs::create_dir_all(&imports)?;
        fs::write(imports.join("core.json"), "{\"holons\":[]}")?;
        fs::write(
            directory.join(MANIFEST_FILENAME),
            "{\"release_identity\":\"MAP Core Schema-v0.0.11\",\"core_schema_key\":\"MAP Core Schema-v0.0.11\",\"packages\":[{\"name\":\"core\",\"import_directory\":\"core\"},{\"name\":\"validation\",\"import_directory\":\"validation\"},{\"name\":\"dance\",\"import_directory\":\"dance\"},{\"name\":\"dancer\",\"import_directory\":\"dancer\"},{\"name\":\"commands\",\"import_directory\":\"commands\"},{\"name\":\"descriptor-runtime\",\"import_directory\":\"descriptor-runtime\"},{\"name\":\"query\",\"import_directory\":\"query\"},{\"name\":\"query-dance\",\"import_directory\":\"query-dance\"},{\"name\":\"design-tokens\",\"import_directory\":\"design-tokens\"},{\"name\":\"meta-design-system\",\"import_directory\":\"meta-design-system\"},{\"name\":\"theme\",\"import_directory\":\"theme\"},{\"name\":\"agent-spaces\",\"import_directory\":\"agent-spaces\"},{\"name\":\"dahn\",\"import_directory\":\"dahn\"}],\"imports\":[{\"path\":\"imports/core.json\",\"sha256\":\"invalid\"}]}",
        )?;

        let error = bootstrap_content_set_from_directory(&directory).expect_err("digest mismatch");
        assert!(error.to_string().contains("digest mismatch"));
        fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[test]
    fn bundle_reader_test_directories_are_unique() -> anyhow::Result<()> {
        let first = temporary_bundle_directory()?;
        let second = temporary_bundle_directory()?;

        assert_ne!(first, second);

        fs::remove_dir_all(first)?;
        fs::remove_dir_all(second)?;
        Ok(())
    }

    #[test]
    fn packaged_bundle_matches_the_generated_bootstrap_bundle() -> anyhow::Result<()> {
        let repository_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let generated_bundle = repository_root.join("generated/core-schema-bootstrap");
        let packaged_bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join(BUNDLE_DIRECTORY);

        assert_eq!(
            fs::read(generated_bundle.join(MANIFEST_FILENAME))?,
            fs::read(packaged_bundle.join(MANIFEST_FILENAME))?,
            "Conductora's packaged bootstrap manifest must be refreshed from the generated bundle"
        );
        assert_eq!(
            bootstrap_content_set_from_directory(&generated_bundle)?.files_to_load,
            bootstrap_content_set_from_directory(&packaged_bundle)?.files_to_load,
            "Conductora's packaged bootstrap imports must match the generated bundle"
        );

        Ok(())
    }
}
