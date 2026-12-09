//! Operation-selective transport for the independent Space lineage registry.
use super::SessionStateWire;
use core_types::{HolonError, TemporaryId};
use holons_core::{
    core_shared_objects::transactions::TransactionContext,
    lineage_resolution::registry::{LineageResolutionRegistry, RegistryBasis},
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Private registry holon and its separate transaction pools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineageRegistryWire {
    /// Transient scalar carrier identity within the owning pool.
    pub root: TemporaryId,
    /// Restricted owner, distinct from the executing domain transaction.
    pub owner: SessionStateWire,
}
impl LineageRegistryWire {
    /// Captures outbound state and its host adoption basis together.
    pub fn capture(
        registry: &LineageResolutionRegistry,
    ) -> Result<(RegistryBasis, Self), HolonError> {
        registry.capture(|owner, root| {
            Ok(Self { root: root.clone(), owner: SessionStateWire::from_context(owner)? })
        })
    }
    /// Projects echoes, successful determinations and conditional refresh failures.
    pub fn capture_return(registry: &LineageResolutionRegistry) -> Result<Self, HolonError> {
        registry.capture_return(|owner, root| {
            Ok(Self { root: root.clone(), owner: SessionStateWire::from_context(owner)? })
        })
    }
    /// Always binds into an unpublished candidate. Adoption is guarded per lineage.
    pub fn bind(
        self,
        agent: &Arc<TransactionContext>,
    ) -> Result<Arc<LineageResolutionRegistry>, HolonError> {
        let id = super::registry_owner::validate_registry_owner(&self.owner, agent)?;
        LineageResolutionRegistry::restore(agent, id, self.root, |owner| {
            self.owner.get_transient_holons().clone().bind(owner)
        })
    }
}
