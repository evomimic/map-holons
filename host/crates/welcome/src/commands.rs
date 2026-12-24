//! Packaged Welcome admission and the bounded local constitution workflow.
use crate::{
    host::HostServices,
    lifecycle::{self, AdmissionBlocker, WelcomeLifecycle},
};
use map_commands_runtime::application_launch::ApplicationSessionPhase;
use map_commands_runtime::personal_constitution::{ConstitutionTarget, SovereigntyObservation};
use serde::Serialize;
use tauri::{AppHandle, Manager, State, Webview};

pub const NATIVE_WINDOW_LABEL: &str = "map-shell";
pub const WINDOW_LABEL: &str = "welcome";
pub const PAGE: &str = "welcome.html";

/// The supported packaged path cannot opt back into development privileges through environment.
pub fn validate_packaged_configuration() -> anyhow::Result<()> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        anyhow::bail!("Packaged Welcome currently supports macOS on Apple Silicon only");
    }
    anyhow::ensure!(
        !tauri::is_dev(),
        "Packaged Welcome requires the custom-protocol build feature"
    );
    if cfg!(feature = "local-constitution") {
        anyhow::ensure!(cfg!(debug_assertions), "Local constitution requires a debug build");
        anyhow::ensure!(
            !cfg!(feature = "protected-custody"),
            "Local constitution and signed custody profiles must not be combined"
        );
    }
    for name in ["MAP_START_MODE", "STORAGE_CONFIG_PATH", "MAP_APPLICATION_EXPERIENCE"] {
        if std::env::var_os(name).is_some() {
            anyhow::bail!(
                "{name} is a development override and is not supported by packaged Welcome"
            );
        }
    }
    Ok(())
}

/// Packaged page identity; ingress also binds its containing native shell.
pub fn approved_page(label: &str, url: &tauri::Url) -> bool {
    label == WINDOW_LABEL
        && url.scheme() == "tauri"
        && url.host_str() == Some("localhost")
        && url.path() == "/welcome.html"
        && url.query().is_none()
        && url.fragment().is_none()
}

