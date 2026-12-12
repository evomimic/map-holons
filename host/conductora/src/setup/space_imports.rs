//! Loads configured definition packages only on first provisioning and checks
//! newly loaded definitions once. Open reuses committed definitions. It never activates a Dancer.
use core_types::{ContentSet, FileData};
use holons_core::ReadableHolon;
use holons_loader_client::{LoaderTarget, RawRelationshipEndpoints};
use map_commands_contract::{MapCommand, TransactionAction, TransactionCommand};
use map_commands_runtime::{ExecutionPolicy, Runtime};
use serde::Deserialize;
use std::path::{Component, Path};
use tauri::{AppHandle, Manager};

use super::application_launcher::ApplicationSessionState;
use super::core_schema_bootstrap::{require_complete_load, CoreSchemaStartup};
use crate::runtime::RuntimeState;

const IMPORT_ROOT: &str = "resources";
const IMPORT_SET_FILENAME: &str = "space-imports.json";

#[derive(Debug, Deserialize)]
struct SpaceImportSet {
    imports: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DefinitionFile {
    holons: Vec<RequiredDefinition>,
}
#[derive(Debug, Deserialize)]
struct RequiredDefinition {
    key: String,
    #[serde(rename = "type")]
    descriptor: String,
    #[serde(default)]
    relationships: Vec<RawRelationshipEndpoints>,
}

pub async fn ensure_configured_space_imports(
    handle: &AppHandle,
    startup: CoreSchemaStartup,
) -> anyhow::Result<()> {
    let resources = handle.path().resource_dir()?;
    let runtime = handle
        .state::<RuntimeState>()
        .read()
        .map_err(|e| anyhow::anyhow!(e.to_string()))?
        .clone()
        .ok_or_else(|| anyhow::anyhow!("MAP Commands runtime is not initialized"))?;
    let application = handle.state::<ApplicationSessionState>();
    prepare_space_imports(&runtime, &resources, startup, Some(&application)).await
}

/// The same orchestration runs in the packaged host and real-runtime tests.
/// Existing state is inspected, never repaired by replaying create imports.
pub(crate) async fn prepare_space_imports(
    runtime: &Runtime,
    resources: &Path,
    startup: CoreSchemaStartup,
    application: Option<&ApplicationSessionState>,
) -> anyhow::Result<()> {
    if startup == CoreSchemaStartup::OpenedExisting {
        tracing::info!(
            "Using committed packaged definitions without import replay or graph revalidation"
        );
        return Ok(());
    }
    let import_root = resources.join(IMPORT_ROOT);
    let imports: SpaceImportSet =
        serde_json::from_slice(&std::fs::read(import_root.join(IMPORT_SET_FILENAME))?)?;
    let mut required = Vec::new();
    for import in imports.imports {
        let relative = safe_relative_path(&import)?;
        let raw = std::fs::read_to_string(import_root.join(relative))?;
        let definitions: DefinitionFile = serde_json::from_str(&raw)?;
        required.extend(definitions.holons);
        if let Some(application) = application {
            application.mark_loading_space_definitions().map_err(anyhow::Error::msg)?;
        }
        let started = std::time::Instant::now();
        let tx = runtime.session().begin_transaction().await?;
        let context = runtime.session().get_transaction(&tx)?;
        let result = runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context,
                    action: TransactionAction::LoadHolons {
                        content_set: ContentSet {
                            files_to_load: vec![FileData {
                                filename: import.clone(),
                                raw_contents: raw,
                            }],
                        },
                    },
                }),
                ExecutionPolicy::default(),
            )
            .await?;
        require_complete_load(&result, &format!("schema import {import}"))?;
        runtime.session().archive_transaction(&tx)?;
        tracing::info!(
            "Provisioned configured definitions: {import}, elapsed_ms={}",
            started.elapsed().as_millis()
        );
    }
    if let Some(application) = application {
        application.mark_verifying_space_definitions().map_err(anyhow::Error::msg)?;
    }
    verify_definitions(runtime, &required).await
}

