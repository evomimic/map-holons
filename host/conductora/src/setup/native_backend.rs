//! Replaceable packaged conductor ownership, independent of the Tauri plugin/shell.
use std::sync::Arc;
use tauri_plugin_holochain::{HolochainPluginConfig, HolochainRuntime, SharedLockedArray};

#[derive(Default)]
pub(crate) struct NativeBackend {
    current: tokio::sync::Mutex<BackendState>,
    initial_startup_claimed: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
enum BackendState {
    #[default]
    Stopped,
    Running(Arc<HolochainRuntime>),
    // Keep any uncertain old runtime alive and prevent replacement/retry until
    // an actual application restart; dropping a future is not confirmed shutdown.
    Fenced {
        _retained: Option<Arc<HolochainRuntime>>,
    },
}

impl NativeBackend {
    /// Process-launch maintenance intent must not carry into a new environment.
    pub(crate) fn take_initial_startup(&self) -> bool {
        !self.initial_startup_claimed.swap(true, std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn can_change_environment(&self) -> bool {
        self.current
            .try_lock()
            .is_ok_and(|current| !matches!(*current, BackendState::Fenced { .. }))
    }

    pub(crate) async fn start(
        &self,
        passphrase: SharedLockedArray,
        config: HolochainPluginConfig,
    ) -> anyhow::Result<Arc<HolochainRuntime>> {
        let mut current = self.current.lock().await;
        anyhow::ensure!(
            matches!(*current, BackendState::Stopped),
            "The previous backend is active or uncertain; replacement is unavailable"
        );
        anyhow::ensure!(config.backend_only, "Packaged backend requires native-only access");
        *current = BackendState::Fenced { _retained: None };
        let runtime = Arc::new(HolochainRuntime::launch(passphrase, config).await?);
        *current = BackendState::Running(runtime.clone());
        Ok(runtime)
    }

    /// Selection changes only after confirmed shutdown; both stores remain intact.
    pub(crate) async fn stop_and_select(
        &self,
        base: &std::path::Path,
        choice: &welcome::host::EnvironmentChange,
    ) -> anyhow::Result<std::path::PathBuf> {
        use welcome::{environment, host::EnvironmentChange};
        if let EnvironmentChange::Saved(id) = choice {
            let path = environment::environment_path(base, id)?;
            anyhow::ensure!(
                path != environment::selected_root(base)?,
                "This environment is already active"
            );
        }
        self.stop().await?;
        match choice {
            EnvironmentChange::Fresh => environment::create_environment(base),
            EnvironmentChange::Saved(id) => {
                environment::activate_environment(base, id)?;
                environment::selected_root(base)
            }
        }
    }

    /// Keep the old handle on shutdown failure. A new environment must never be
    /// selected or launched until the previous conductor confirms shutdown.
    pub(crate) async fn stop(&self) -> anyhow::Result<()> {
        let mut current = self.current.lock().await;
        let runtime = match &*current {
            BackendState::Stopped => return Ok(()),
            BackendState::Running(runtime) => runtime.clone(),
            BackendState::Fenced { .. } => anyhow::bail!(
                "Backend lifecycle outcome is uncertain; restart MAP before changing environments"
            ),
        };
        *current = BackendState::Fenced { _retained: Some(runtime.clone()) };
        runtime.shutdown().await?;
        *current = BackendState::Stopped;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn process_launch_maintenance_is_not_reissued_on_environment_change() {
        let backend = NativeBackend::default();
        assert!(backend.take_initial_startup());
        assert!(!backend.take_initial_startup());
    }

    #[tokio::test]
    async fn failed_backend_launch_fences_replacement_and_selection() {
        let base = tempdir::TempDir::new("backend-launch-failure").unwrap();
        let original = welcome::environment::selected_root(base.path()).unwrap();
        let invalid = base.path().join("not-a-directory");
        std::fs::write(&invalid, "test").unwrap();
        let backend = NativeBackend::default();
        let config =
            || HolochainPluginConfig::new(invalid.clone(), Default::default()).backend_only(true);
        assert!(backend
            .start(tauri_plugin_holochain::vec_to_locked(vec![]), config())
            .await
            .is_err());
        assert!(backend
            .start(tauri_plugin_holochain::vec_to_locked(vec![]), config())
            .await
            .is_err());
        assert!(backend
            .stop_and_select(base.path(), &welcome::host::EnvironmentChange::Fresh)
            .await
            .is_err());
        assert_eq!(welcome::environment::selected_root(base.path()).unwrap(), original);
    }

    #[tokio::test]
    async fn uncertain_backend_cannot_select_another_environment() {
        // This is the state left by cancellation/panic before confirmed shutdown.
        let backend = NativeBackend {
            current: tokio::sync::Mutex::new(BackendState::Fenced { _retained: None }),
            ..Default::default()
        };
        let base = tempdir::TempDir::new("backend-shutdown-unknown").unwrap();
        let original = welcome::environment::selected_root(base.path()).unwrap();
        assert!(!backend.can_change_environment());
        assert!(backend
            .stop_and_select(base.path(), &welcome::host::EnvironmentChange::Fresh)
            .await
            .is_err());
        assert_eq!(welcome::environment::selected_root(base.path()).unwrap(), original);
    }
}
