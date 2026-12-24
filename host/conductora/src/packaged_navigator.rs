//! Packaged local Navigator window and admission over the existing application runtime.
use crate::setup::application_launcher::{
    prepare_application_launch, ApplicationSessionPhase, ApplicationSessionState,
};
use map_commands_runtime::{
    application_launch::LaunchRequirement,
    personal_constitution::{PersonalConstitution, SovereigntyObservation},
};
use tauri::{Manager, Webview};
#[cfg(test)]
use tauri::{WebviewBuilder, WebviewUrl};
use welcome::lifecycle::WelcomeLifecycle;

const WINDOW: &str = "navigator";
pub use welcome::transition::NavigatorLaunchLock;

pub(crate) fn approved_page(label: &str, url: &tauri::Url) -> bool {
    label == WINDOW
        && url.scheme() == "tauri"
        && url.host_str() == Some("localhost")
        // Tauri omits index.html and leaves the custom-scheme origin path empty.
        && matches!(url.path(), "" | "/" | "/index.html" | "/load-holons")
        && url.query().is_none()
        && url.fragment().is_none()
}

/// Package identity plus a backend-established local acquired-space session.
/// This engineering profile does not claim production principal/delegation assurance.
pub(crate) fn admit_operational_window(window: &Webview) -> Result<(), String> {
    if crate::env::development_enabled() {
        return Ok(());
    }
    if !cfg!(all(feature = "local-constitution", debug_assertions))
        || window.window().label() != welcome::commands::NATIVE_WINDOW_LABEL
        || !approved_page(window.label(), &window.url().map_err(|e| e.to_string())?)
    {
        return Err("Operational request did not originate from packaged Navigator".into());
    }
    let snapshot = window.app_handle().state::<ApplicationSessionState>().snapshot()?;
    if snapshot.phase != ApplicationSessionPhase::Ready
        || snapshot.active_agent.is_none()
        || snapshot.active_holon_space.is_none()
    {
        return Err("No acquired local Navigator session is admitted".into());
    }
    Ok(())
}

/// Native handoff only: no caller-supplied Agent/Space IDs, provisioning or constitution.
#[tauri::command]
pub async fn open_space_navigator(window: Webview) -> Result<(), String> {
    welcome::commands::admit(&window)?;
    if !cfg!(all(feature = "local-constitution", debug_assertions)) {
        return Err("Packaged Navigator is not enabled in this build".into());
    }
    let handle = window.app_handle();
    let launch = handle.state::<NavigatorLaunchLock>();
    let _guard = launch.try_acquire()?;
    if !handle.state::<PersonalConstitution>().available() {
        return Err("Constitution work is pending; retain it for remediation".into());
    }
    let observation = handle.state::<WelcomeLifecycle>().observation()?;
    if !matches!(observation, Some(Ok(target)) if target.sovereignty == SovereigntyObservation::AssociationPresent)
    {
        return Err("A saved sovereign association is required before opening Navigator".into());
    }
    let runtime = handle
        .state::<crate::runtime::RuntimeState>()
        .read()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or("MAP runtime is unavailable")?;
    prepare_application_launch(
        &runtime,
        &handle.state::<ApplicationSessionState>(),
        LaunchRequirement::AcquiredSpace,
    )
    .await
    .map_err(|e| e.to_string())?;
    enter_navigator(&window).map_err(|e| e.to_string())
}