async fn verify_definitions(
    runtime: &Runtime,
    required: &[RequiredDefinition],
) -> anyhow::Result<()> {
    let tx = runtime.session().begin_transaction().await?;
    let checked = (|| -> anyhow::Result<()> {
        let context = runtime.session().get_transaction(&tx)?;
        for definition in required {
            let saved = context.lookup().get_saved_holon_by_key(&definition.key.clone().into())?;
            let descriptor = [LoaderTarget::Key(definition.descriptor.clone())];
            let relationships = std::iter::once(("DescribedBy", descriptor.as_slice())).chain(
                definition.relationships.iter().map(|r| (r.name.as_str(), r.targets.as_slice())),
            );
            for (name, expected) in relationships {
                let related = saved.related_holons(name)?;
                let targets = related.read()?.get_members().clone();
                if expected.iter().any(|target| matches!(target, LoaderTarget::LoadingSpace)) {
                    let designated = context.get_space_holon()?.ok_or_else(|| {
                        anyhow::anyhow!("Cannot verify packaged contextual targets without a designated Space")
                    })?.holon_id()?;
                    let ids = targets
                        .iter()
                        .map(ReadableHolon::holon_id)
                        .collect::<Result<Vec<_>, _>>()?;
                    if !ids.contains(&designated) {
                        anyhow::bail!("Packaged foundation is incomplete or incompatible: {} lacks {name} to designated Space {designated:?}; explicit remediation/Upgrade is required", definition.key);
                    }
                }
                if expected.iter().any(|target| matches!(target, LoaderTarget::Key(_))) {
                    let keys =
                        targets.iter().map(ReadableHolon::key).collect::<Result<Vec<_>, _>>()?;
                    for target in expected {
                        if let LoaderTarget::Key(key) = target {
                            if !keys.iter().flatten().any(|actual| &actual.0 == key) {
                                anyhow::bail!("Packaged foundation is incomplete or incompatible: {} lacks {name} -> {key}; explicit remediation/Upgrade is required", definition.key);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    })();
    let archived = runtime.session().archive_transaction(&tx);
    checked?;
    archived?;
    tracing::info!(
        "Verified packaged definition dependencies without import replay: {} definitions",
        required.len()
    );
    Ok(())
}

fn safe_relative_path(value: &str) -> anyhow::Result<&Path> {
    let path = Path::new(value);
    if path.is_absolute() || path.components().any(|c| !matches!(c, Component::Normal(_))) {
        anyhow::bail!("space import path must be a normal relative path: {value}");
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use map_commands_runtime::RuntimeSession;
    use std::sync::Arc;

    #[test]
    fn packaged_navigator_keeps_the_contextual_target_for_verification() -> anyhow::Result<()> {
        let file: DefinitionFile = serde_json::from_str(include_str!(
            "../../resources/house-troupe/space-navigator/imports/schema.json"
        ))?;
        let navigator =
            file.holons.iter().find(|holon| holon.key == "SpaceNavigator.Dancer").unwrap();
        let spaces = navigator
            .relationships
            .iter()
            .find(|edge| edge.name == "AffordedByHolonSpace")
            .unwrap();
        assert_eq!(spaces.targets, [LoaderTarget::LoadingSpace]);
        Ok(())
    }

    #[tokio::test]
    async fn open_reuses_committed_definitions_without_reading_import_files() {
        // There is no transport and no import directory. Any replay, lookup or
        // graph audit would fail; normal Open must not perform those operations.
        let manager = holons_client::init_client_runtime(None);
        let runtime = Runtime::new(Arc::new(RuntimeSession::new(manager, None)));
        prepare_space_imports(
            &runtime,
            Path::new("imports-must-not-be-read-on-open"),
            CoreSchemaStartup::OpenedExisting,
            None,
        )
        .await
        .unwrap();
    }
}
