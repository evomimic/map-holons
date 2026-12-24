//! Rust-owned application-startup session state.
//!
//! This module deliberately contains no Canvas, Visualizer, or Dancer policy.
//! It records the MAP-bound application context established by Conductora so a
//! frontend can observe readiness without using the retired loader ingress.

use std::sync::RwLock;

use holons_boundary::HolonReferenceWire;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CanvasLaunchSelection {
    pub theme_key: String,
    pub canvas_key: String,
    pub canvas_visualizer_key: String,
}

/// Rust-selected Dancer realization to be materialized by the thin UI client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HomeDancerLaunchSelection {
    pub dancer: HolonReferenceWire,
    pub rooted_navigation_visualizer: HolonReferenceWire,
    pub root_node_visualizer: HolonReferenceWire,
}

/// The frontend experience selected by the MAP Application Launcher.
///
/// This is deliberately application configuration rather than a visualizer
/// selection fallback. Each experience is responsible for realizing the
/// session that Conductora has already established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApplicationExperience {
    Canvas,
    HolonsLoader,
}

impl ApplicationExperience {
    /// Resolves the explicitly configured experience, defaulting to Canvas.
    pub fn from_environment() -> Result<Self, String> {
        match std::env::var("MAP_APPLICATION_EXPERIENCE") {
            Ok(value) => Self::parse(&value),
            Err(std::env::VarError::NotPresent) => Ok(Self::Canvas),
            Err(error) => Err(format!("Could not read MAP_APPLICATION_EXPERIENCE: {error}")),
        }
    }

    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "canvas" => Ok(Self::Canvas),
            "holons-loader" => Ok(Self::HolonsLoader),
            _ => Err(format!(
                "Unsupported MAP_APPLICATION_EXPERIENCE '{value}'. Expected 'canvas' or 'holons-loader'."
            )),
        }
    }
}

pub use map_commands_runtime::application_launch::ApplicationSessionPhase;

/// Runtime-only application context. It is never persisted as a holon and
/// never retains a transaction.
#[derive(Debug, Clone)]
struct ApplicationSession {
    experience: ApplicationExperience,
    dev_mode: bool,
    phase: ApplicationSessionPhase,
    preparing_new_space: bool,
    active_holon_space: Option<HolonReferenceWire>,
    active_agent: Option<HolonReferenceWire>,
    canvas_selection: Option<CanvasLaunchSelection>,
    home_dancer_selection: Option<HomeDancerLaunchSelection>,
    failure: Option<String>,
}

/// Serializable projection exposed to the thin TypeScript readiness client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApplicationSessionSnapshot {
    pub experience: ApplicationExperience,
    pub dev_mode: bool,
    pub phase: ApplicationSessionPhase,
    pub active_holon_space: Option<HolonReferenceWire>,
    pub active_agent: Option<HolonReferenceWire>,
    pub canvas_selection: Option<CanvasLaunchSelection>,
    pub home_dancer_selection: Option<HomeDancerLaunchSelection>,
    pub failure: Option<String>,
}

/// Tauri-managed state for the current application window.
#[derive(Debug)]
pub struct ApplicationSessionState {
    session: RwLock<ApplicationSession>,
}

impl Default for ApplicationSessionState {
    fn default() -> Self {
        Self::new(ApplicationExperience::Canvas)
    }
}

impl ApplicationSessionState {
    pub fn new(experience: ApplicationExperience) -> Self {
        Self::with_dev_mode(experience, crate::env::dev_mode_enabled())
    }

    /// Captures the startup mode once so the UI can report the mode actually
    /// selected for this application session.
    pub fn with_dev_mode(experience: ApplicationExperience, dev_mode: bool) -> Self {
        Self {
            session: RwLock::new(ApplicationSession {
                experience,
                dev_mode,
                phase: ApplicationSessionPhase::InitializingHost,
                preparing_new_space: false,
                active_holon_space: None,
                active_agent: None,
                canvas_selection: None,
                home_dancer_selection: None,
                failure: None,
            }),
        }
    }

