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
        // A read-only compatibility rejection starts no backend and must not fence
        // Welcome's explicit fresh-environment action. Launch still rechecks under lease.
        HolochainRuntime::check_environment_version(&config)?;
        *current = BackendState::Fenced { _retained: None };
        let runtime = Arc::new(HolochainRuntime::launch(passphrase, config).await?);
        *current = BackendState::Running(runtime.clone());
        Ok(runtime)
    }

    /// Reset only after confirmed shutdown; the previous store goes to system Trash.
    pub(crate) async fn reset(&self, base: &std::path::Path) -> anyhow::Result<std::path::PathBuf> {
        self.stop().await?;
        let previous = welcome::environment::selected_root(base)?;
        // Shutdown releases this process's lease. Reacquire for offline disposal so
        // a different supported runtime cannot still be using the previous store.
        let _lease = match previous.symlink_metadata() {
            Ok(_) => Some(tauri_plugin_holochain::InstallationLease::acquire(&previous)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        welcome::environment::reset_environment(base)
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
    async fn incompatible_environment_before_launch_allows_fresh_selection() {
        let base = tempdir::TempDir::new("backend-incompatible-environment").unwrap();
        let original = welcome::environment::selected_root(base.path()).unwrap();
        std::fs::create_dir_all(&original).unwrap();
        let retained = original.join("existing-state");
        std::fs::write(&retained, b"preserve old Space").unwrap();
        let backend = NativeBackend::default();
        let error = backend
            .start(
                tauri_plugin_holochain::vec_to_locked(vec![]),
                HolochainPluginConfig::new(original.clone(), Default::default()).backend_only(true),
            )
            .await
            .err()
            .expect("old environment must be refused");
        assert!(error.chain().any(|cause| matches!(
            cause.downcast_ref::<tauri_plugin_holochain::HolochainRuntimeError>(),
            Some(tauri_plugin_holochain::HolochainRuntimeError::IncompatibleEnvironment(_))
        )));
        assert!(backend.can_change_environment(), "preflight rejection has no uncertain backend");
        assert_eq!(std::fs::read(&retained).unwrap(), b"preserve old Space");
        let fresh = backend.reset(base.path()).await.unwrap();
        assert_ne!(fresh, original);
        assert_eq!(welcome::environment::selected_root(base.path()).unwrap(), fresh);
        assert!(!original.exists(), "explicit reset moves the old environment to Trash");
    }

    #[tokio::test]
    async fn reset_refuses_an_environment_held_by_another_owner() {
        let base = tempdir::TempDir::new("backend-reset-exclusion").unwrap();
        let original = welcome::environment::selected_root(base.path()).unwrap();
        std::fs::create_dir(&original).unwrap();
        std::fs::write(original.join("identity"), b"in use").unwrap();
        let _owner = tauri_plugin_holochain::InstallationLease::acquire(&original).unwrap();
        assert!(NativeBackend::default().reset(base.path()).await.is_err());
        assert_eq!(welcome::environment::selected_root(base.path()).unwrap(), original);
        assert_eq!(std::fs::read(original.join("identity")).unwrap(), b"in use");
        assert!(!base.path().join("environments").exists());
    }

    #[tokio::test]
    async fn failed_backend_launch_fences_replacement_and_selection() {
        let base = tempdir::TempDir::new("backend-launch-failure").unwrap();
        let original = welcome::environment::selected_root(base.path()).unwrap();
        let invalid = base.path().join("not-a-directory");
        std::fs::write(&invalid, "test").unwrap();
        let backend = NativeBackend::default();
        let config = || {
            HolochainPluginConfig::new(invalid.clone(), Default::default())
                .backend_only(true)
                .dev_mode(true)
        };
        assert!(backend
            .start(tauri_plugin_holochain::vec_to_locked(vec![]), config())
            .await
            .is_err());
        assert!(backend
            .start(tauri_plugin_holochain::vec_to_locked(vec![]), config())
            .await
            .is_err());
        assert!(backend.reset(base.path()).await.is_err());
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
        assert!(backend.reset(base.path()).await.is_err());
        assert_eq!(welcome::environment::selected_root(base.path()).unwrap(), original);
    }
}
