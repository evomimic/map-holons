//! Trusted in-process environment transition. The native shell is never restarted.
use super::{
    app_builder::AppBuilder, application_launcher::ApplicationSessionState,
    core_schema_bootstrap::CoreSchemaBootstrapGate, native_backend::NativeBackend,
};
use futures::FutureExt;
use map_commands_runtime::personal_constitution::PersonalConstitution;
use tauri::{AppHandle, Manager};
use welcome::host::{EnvironmentChange, EnvironmentChangeFuture};

/// Validate without mutation first; only then fence the old session and observers.
pub(crate) fn prepare(handle: &AppHandle, change: &EnvironmentChange) -> Result<(), String> {
    if crate::env::development_enabled()
        || !cfg!(all(feature = "local-constitution", debug_assertions))
    {
        return Err(
            "In-process environment changes require the packaged engineering profile".into()
        );
    }
    if !handle.state::<PersonalConstitution>().available() {
        return Err("Retained constitution work requires remediation".into());
    }
    if !handle.state::<NativeBackend>().can_change_environment() {
        return Err(
            "Backend lifecycle is busy or uncertain; restart MAP before changing environments"
                .into(),
        );
    }
    let base = crate::config::environment::packaged_base().map_err(|e| e.to_string())?;
    match change {
        EnvironmentChange::Fresh => {
            crate::config::environment::selected_root(&base).map_err(|e| e.to_string())?;
        }
        EnvironmentChange::Saved(id) => {
            let path = crate::config::environment::environment_path(&base, id)
                .map_err(|e| e.to_string())?;
            if path
                == crate::config::environment::selected_root(&base).map_err(|e| e.to_string())?
            {
                return Err("This environment is already active".into());
            }
        }
    }
    if let Some(runtime) =
        handle.state::<crate::runtime::RuntimeState>().read().map_err(|e| e.to_string())?.as_ref()
    {
        runtime.session().ensure_environment_change_safe().map_err(|e| e.to_string())?;
    }
    let fenced = (|| -> anyhow::Result<()> {
        handle.state::<CoreSchemaBootstrapGate>().begin_environment_change()?;
        handle
            .state::<welcome::lifecycle::WelcomeLifecycle>()
            .invalidate()
            .map_err(anyhow::Error::msg)?;
        handle
            .state::<ApplicationSessionState>()
            .begin_environment_change(matches!(change, EnvironmentChange::Fresh))
            .map_err(anyhow::Error::msg)?;
        *handle
            .state::<crate::runtime::RuntimeState>()
            .write()
            .map_err(|e| anyhow::anyhow!(e.to_string()))? = None;
        *handle
            .state::<crate::runtime::RuntimeInitiatorState>()
            .write()
            .map_err(|e| anyhow::anyhow!(e.to_string()))? = None;
        crate::app_window::NativeWindowService::show(handle, crate::app_window::Surface::Welcome)
            .map_err(anyhow::Error::msg)?;
        Ok(())
    })();
    if let Err(error) = fenced {
        AppBuilder::record_failure(handle, &error);
        return Err(error.to_string());
    }
    Ok(())
}

pub(crate) fn change(handle: AppHandle, change: EnvironmentChange) -> EnvironmentChangeFuture {
    Box::pin(async move {
        let result = std::panic::AssertUnwindSafe(async {
            let base = crate::config::environment::packaged_base()?;
            handle.state::<NativeBackend>().stop_and_select(&base, &change).await?;
            *handle
                .state::<crate::config::environment::EnvironmentMismatch>()
                .0
                .write()
                .map_err(|e| anyhow::anyhow!(e.to_string()))? = None;
            AppBuilder::initialize(&handle).await
        })
        .catch_unwind()
        .await
        .unwrap_or_else(|_| {
            Err(anyhow::anyhow!("Backend transition was interrupted; existing state is fenced"))
        });
        if let Err(error) = result {
            AppBuilder::record_failure(&handle, &error);
            return Err(error.to_string());
        }
        Ok(())
    })
}