    /// Environment replacement starts with no authority/selection from its predecessor.
    pub(crate) fn begin_environment_change(&self, fresh: bool) -> Result<(), String> {
        let mut session = self.write()?;
        session.phase = ApplicationSessionPhase::InitializingHost;
        session.preparing_new_space = fresh;
        session.active_agent = None;
        session.active_holon_space = None;
        session.canvas_selection = None;
        session.home_dancer_selection = None;
        session.failure = None;
        Ok(())
    }

    pub fn mark_opening_space(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::OpeningSpace)
    }

    pub fn mark_activating_holochain_app(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::ActivatingHolochainApp)
    }

    pub fn mark_preparing_core_schema(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::PreparingCoreSchema)
    }

    pub fn mark_loading_core_schema(&self) -> Result<(), String> {
        let mut session = self.write()?;
        session.preparing_new_space = true;
        session.phase = ApplicationSessionPhase::LoadingCoreSchema;
        Ok(())
    }

    /// An interrupted foundation-only setup is also a first personal welcome
    /// once native setup establishes its saved sovereign association.
    pub(crate) fn mark_personal_space_created(&self) -> Result<(), String> {
        self.write()?.preparing_new_space = true;
        Ok(())
    }

    /// Presentation evidence retained after fresh provisioning advances to later stages.
    pub(crate) fn preparing_new_space(&self) -> Result<bool, String> {
        self.session
            .read()
            .map(|session| session.preparing_new_space)
            .map_err(|error| format!("ApplicationSession lock poisoned: {error}"))
    }

    pub fn mark_verifying_core_schema(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::VerifyingCoreSchema)
    }

    pub fn mark_realizing_canvas(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::RealizingCanvas)
    }

    pub fn mark_activating_base_packages(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::ActivatingBasePackages)
    }

    pub fn mark_loading_space_definitions(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::LoadingSpaceDefinitions)
    }

    pub fn mark_verifying_space_definitions(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::VerifyingSpaceDefinitions)
    }

    pub fn mark_selecting_home_dancer(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::SelectingHomeDancer)
    }

    pub fn mark_realizing_home_dancer(&self) -> Result<(), String> {
        self.set_phase(ApplicationSessionPhase::RealizingHomeDancer)
    }

    pub fn mark_ready(
        &self,
        active_holon_space: HolonReferenceWire,
        canvas_selection: CanvasLaunchSelection,
        home_dancer_selection: Option<HomeDancerLaunchSelection>,
    ) -> Result<(), String> {
        let mut session = self.write()?;
        session.phase = ApplicationSessionPhase::Ready;
        session.active_holon_space = Some(active_holon_space);
        session.canvas_selection = Some(canvas_selection);
        session.home_dancer_selection = home_dancer_selection;
        session.failure = None;
        Ok(())
    }

    pub fn mark_launch_ready(
        &self,
        selected: map_commands_runtime::application_launch::ApplicationLaunch,
    ) -> Result<(), String> {
        fn wire(id: core_types::HolonId) -> HolonReferenceWire {
            HolonReferenceWire::Smart(holons_boundary::SmartReferenceWire::new(id, None))
        }
        let mut session = self.write()?;
        session.active_agent = selected.agent.map(wire);
        session.active_holon_space = Some(wire(selected.space));
        session.canvas_selection = Some(CanvasLaunchSelection {
            theme_key: selected.theme_key,
            canvas_key: selected.canvas_key,
            canvas_visualizer_key: selected.canvas_visualizer_key,
        });
        session.home_dancer_selection = selected.home.map(|home| HomeDancerLaunchSelection {
            dancer: wire(home.dancer),
            rooted_navigation_visualizer: wire(home.rooted_navigation_visualizer),
            root_node_visualizer: wire(home.root_node_visualizer),
        });
        session.phase = ApplicationSessionPhase::Ready;
        session.failure = None;
        Ok(())
    }

    pub fn mark_failed(&self, failure: impl Into<String>) -> Result<(), String> {
        let mut session = self.write()?;
        session.phase = ApplicationSessionPhase::Failed;
        session.failure = Some(failure.into());
        Ok(())
    }

    pub fn snapshot(&self) -> Result<ApplicationSessionSnapshot, String> {
        let session = self
            .session
            .read()
            .map_err(|error| format!("ApplicationSession lock poisoned: {error}"))?;
        Ok(ApplicationSessionSnapshot {
            experience: session.experience,
            dev_mode: session.dev_mode,
            phase: session.phase,
            active_holon_space: session.active_holon_space.clone(),
            active_agent: session.active_agent.clone(),
            canvas_selection: session.canvas_selection.clone(),
            home_dancer_selection: session.home_dancer_selection.clone(),
            failure: session.failure.clone(),
        })
    }

    fn set_phase(&self, phase: ApplicationSessionPhase) -> Result<(), String> {
        let mut session = self.write()?;
        session.phase = phase;
        session.failure = None;
        Ok(())
    }

    fn write(&self) -> Result<std::sync::RwLockWriteGuard<'_, ApplicationSession>, String> {
        self.session.write().map_err(|error| format!("ApplicationSession lock poisoned: {error}"))
    }
}

