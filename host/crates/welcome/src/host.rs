//! Native integration supplied by the application shell, never by IPC callers.
use map_commands_runtime::{application_launch::ApplicationSessionPhase, Runtime};
use std::path::PathBuf;
use tauri::AppHandle;

/// Hooks into the already configured application; Welcome owns its workflow and policy.
pub struct HostServices {
    pub startup: fn(&AppHandle) -> Result<(ApplicationSessionPhase, bool), String>,
    pub runtime: fn(&AppHandle) -> Result<Runtime, String>,
    pub startup_failure: fn(&AppHandle) -> Result<Option<String>, String>,
    pub environment_base: fn() -> anyhow::Result<PathBuf>,
    pub environment_change_available: fn(&AppHandle) -> bool,
    pub prepare_environment_change: fn(&AppHandle, &EnvironmentChange) -> Result<(), String>,
    pub change_environment: fn(AppHandle, EnvironmentChange) -> EnvironmentChangeFuture,
}

/// Native transition intent. Saved identifiers are validated against local
/// inventory before selection and carry no Agent/Space authority.
pub enum EnvironmentChange {
    Fresh,
    Saved(String),
}

pub type EnvironmentChangeFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>;
