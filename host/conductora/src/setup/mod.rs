pub mod app_builder;
pub mod application_launcher;
pub mod common_setup;
pub mod core_schema_bootstrap;
pub mod plugin_manager;
pub mod provider_integration;
pub mod provider_registry;
pub mod providers;
pub mod receptor_config_registry;
pub mod setup_manager;
pub mod space_imports;
pub mod window_setup;

pub use app_builder::AppBuilder;

mod welcome;

pub(crate) mod backend_reset;
pub(crate) mod native_backend;