/// Replace only the page surface. The native shell is the window-capture target
/// and keeps its OS identity, geometry, monitor and fullscreen state.
fn enter_navigator<R: tauri::Runtime>(welcome: &Webview<R>) -> tauri::Result<()> {
    if welcome.window().label() != welcome::commands::NATIVE_WINDOW_LABEL {
        return Err(tauri::Error::WindowNotFound);
    }
    crate::app_window::NativeWindowService::show(
        welcome.app_handle(),
        crate::app_window::Surface::Navigator,
    )
    .map_err(|error| tauri::Error::Anyhow(anyhow::anyhow!(error)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handoff_keeps_one_native_shell_and_replaces_only_the_webview() {
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let shell = tauri::window::WindowBuilder::new(&app, welcome::commands::NATIVE_WINDOW_LABEL)
            .inner_size(1060.0, 820.0)
            .build()
            .unwrap();
        let welcome = shell
            .add_child(
                WebviewBuilder::new("welcome", WebviewUrl::App("welcome.html".into())),
                tauri::LogicalPosition::new(0.0, 0.0),
                tauri::LogicalSize::new(1060.0, 820.0),
            )
            .unwrap();
        enter_navigator(&welcome).unwrap();
        assert_eq!(app.windows().len(), 1);
        assert_eq!(app.webviews().len(), 1);
        assert!(app.get_webview("welcome").is_none());
        let navigator = app.get_webview(WINDOW).unwrap();
        assert_eq!(navigator.window().label(), shell.label());
        assert!(app.get_window(shell.label()).is_some());
        // No packaged child inherits the broad development main-window capability.
        let development: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/main.json")).unwrap();
        assert_eq!(development["windows"], serde_json::json!(["main"]));
        assert_ne!(shell.label(), "main");
        for (capability, label) in [
            (include_str!("../capabilities/welcome.json"), "welcome"),
            (include_str!("../capabilities/navigator.json"), WINDOW),
        ] {
            let capability: serde_json::Value = serde_json::from_str(capability).unwrap();
            assert_eq!(capability["webviews"], serde_json::json!([label]));
            assert!(capability.get("windows").is_none());
        }
    }

    #[test]
    fn failed_handoff_retains_welcome_when_navigator_belongs_to_another_shell() {
        let app = tauri::test::mock_builder()
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let shell = tauri::window::WindowBuilder::new(&app, welcome::commands::NATIVE_WINDOW_LABEL)
            .build()
            .unwrap();
        let welcome = shell
            .add_child(
                WebviewBuilder::new("welcome", WebviewUrl::App("welcome.html".into())),
                tauri::LogicalPosition::new(0.0, 0.0),
                tauri::LogicalSize::new(1060.0, 820.0),
            )
            .unwrap();
        let other = tauri::window::WindowBuilder::new(&app, "other").build().unwrap();
        other
            .add_child(
                WebviewBuilder::new(WINDOW, WebviewUrl::App("index.html".into())),
                tauri::LogicalPosition::new(0.0, 0.0),
                tauri::LogicalSize::new(1060.0, 820.0),
            )
            .unwrap();
        assert!(enter_navigator(&welcome).is_err());
        assert!(app.get_webview("welcome").is_some());
        assert!(app.get_window(shell.label()).is_some());
        assert_eq!(app.get_webview("welcome").unwrap().window().label(), shell.label());
    }

    #[test]
    fn navigator_permissions_exclude_constitution_and_conductor_access() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/navigator.json")).unwrap();
        assert_eq!(capability["webviews"], serde_json::json!(["navigator"]));
        let permissions = capability["permissions"].as_array().unwrap();
        assert!(permissions.iter().any(|p| p == "allow-dispatch-map-command"));
        assert!(!permissions
            .iter()
            .any(|p| p == "core:window:allow-set-position" || p == "core:window:allow-set-size"));
        assert!(!permissions.iter().any(|p| p == "allow-constitute-personal-space"
            || p == "allow-map-request"
            || p.as_str().is_some_and(|name| name.starts_with("holochain:"))));
    }

    #[test]
    fn only_packaged_navigator_pages_are_operational_origins() {
        assert!(
            approved_page(WINDOW, &"tauri://localhost".parse().unwrap()),
            "Tauri simplifies index.html to the bare app origin"
        );
        for url in
            ["tauri://localhost/", "tauri://localhost/index.html", "tauri://localhost/load-holons"]
        {
            assert!(approved_page(WINDOW, &url.parse().unwrap()));
            assert!(!approved_page("welcome", &url.parse().unwrap()));
        }
        for url in [
            "http://localhost/index.html",
            "https://localhost/index.html",
            "tauri://localhost/welcome.html",
            "tauri://localhost/?bootstrap=true",
            "tauri://elsewhere/index.html",
        ] {
            assert!(!approved_page(WINDOW, &url.parse().unwrap()));
        }
    }
}
