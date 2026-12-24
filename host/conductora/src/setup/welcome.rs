//! Connect Welcome to the runtime and startup state owned by the application shell.
use tauri::Manager;

pub fn host_services() -> welcome::host::HostServices {
    welcome::host::HostServices {
        startup: |handle| {
            let application =
                handle.state::<super::application_launcher::ApplicationSessionState>();
            Ok((application.snapshot()?.phase, application.preparing_new_space()?))
        },
        runtime: |handle| {
            handle
                .state::<crate::runtime::RuntimeState>()
                .read()
                .map_err(|error| error.to_string())?
                .clone()
                .ok_or_else(|| "MAP runtime is unavailable".into())
        },
        startup_failure: |handle| {
            Ok(handle
                .state::<super::application_launcher::ApplicationSessionState>()
                .snapshot()?
                .failure)
        },
        environment_base: crate::config::environment::packaged_base,
        environment_change_available: |handle| {
            if !handle.state::<super::native_backend::NativeBackend>().can_change_environment()
                || !handle
                    .state::<map_commands_runtime::personal_constitution::PersonalConstitution>()
                    .available()
            {
                return false;
            }
            handle.state::<crate::runtime::RuntimeState>().read().is_ok_and(|runtime| {
                runtime.as_ref().is_none_or(|runtime| {
                    runtime.session().ensure_environment_change_safe().is_ok()
                })
            })
        },
        prepare_environment_change: super::backend_reset::prepare,
        change_environment: super::backend_reset::change,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn welcome_permissions_exclude_conductor_and_generic_map_commands() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../../capabilities/welcome.json")).unwrap();
        assert_eq!(capability["webviews"], serde_json::json!(["welcome"]));
        assert!(capability.get("windows").is_none());
        assert!(capability.get("remote").is_none());
        assert_eq!(
            capability["permissions"],
            serde_json::json!([
                "allow-welcome-status",
                "allow-create-new-environment",
                "allow-saved-environments",
                "allow-activate-saved-environment",
                "allow-trash-saved-environment",
                "allow-open-space-navigator"
            ])
        );
    }
}
