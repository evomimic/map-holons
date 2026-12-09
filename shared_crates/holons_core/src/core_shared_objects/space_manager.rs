use core_types::{HolonError, HolonId};

use crate::core_shared_objects::cache_request_router::CacheRequestRouter;
use crate::core_shared_objects::transactions::TransactionManager;
use crate::core_shared_objects::{HolonCacheAccess, HolonCacheManager, ServiceRoutingPolicy};
use crate::reference_layer::{HolonServiceApi, HolonSpaceBehavior};

use super::descriptor_registry::EffectiveHolonDescriptorRegistry;
use std::sync::{Arc, RwLock, Weak};

use crate::dances::dance_initiator::DanceInitiator;
use std::fmt::{Debug, Formatter};

pub struct HolonSpaceManager {
    lineage_registry: RwLock<Weak<crate::lineage_resolution::registry::LineageResolutionRegistry>>,
    session: RwLock<Arc<super::space_session::SpaceSession>>,
    descriptor_registry: RwLock<Weak<EffectiveHolonDescriptorRegistry>>,
    visualizer_evaluations:
        RwLock<Weak<crate::dahn::evaluation_registry::VisualizerEvaluationRegistry>>,
    /// Manages cache access for retrieving both local and external holons efficiently.
    cache_request_router: Arc<dyn HolonCacheAccess + Send + Sync>,

    /// Handles conductor dance calls.
    dance_initiator: Option<Arc<dyn DanceInitiator>>,

    /// Shared reference to the Holon service API (persists, retrieves, and queries holons).
    holon_service: Arc<dyn HolonServiceApi + Send + Sync>,

    /// Optional id of the space holon (authoritative context for other holons).
    local_holon_space: RwLock<Option<HolonId>>,

    /// Per-space transaction manager for opening and tracking transactions.
    transaction_manager: Arc<TransactionManager>,
}

impl HolonSpaceManager {
    /// Provides access to the cache via a reference to an implementer of `HolonCacheAccess`.
    pub(crate) fn get_cache_access(&self) -> Arc<dyn HolonCacheAccess + Send + Sync> {
        self.cache_request_router.clone()
    }

    /// Creates a new `HolonSpaceManager` from the given session_state data.
    ///
    /// This function initializes the `HolonSpaceManager` with:
    /// - A configured cache request router.
    ///
    /// # Parameters
    /// - `holon_service`: The holon service used for accessing and managing holons.
    /// - `local_holon_space`: An optional id of the local holon space.
    /// - `cache_routing_policy`: Specifies how cache requests should be routed.
    /// # Returns
    /// A shared Space whose cache can open private read transactions without a strong back-reference.
    pub fn new_with_managers(
        dance_initiator: Option<Arc<dyn DanceInitiator>>,
        holon_service: Arc<dyn HolonServiceApi>,
        local_holon_space: Option<HolonId>,
        cache_routing_policy: ServiceRoutingPolicy,
    ) -> Arc<Self> {
        Arc::new_cyclic(|space| {
            // Step 1: Initialize the Local Cache Manager inside Arc<RwLock>
            let local_cache_manager = Arc::new(RwLock::new(HolonCacheManager::new(
                Arc::clone(&holon_service),
                space.clone(),
            )));

            // Step 2: Create the CacheRequestRouter using thread-safe manager
            let cache_request_router: Arc<dyn HolonCacheAccess> = Arc::new(
                CacheRequestRouter::new(Arc::clone(&local_cache_manager), cache_routing_policy),
            );

            // Step 3: Initialize the per-space transaction manager.
            let transaction_manager = Arc::new(TransactionManager::new());

            // Step 4: Initialize and return the HolonSpaceManager with thread-safe fields
            Self {
                lineage_registry: RwLock::new(Weak::new()),
                session: RwLock::new(Arc::default()),
                descriptor_registry: RwLock::new(Weak::new()),
                visualizer_evaluations: RwLock::new(Weak::new()),
                cache_request_router,
                dance_initiator,
                holon_service,
                local_holon_space: RwLock::new(local_holon_space),
                transaction_manager,
            }
        })
    }

    /// Independent derived state survives domain completion and descriptor Session reset.
    pub fn lineage_registry(
        self: &Arc<Self>,
    ) -> Arc<crate::lineage_resolution::registry::LineageResolutionRegistry> {
        let mut current = self.lineage_registry.write().expect("lineage registry lock poisoned");
        if let Some(registry) = current.upgrade() {
            return registry;
        }
        let registry =
            Arc::new(crate::lineage_resolution::registry::LineageResolutionRegistry::new(
                Arc::downgrade(self),
            ));
        *current = Arc::downgrade(&registry);
        registry
    }

    /// Guest ingress attaches a restored private owner before executing a consuming request.
    pub fn attach_lineage_registry(
        &self,
        registry: Arc<crate::lineage_resolution::registry::LineageResolutionRegistry>,
    ) {
        *self.lineage_registry.write().expect("lineage registry lock poisoned") =
            Arc::downgrade(&registry);
    }

