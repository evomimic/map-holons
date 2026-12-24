//use crate::config::app_config::APP_ID;
use async_trait::async_trait;
use tauri::{AppHandle, Theme, WebviewUrl, WebviewWindowBuilder};

/// Trait for provider-specific window setup
#[async_trait]
pub trait ProviderWindowSetup: Send + Sync {
    /// Create window with provider-specific integration
    async fn create_window(&self, handle: &AppHandle, app_id: &str) -> anyhow::Result<()>;
}

/// Default window setup (no provider integration)
pub struct DefaultWindowSetup;

#[async_trait]
impl ProviderWindowSetup for DefaultWindowSetup {
    async fn create_window(&self, handle: &AppHandle, app_id: &str) -> anyhow::Result<()> {
        tracing::debug!(
            "[WINDOW SETUP] Creating default window (no provider integration), appID: {}",
            app_id
        );

        let main_window =
            WebviewWindowBuilder::new(handle, "main", WebviewUrl::App("index.html".into()))
                .inner_size(1280.0, 1040.0)
                .min_inner_size(1100.0, 900.0)
                .visible(false)
                .theme(Some(Theme::Dark))
                .build()
                .map_err(|e| anyhow::anyhow!("Failed to create default window: {}", e))?;
        welcome::window_placement::show_fitted(
            &main_window.as_ref().window(),
            (1100.0, 900.0),
            None,
        )?;

        Ok(())
    }
}
