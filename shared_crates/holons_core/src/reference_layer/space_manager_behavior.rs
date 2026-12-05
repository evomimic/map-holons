use core_types::{HolonError, HolonId};

use crate::core_shared_objects::transactions::TransactionManager;
use crate::dances::dance_initiator::DanceInitiator;
use crate::reference_layer::HolonServiceApi;
use std::sync::Arc;

/// Defines the core behavior of a **Holon Space**, providing:
/// 1. **Space-scoped services** (HolonService, DanceInitiator)
/// 2. **Space identity** (local space holon reference)
/// 3. **Transient collections** (temporary, non-transactional state)
/// 4. The **TransactionManager** authority for creating transaction contexts.
///
/// Transaction-scoped behavior is exposed via `TransactionContext`.
///
/// Raw cache locks are private to the reference implementation. Public callers
/// read membership through bound saved references.
///
/// ```compile_fail,E0624
/// use holons_core::{HolonCollection, HolonError, HolonReference, HolonSpaceBehavior, ReadableHolon};
/// use holons_core::core_shared_objects::space_manager::HolonSpaceManager;
/// fn replace_membership(space: &HolonSpaceManager, saved: &HolonReference) -> Result<(), HolonError> {
///     let (name, _) = saved.all_related_holons()?.iter().into_iter().next().unwrap();
///     let raw = space.get_cache_access().get_related_holons(&saved.holon_id()?, &name)?;
///     *raw.write().unwrap() = HolonCollection::new_transient();
///     Ok(())
/// }
/// ```
///
/// Direct imports cannot recover the raw cache capability or construct a manager.
///
/// ```compile_fail,E0603
/// use holons_core::core_shared_objects::cache_access::HolonCacheAccess;
/// ```
///
/// ```compile_fail,E0603
/// use holons_core::HolonCacheManager;
/// ```
///
/// Bound saved references retain named, fresh, and all-related read access.
///
/// ```no_run
/// use holons_core::{HolonError, HolonReference, ReadableHolon, RelationshipReadHint};
/// fn read_membership(saved: &HolonReference) -> Result<(), HolonError> {
///     saved.related_holons("DescribedBy")?.read()?.get_count();
///     saved.related_holons_with_hint("DescribedBy", RelationshipReadHint::RequireFresh)?.read()?.get_count();
///     for (_, members) in saved.all_related_holons()?.iter() {
///         let _detached = members.snapshot()?;
///     }
///     Ok(())
/// }
/// ```
pub trait HolonSpaceBehavior {
    /// Retrieves the configured [`DanceInitiator`] responsible for outbound Dances.
    ///
    /// # Returns
    /// - `Ok(Arc<dyn DanceInitiator>)` when the initiator has been injected.
    /// - `Err(HolonError::ServiceNotAvailable("DanceInitiator"))` when the
    ///   initiator is not configured for this context (e.g., in a guest runtime).
    fn get_dance_initiator(&self) -> Result<Arc<dyn DanceInitiator>, HolonError>;

    /// Provides access to the **holon service API**, which includes core operations
    /// such as creating, retrieving, updating, and deleting holons.
    ///
    /// # Returns
    /// - An `Arc<dyn HolonServiceApi + Send + Sync>` for interacting with holons.
    fn get_holon_service(&self) -> Arc<dyn HolonServiceApi + Send + Sync>;

    /// Retrieves the **local space holon id**, if it exists.
    ///
    /// The **space holon** represents the current holon space and serves as an anchor
    /// for all holon operations within this space.
    ///
    /// The space holon:
    /// - Is `None` only during a brief initialization window.
    /// - Is `Some(HolonId)` in steady state.
    /// - Returns `Err(HolonError::FailedToAcquireLock(_))` if the internal lock
    ///   cannot be acquired, indicating possible corruption or poisoning.
    fn get_space_holon_id(&self) -> Result<Option<HolonId>, HolonError>;

    /// Updates the local space holon id.
    ///
    /// # Arguments
    /// - `space` - The new `HolonId` for the space.
    /// # Errors
    /// Returns `HolonError::FailedToAcquireLock` if the internal write lock
    /// on `local_holon_space` cannot be acquired.
    fn set_space_holon_id(&self, space: HolonId) -> Result<(), HolonError>;

    /// Provides access to the per-space transaction manager.
    ///
    /// The transaction manager is the authority for creating and registering
    /// transaction contexts for this space.
    fn get_transaction_manager(&self) -> Arc<TransactionManager>;
}