    /// Captures the current saved-state lifetime; no transaction or cache fill is opened.
    pub fn session(&self) -> Result<Arc<super::space_session::SpaceSession>, HolonError> {
        let current =
            self.session.read().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
        let session = current.clone();
        session.check_active().map_err(|error| match error {
            HolonError::ObsoleteSession => {
                HolonError::ServiceNotAvailable("Space Session reset is incomplete".into())
            }
            other => other,
        })?;
        Ok(session)
    }

    /// Retires registered derived state. Public transactions, staged edits, and
    /// Undo/Redo are preserved. Reconstruction is lazy and uses normal relationship
    /// cache policies; reset neither changes saved version IDs nor flushes inputs.
    pub fn reset_session(&self) -> Result<(), HolonError> {
        let mut current =
            self.session.write().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
        current.retire()?;
        // Only prepared results belong to this retirement boundary. Ordinary
        // saved reads continue under their existing relationship cache policies.
        if let Some(registry) = self.descriptor_registry() {
            registry.reset_session()?;
        }
        if let Some(registry) = self.visualizer_evaluations() {
            registry.evict_projections()?;
        }
        *current = Arc::default();
        Ok(())
    }

    /// Associates the runtime's registry participant without retaining its owner.
    /// Cache Session resets reuse this association and retire its selected entries.
    pub fn attach_descriptor_registry(&self, registry: &Arc<EffectiveHolonDescriptorRegistry>) {
        let mut current =
            self.descriptor_registry.write().expect("descriptor registry lock poisoned");
        assert!(
            current.upgrade().is_none(),
            "A runtime space proxy may have only one attached descriptor registry"
        );
        *current = Arc::downgrade(registry);
    }

    /// Returns the registry participant associated with this runtime space proxy.
    pub fn descriptor_registry(&self) -> Option<Arc<EffectiveHolonDescriptorRegistry>> {
        self.descriptor_registry.read().ok()?.upgrade()
    }

    /// Associates the separately owned Visualizer evaluation participant.
    pub fn attach_visualizer_evaluations(
        &self,
        registry: &Arc<crate::dahn::evaluation_registry::VisualizerEvaluationRegistry>,
    ) {
        let mut current =
            self.visualizer_evaluations.write().expect("evaluation registry lock poisoned");
        assert!(current.upgrade().is_none(), "Evaluation registry already attached");
        *current = Arc::downgrade(registry);
    }

    /// Established choices survive descriptor Session retirement.
    pub fn visualizer_evaluations(
        &self,
    ) -> Option<Arc<crate::dahn::evaluation_registry::VisualizerEvaluationRegistry>> {
        self.visualizer_evaluations.read().ok()?.upgrade()
    }

    /// Provides access to the per-space transaction manager.
    pub fn get_transaction_manager(&self) -> Arc<TransactionManager> {
        // Step 1: Clone the Arc for the caller.
        Arc::clone(&self.transaction_manager)
    }
}

impl HolonSpaceBehavior for HolonSpaceManager {
    fn get_dance_initiator(&self) -> Result<Arc<dyn DanceInitiator>, HolonError> {
        self.dance_initiator
            .as_ref()
            .map(Arc::clone)
            .ok_or_else(|| HolonError::ServiceNotAvailable("DanceInitiator".into()))
    }

    /// Provides access to the Holon service API.
    fn get_holon_service(&self) -> Arc<dyn HolonServiceApi + Send + Sync> {
        Arc::clone(&self.holon_service)
    }

    /// Retrieves a reference to the space holon if it exists.
    fn get_space_holon_id(&self) -> Result<Option<HolonId>, HolonError> {
        let guard = self.local_holon_space.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on local_holon_space: {}",
                e
            ))
        })?;

        Ok(guard.clone())
    }

    /// Updates the local space holon reference.
    fn set_space_holon_id(&self, holon: HolonId) -> Result<(), HolonError> {
        let mut guard = self.local_holon_space.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on local_holon_space: {}",
                e
            ))
        })?;

        *guard = Some(holon);
        Ok(())
    }

    /// Provides access to the per-space transaction manager.
    fn get_transaction_manager(&self) -> Arc<TransactionManager> {
        Arc::clone(&self.transaction_manager)
    }
}

impl Debug for HolonSpaceManager {
    /// Implements custom `Debug` formatting for `HolonSpaceManager`.
    ///
    /// This method avoids printing non-essential internals to keep logs readable.
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HolonSpaceManager")
            .field("holon_service", &"<HolonServiceApi>")
            .field("local_holon_space", &self.local_holon_space)
            .field("cache_request_router", &"<CacheRequestRouter>")
            .field("transaction_manager", &"<TransactionManager>")
            .finish()
    }
}