/// Select with the existing runtime, then project the result for the UI.
pub async fn prepare_application_launch(
    runtime: &map_commands_runtime::Runtime,
    application: &ApplicationSessionState,
    requirement: map_commands_runtime::application_launch::LaunchRequirement,
) -> Result<(), core_types::HolonError> {
    use map_commands_runtime::application_launch::{select_application_launch, LaunchStage};
    let selected = select_application_launch(runtime, requirement, |stage| {
        match stage {
            LaunchStage::Canvas => application.mark_realizing_canvas(),
            LaunchStage::HomeDancer => application.mark_selecting_home_dancer(),
            LaunchStage::DancerRealization => application.mark_realizing_home_dancer(),
        }
        .map_err(core_types::HolonError::InvalidState)
    })
    .await?;
    application.mark_launch_ready(selected).map_err(core_types::HolonError::InvalidState)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{HolonId, LocalId};
    use holons_boundary::SmartReferenceWire;

    fn space_reference() -> HolonReferenceWire {
        HolonReferenceWire::Smart(SmartReferenceWire::new(HolonId::Local(LocalId(vec![7])), None))
    }

    #[test]
    fn session_is_ready_only_after_a_local_space_is_available() {
        let state = ApplicationSessionState::with_dev_mode(ApplicationExperience::Canvas, true);
        assert_eq!(state.snapshot().unwrap().phase, ApplicationSessionPhase::InitializingHost);

        state.mark_opening_space().unwrap();
        state.mark_activating_holochain_app().unwrap();
        state.mark_preparing_core_schema().unwrap();
        state.mark_loading_core_schema().unwrap();
        state.mark_verifying_core_schema().unwrap();
        state
            .mark_ready(
                space_reference(),
                CanvasLaunchSelection {
                    theme_key: "Demo1.DeepOceanTheme".into(),
                    canvas_key: "MAP.BootstrapCanvas".into(),
                    canvas_visualizer_key: "MAP.BootstrapCanvasVisualizer".into(),
                },
                None,
            )
            .unwrap();

        let snapshot = state.snapshot().unwrap();
        assert_eq!(snapshot.phase, ApplicationSessionPhase::Ready);
        assert_eq!(snapshot.experience, ApplicationExperience::Canvas);
        assert!(snapshot.dev_mode);
        assert_eq!(snapshot.active_holon_space, Some(space_reference()));
        assert_eq!(snapshot.canvas_selection.unwrap().canvas_key, "MAP.BootstrapCanvas");
        assert_eq!(snapshot.home_dancer_selection, None);
        assert_eq!(snapshot.failure, None);
    }

    #[test]
    fn new_space_presentation_requires_provisioning_and_survives_later_stages() {
        let state = ApplicationSessionState::with_dev_mode(ApplicationExperience::Canvas, false);
        state.mark_opening_space().unwrap();
        state.mark_preparing_core_schema().unwrap();
        assert!(!state.preparing_new_space().unwrap());
        state.mark_loading_core_schema().unwrap();
        state.mark_loading_space_definitions().unwrap();
        assert!(state.preparing_new_space().unwrap());
    }

    #[test]
    fn session_projects_home_dancer_selection_after_its_observable_stages() {
        let state = ApplicationSessionState::with_dev_mode(ApplicationExperience::Canvas, false);
        state.mark_activating_base_packages().unwrap();
        assert_eq!(
            state.snapshot().unwrap().phase,
            ApplicationSessionPhase::ActivatingBasePackages
        );
        state.mark_selecting_home_dancer().unwrap();
        assert_eq!(state.snapshot().unwrap().phase, ApplicationSessionPhase::SelectingHomeDancer);
        state.mark_realizing_home_dancer().unwrap();

        let home_dancer_selection = HomeDancerLaunchSelection {
            dancer: space_reference(),
            rooted_navigation_visualizer: space_reference(),
            root_node_visualizer: space_reference(),
        };
        state
            .mark_ready(
                space_reference(),
                CanvasLaunchSelection {
                    theme_key: "Demo1.DeepOceanTheme".into(),
                    canvas_key: "MAP.BootstrapCanvas".into(),
                    canvas_visualizer_key: "MAP.BootstrapCanvasVisualizer".into(),
                },
                Some(home_dancer_selection.clone()),
            )
            .unwrap();

        assert_eq!(state.snapshot().unwrap().home_dancer_selection, Some(home_dancer_selection));
    }

    #[test]
    fn environment_change_clears_the_old_runtime_identity_and_failure() {
        let state = ApplicationSessionState::with_dev_mode(ApplicationExperience::Canvas, false);
        let id = |value| HolonId::Local(LocalId(vec![value; 39]));
        state
            .mark_launch_ready(map_commands_runtime::application_launch::ApplicationLaunch {
                space: id(1),
                agent: Some(id(2)),
                theme_key: "old theme".into(),
                canvas_key: "old canvas".into(),
                canvas_visualizer_key: "old visualizer".into(),
                home: Some(map_commands_runtime::application_launch::HomeDancerLaunch {
                    dancer: id(3),
                    rooted_navigation_visualizer: id(4),
                    root_node_visualizer: id(5),
                }),
            })
            .unwrap();
        assert!(state.snapshot().unwrap().active_agent.is_some());
        assert!(state.snapshot().unwrap().home_dancer_selection.is_some());
        state.mark_personal_space_created().unwrap();
        state.mark_failed("old failure").unwrap();
        state.begin_environment_change(true).unwrap();
        let reset = state.snapshot().unwrap();
        assert_eq!(reset.phase, ApplicationSessionPhase::InitializingHost);
        assert_eq!(reset.active_agent, None);
        assert_eq!(reset.active_holon_space, None);
        assert_eq!(reset.canvas_selection, None);
        assert_eq!(reset.home_dancer_selection, None);
        assert_eq!(reset.failure, None);
        assert!(state.preparing_new_space().unwrap());
        state.begin_environment_change(false).unwrap();
        assert!(!state.preparing_new_space().unwrap());
    }

    #[test]
    fn failure_retains_its_diagnostic_without_inventing_a_ready_space() {
        let state =
            ApplicationSessionState::with_dev_mode(ApplicationExperience::HolonsLoader, false);
        state.mark_failed("Core bootstrap failed").unwrap();

        let snapshot = state.snapshot().unwrap();
        assert_eq!(snapshot.phase, ApplicationSessionPhase::Failed);
        assert_eq!(snapshot.experience, ApplicationExperience::HolonsLoader);
        assert!(!snapshot.dev_mode);
        assert_eq!(snapshot.active_holon_space, None);
        assert_eq!(snapshot.failure.as_deref(), Some("Core bootstrap failed"));
    }

    #[test]
    fn only_supported_application_experiences_are_accepted() {
        assert_eq!(ApplicationExperience::parse("canvas").unwrap(), ApplicationExperience::Canvas);
        assert_eq!(
            ApplicationExperience::parse("holons-loader").unwrap(),
            ApplicationExperience::HolonsLoader
        );
        assert!(ApplicationExperience::parse("loader").is_err());
    }
}