pub fn admit(window: &Webview) -> Result<(), String> {
    let url = window.url().map_err(|e| e.to_string())?;
    if (cfg!(debug_assertions) && tauri::is_dev())
        || window.window().label() != NATIVE_WINDOW_LABEL
        || !approved_page(window.label(), &url)
    {
        return Err("Request did not originate from packaged Welcome".into());
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WelcomePhase {
    Initializing,
    Provisioning,
    CheckingSpace,
    FoundationPresent,
    AssociationPresent,
    Blocked,
}

/// Safe presentation projection. No target IDs, credentials or execution permit cross IPC.
#[derive(Debug, Serialize)]
pub struct WelcomeStatus {
    pub phase: WelcomePhase,
    pub stage: ApplicationSessionPhase,
    pub preparing_new_space: bool,
    pub navigator_available: bool,
    pub message: &'static str,
    pub blockers: Vec<AdmissionBlocker>,
    pub incompatibility: Option<String>,
    pub failure: Option<String>,
    pub new_environment_available: bool,
    pub environment_management_available: bool,
    pub environment_change_available: bool,
}

fn status_for(
    phase: ApplicationSessionPhase,
    observation: Option<Result<ConstitutionTarget, ()>>,
) -> WelcomeStatus {
    let stage = phase;
    let (phase, message, blockers) = if phase == ApplicationSessionPhase::Failed {
        (WelcomePhase::Blocked,
         "MAP could not finish opening this installation. Personal setup is unavailable; existing state has been retained.",
         vec![AdmissionBlocker::LifecycleEvidenceUnavailable])
    } else {
        match observation {
            Some(Ok(target)) => {
                let blockers = lifecycle::blockers(&target);
                match target.sovereignty {
                    SovereigntyObservation::NoAssociationObserved => (WelcomePhase::FoundationPresent,
                        "Your space and its foundation are present. Personal space setup is not enabled yet; acquisition eligibility and security protections still require verification.", blockers),
                    SovereigntyObservation::AssociationPresent => (WelcomePhase::AssociationPresent,
                        "A sovereign association is recorded for this space. MAP will not repeat constitution. Authorized reopening is not available in this build.", blockers),
                    SovereigntyObservation::Ambiguous => (WelcomePhase::Blocked,
                        "MAP could not resolve this space's sovereign association. Constitution and reopening are unavailable; existing state has been retained.", blockers),
                }
            }
            Some(Err(())) => (WelcomePhase::Blocked,
                "MAP could not verify this space and its required foundation. Personal setup is unavailable; existing state has been retained.",
                vec![AdmissionBlocker::LifecycleEvidenceUnavailable]),
            None => match phase {
                ApplicationSessionPhase::PreparingCoreSchema | ApplicationSessionPhase::LoadingCoreSchema | ApplicationSessionPhase::LoadingSpaceDefinitions =>
                    (WelcomePhase::Provisioning, "MAP is preparing your space and its foundation.", vec![AdmissionBlocker::StartupIncomplete]),
                ApplicationSessionPhase::OpeningSpace | ApplicationSessionPhase::VerifyingCoreSchema | ApplicationSessionPhase::ActivatingBasePackages | ApplicationSessionPhase::VerifyingSpaceDefinitions =>
                    (WelcomePhase::CheckingSpace, "MAP is checking your existing space and its foundation.", vec![AdmissionBlocker::StartupIncomplete]),
                _ => (WelcomePhase::Initializing, "MAP is starting its trusted local runtime.", vec![AdmissionBlocker::StartupIncomplete]),
            },
        }
    };
    WelcomeStatus {
        phase,
        stage,
        preparing_new_space: stage == ApplicationSessionPhase::LoadingCoreSchema,
        navigator_available: false,
        message,
        blockers,
        incompatibility: None,
        failure: None,
        new_environment_available: false,
        environment_management_available: false,
        environment_change_available: false,
    }
}

/// Local engineering admission is a compiled profile, never a frontend flag.
fn apply_local_workflow(status: &mut WelcomeStatus, available: bool) {
    status.navigator_available = false;
    if !cfg!(all(feature = "local-constitution", debug_assertions)) || tauri::is_dev() {
        return;
    }
    if !available
        && matches!(
            status.phase,
            WelcomePhase::FoundationPresent | WelcomePhase::AssociationPresent
        )
    {
        status.phase = WelcomePhase::Blocked;
        status.message = "A constitution transaction is in progress or retained for remediation. MAP will not create another Agent.";
        status.blockers = vec![AdmissionBlocker::ConstitutionTransactionPending];
    } else if status.phase == WelcomePhase::FoundationPresent {
        status.phase = WelcomePhase::Blocked;
        status.message = "Native setup has not completed a saved sovereign association. Existing state has been retained.";
    } else if status.phase == WelcomePhase::AssociationPresent {
        status.navigator_available = true;
        status.message =
            "Your Space is ready. Launch Space Navigator, or reset and restart with a fresh Space.";
    }
}

/// A fresh environment is an explicit Welcome choice; retained data is never replaced.
fn apply_environment_options(status: &mut WelcomeStatus, incompatibility: Option<String>) {
    status.environment_management_available =
        cfg!(all(feature = "local-constitution", debug_assertions)) && !tauri::is_dev();
    if status.stage == ApplicationSessionPhase::Failed {
        status.incompatibility = incompatibility;
    }
    status.new_environment_available = cfg!(all(feature = "local-constitution", debug_assertions))
        && !tauri::is_dev()
        && (status.navigator_available || status.incompatibility.is_some());
}

#[tauri::command]
pub async fn welcome_status(
    window: Webview,
    lifecycle: State<'_, WelcomeLifecycle>,
    constitution: State<'_, map_commands_runtime::personal_constitution::PersonalConstitution>,
) -> Result<WelcomeStatus, String> {
    admit(&window)?;
    let (phase, _) = (window.app_handle().state::<HostServices>().startup)(window.app_handle())?;
    // Once startup has established the runtime, each status request refreshes
    // saved evidence. Polling must not replay a pre-Commit observation forever.
    if phase != ApplicationSessionPhase::Failed
        && lifecycle.observation()?.is_some()
        && constitution.available()
    {
        refresh_lifecycle(window.app_handle()).await.map_err(|e| e.to_string())?;
    }
    let (phase, preparing_new_space) =
        (window.app_handle().state::<HostServices>().startup)(window.app_handle())?;
    let mut status = status_for(phase, lifecycle.observation()?);
    status.preparing_new_space = preparing_new_space;
    if phase == ApplicationSessionPhase::Failed {
        status.failure =
            (window.app_handle().state::<HostServices>().startup_failure)(window.app_handle())?;
    }
    apply_local_workflow(&mut status, constitution.available());
    let incompatibility = window
        .app_handle()
        .state::<crate::environment::EnvironmentMismatch>()
        .0
        .read()
        .map_err(|e| e.to_string())?
        .clone();
    apply_environment_options(&mut status, incompatibility);
    status.environment_change_available = status.environment_management_available
        && (window.app_handle().state::<HostServices>().environment_change_available)(
            window.app_handle(),
        );
    if !status.environment_change_available {
        status.new_environment_available = false;
    }
    Ok(status)
}

/// Refresh saved display evidence through the configured native runtime. Startup
/// and read-only status polls share this observer; it never initiates constitution.
pub async fn refresh_lifecycle(handle: &AppHandle) -> anyhow::Result<()> {
    let lifecycle = handle.state::<WelcomeLifecycle>();
    let generation = lifecycle.generation().map_err(anyhow::Error::msg)?;
    let runtime = (handle.state::<HostServices>().runtime)(handle).map_err(anyhow::Error::msg)?;
    let observation = map_commands_runtime::personal_constitution::inspect_target(&runtime).await;
    if let Err(error) = &observation {
        tracing::warn!("Welcome lifecycle evidence unavailable: {error}");
    }
    handle
        .state::<WelcomeLifecycle>()
        .record_for_generation(generation, observation.map_err(|_| ()))
        .map_err(anyhow::Error::msg)
}

/// No conductor credentials or runtime references are exposed by this boundary.
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn welcome_page_restricts_content_sources() {
        let page = include_str!("../public/welcome.html");
        assert!(page.contains("script-src 'self';"));
        assert!(page.contains("frame-src 'none';"));
        assert!(!page.contains("blob:"));
    }

    #[test]
    fn welcome_distinguishes_startup_evidence_and_authorization() {
        use core_types::{HolonId, LocalId};
        let target = |sovereignty| ConstitutionTarget {
            space: HolonId::Local(LocalId(vec![9; 39])),
            sovereignty,
        };
        let startup = status_for(ApplicationSessionPhase::LoadingCoreSchema, None);
        assert_eq!(startup.phase, WelcomePhase::Provisioning);
        assert_eq!(startup.stage, ApplicationSessionPhase::LoadingCoreSchema);
        let provisioned = status_for(
            ApplicationSessionPhase::ActivatingBasePackages,
            Some(Ok(target(SovereigntyObservation::NoAssociationObserved))),
        );
        assert_eq!(provisioned.phase, WelcomePhase::FoundationPresent);
        assert!(provisioned.blockers.contains(&AdmissionBlocker::CredentialCustodyUnverified));
        let acquired = status_for(
            ApplicationSessionPhase::ActivatingBasePackages,
            Some(Ok(target(SovereigntyObservation::AssociationPresent))),
        );
        assert_eq!(acquired.phase, WelcomePhase::AssociationPresent);
        assert!(acquired.blockers.contains(&AdmissionBlocker::AssociationAlreadyEstablished));
        let ambiguous = status_for(
            ApplicationSessionPhase::ActivatingBasePackages,
            Some(Ok(target(SovereigntyObservation::Ambiguous))),
        );
        assert_eq!(ambiguous.phase, WelcomePhase::Blocked);
        let failed = status_for(
            ApplicationSessionPhase::Failed,
            Some(Ok(target(SovereigntyObservation::NoAssociationObserved))),
        );
        assert_eq!(failed.phase, WelcomePhase::Blocked);
        let unavailable =
            status_for(ApplicationSessionPhase::ActivatingBasePackages, Some(Err(())));
        assert_eq!(unavailable.phase, WelcomePhase::Blocked);
        for status in [startup, provisioned, acquired, ambiguous, failed, unavailable] {
            assert!(!status.blockers.is_empty());
            let wire = serde_json::to_value(status).unwrap();
            assert!(wire.get("space").is_none());
            assert!(wire.get("credential").is_none());
        }
    }

    #[test]
    fn local_workflow_requires_the_compiled_profile_and_an_available_attempt() {
        use core_types::{HolonId, LocalId};
        let mut status = status_for(
            ApplicationSessionPhase::ActivatingBasePackages,
            Some(Ok(ConstitutionTarget {
                space: HolonId::Local(LocalId(vec![9; 39])),
                sovereignty: SovereigntyObservation::NoAssociationObserved,
            })),
        );
        apply_local_workflow(&mut status, true);
        if cfg!(all(feature = "local-constitution", debug_assertions)) && !tauri::is_dev() {
            assert_eq!(status.phase, WelcomePhase::Blocked);
            assert!(!status.navigator_available);
            status.phase = WelcomePhase::FoundationPresent;
            apply_local_workflow(&mut status, false);
            assert_eq!(status.blockers, vec![AdmissionBlocker::ConstitutionTransactionPending]);
            status.phase = WelcomePhase::AssociationPresent;
            apply_local_workflow(&mut status, false);
            assert_eq!(
                status.phase,
                WelcomePhase::Blocked,
                "retained work is not a completed Open"
            );
        }
    }

    #[test]
    fn environment_restart_requires_ready_association_or_recorded_incompatibility() {
        use core_types::{HolonId, LocalId};
        let enabled =
            cfg!(all(feature = "local-constitution", debug_assertions)) && !tauri::is_dev();
        for (sovereignty, available, expected) in [
            (SovereigntyObservation::AssociationPresent, true, enabled),
            (SovereigntyObservation::AssociationPresent, false, false),
            (SovereigntyObservation::NoAssociationObserved, true, false),
            (SovereigntyObservation::Ambiguous, true, false),
        ] {
            let mut status = status_for(
                ApplicationSessionPhase::ActivatingBasePackages,
                Some(Ok(ConstitutionTarget {
                    space: HolonId::Local(LocalId(vec![9; 39])),
                    sovereignty,
                })),
            );
            apply_local_workflow(&mut status, available);
            apply_environment_options(&mut status, None);
            assert_eq!(status.new_environment_available, expected);
        }
        for incompatibility in [None, Some("Packaged DNA changed".into())] {
            let expected = enabled && incompatibility.is_some();
            let mut status = status_for(ApplicationSessionPhase::Failed, None);
            apply_local_workflow(&mut status, true);
            apply_environment_options(&mut status, incompatibility);
            assert_eq!(status.new_environment_available, expected);
        }
        let mut starting = status_for(ApplicationSessionPhase::InitializingHost, None);
        apply_local_workflow(&mut starting, true);
        apply_environment_options(&mut starting, Some("stale incompatibility".into()));
        assert!(!starting.new_environment_available);
    }

    #[test]
    fn only_exact_packaged_welcome_page_is_admitted() {
        let trusted = tauri::Url::parse("tauri://localhost/welcome.html").unwrap();
        assert!(approved_page("welcome", &trusted));
        assert!(!approved_page("main", &trusted));
        assert!(!approved_page("welcome-untrusted-content", &trusted));
        for url in [
            "http://localhost:4200/welcome.html",
            "https://example.org/welcome.html",
            "tauri://localhost/index.html",
            "tauri://localhost/welcome.html?bootstrap=true",
            "blob:tauri://localhost/code",
        ] {
            assert!(!approved_page("welcome", &tauri::Url::parse(url).unwrap()), "{url}");
        }
    }
}

/// Only an explicitly initiated packaged Welcome request may select a fresh environment.
#[tauri::command]
pub fn create_new_environment(window: Webview) -> Result<(), String> {
    admit(&window)?;
    if !cfg!(all(feature = "local-constitution", debug_assertions)) {
        return Err("New local environments are unavailable in this build".into());
    }
    let handle = window.app_handle();
    let launch = handle.state::<crate::transition::NavigatorLaunchLock>();
    let guard = launch.try_acquire_owned()?;
    if handle.get_webview("navigator").is_some() {
        return Err("Return to Welcome before resetting your Space".into());
    }
    let phase = (handle.state::<HostServices>().startup)(handle)?.0;
    let observation = handle.state::<WelcomeLifecycle>().observation()?;
    let mut status = status_for(phase, observation);
    apply_local_workflow(
        &mut status,
        handle
            .state::<map_commands_runtime::personal_constitution::PersonalConstitution>()
            .available(),
    );
    let state = handle.state::<crate::environment::EnvironmentMismatch>();
    let mismatch = state.0.read().map_err(|e| e.to_string())?.clone();
    apply_environment_options(&mut status, mismatch);
    if !status.new_environment_available {
        return Err(
            "Restart requires a ready personal Space or a recorded environment incompatibility"
                .into(),
        );
    }
    begin_environment_change(handle, crate::host::EnvironmentChange::Fresh, guard)?;
    Ok(())
}

fn admit_environment_management(window: &Webview) -> Result<(), String> {
    admit(window)?;
    if !cfg!(all(feature = "local-constitution", debug_assertions)) || tauri::is_dev() {
        return Err("Saved environments are unavailable in this build".into());
    }
    if window.app_handle().get_webview("navigator").is_some() {
        return Err("Return to Welcome before managing environments".into());
    }
    Ok(())
}

fn require_environment_change_ready(handle: &AppHandle) -> Result<(), String> {
    let constitution =
        handle.state::<map_commands_runtime::personal_constitution::PersonalConstitution>();
    if !constitution.available() {
        return Err("Personal setup work must finish before changing environments".into());
    }
    let phase = (handle.state::<HostServices>().startup)(handle)?.0;
    let mut status = status_for(phase, handle.state::<WelcomeLifecycle>().observation()?);
    apply_local_workflow(&mut status, true);
    if !status.navigator_available && phase != ApplicationSessionPhase::Failed {
        return Err("Wait for MAP to finish opening before changing environments".into());
    }
    Ok(())
}

/// Inventory is presentation-only; an inactive store is never opened to inspect its data.
#[tauri::command]
pub async fn saved_environments(
    window: Webview,
) -> Result<Vec<crate::environment::SavedEnvironment>, String> {
    admit_environment_management(&window)?;
    let handle = window.app_handle();
    let base = (handle.state::<HostServices>().environment_base)().map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || crate::environment::list_environments(&base))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// User-selected reactivation always restarts through the ordinary compatibility checks.
#[tauri::command]
pub fn activate_saved_environment(window: Webview, id: String) -> Result<(), String> {
    admit_environment_management(&window)?;
    let handle = window.app_handle();
    let transition = handle.state::<crate::transition::NavigatorLaunchLock>();
    let guard = transition.try_acquire_owned()?;
    require_environment_change_ready(handle)?;
    begin_environment_change(handle, crate::host::EnvironmentChange::Saved(id), guard)?;
    Ok(())
}

/// Prepare synchronously before acknowledging the renderer, then retain the
/// transition lock until native startup finishes, including failure handling.
fn begin_environment_change(
    handle: &AppHandle,
    change: crate::host::EnvironmentChange,
    guard: tokio::sync::OwnedMutexGuard<()>,
) -> Result<(), String> {
    let services = handle.state::<HostServices>();
    (services.prepare_environment_change)(handle, &change)?;
    let run = services.change_environment;
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        let _guard = guard;
        if let Err(error) = run(handle, change).await {
            tracing::error!("Backend environment transition failed: {error}");
        }
    });
    Ok(())
}

/// Cleanup is limited to an inactive, native-resolved environment and uses system Trash.
#[tauri::command]
pub async fn trash_saved_environment(window: Webview, id: String) -> Result<(), String> {
    admit_environment_management(&window)?;
    let handle = window.app_handle();
    let transition = handle.state::<crate::transition::NavigatorLaunchLock>();
    let _guard = transition.try_acquire()?;
    require_environment_change_ready(handle)?;
    let base = (handle.state::<HostServices>().environment_base)().map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || crate::environment::trash_environment(&base, &id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}
