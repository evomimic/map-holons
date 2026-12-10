pub(crate) mod available_relationships;
mod definition_identity;
pub(crate) mod definitional_equivalence;
pub mod holon_reference;
pub mod holon_service_api;
mod holon_staging_behavior;
mod lineage_identity;
mod lineage_reference;
pub use lineage_reference::{AdoptedEuConfiguration, EuAffiliation, LineageReference};
#[cfg(test)]
mod project_property_values_tests;
mod readable_holon;
pub(crate) mod readable_impl;
mod reference_compatibility;
pub mod smart_reference;
mod space_manager_behavior;
pub mod staged_reference;
pub mod transient_holon_behavior;
pub mod transient_reference;
#[cfg(test)]
mod undescribed_properties_tests;
pub mod writable_holon;
pub(crate) mod writable_impl;

pub use definition_identity::DefinitionIdentity;
pub use definitional_equivalence::{
    Divergence, EquivalenceOutcome, EquivalenceResolver, NoOpResolver, NodeResolution,
};
pub use holon_reference::HolonReference;
pub use holon_service_api::HolonServiceApi;
pub use holon_staging_behavior::HolonStagingBehavior;
pub use lineage_identity::LineageIdentity;
pub use readable_holon::ReadableHolon;
pub use reference_compatibility::assert_reference_transaction_compatible;
pub use smart_reference::SmartReference;
pub use space_manager_behavior::HolonSpaceBehavior;
pub use staged_reference::StagedReference;
pub use transient_holon_behavior::TransientHolonBehavior;
pub use transient_reference::TransientReference;
pub use writable_holon::WritableHolon;
