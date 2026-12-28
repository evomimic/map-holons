use std::fmt::Debug;
use std::sync::{Arc, RwLock};

use crate::core_shared_objects::Holon;
use crate::{HolonCollection, RelationshipMap};
use core_types::{HolonError, HolonId, RelationshipName};

/// Internal cache capability; raw locks stay behind bound reference operations.
pub(crate) trait HolonCacheAccess: Debug + Send + Sync {
    /// Populates explicit saved IDs, returning errors only. Entries remain evictable.
    /// Cache misses run in a private restricted context owned by the cache manager.
    fn ensure_cached(&self, ids: &[HolonId]) -> Vec<super::cache_population::CachePopulationError> {
        if ids.is_empty() {
            return Vec::new();
        }
        vec![super::cache_population::CachePopulationError::new(
            ids.to_vec(),
            HolonError::NotImplemented(
                "saved cache population unsupported by cache adapter".into(),
            ),
        )]
    }

    /// This method returns a mutable reference to the Holon identified by holon_id.
    /// If holon_id is `Local`, it retrieves the holon from the local cache. If the holon is not
    /// already resident in the cache, this function first fetches the holon from the persistent
    /// store and inserts it into the cache before returning the reference to that holon.
    /// If the holon_id is `External`, this method currently returns a `NotImplemented` HolonError
    ///
    fn get_rc_holon(&self, holon_id: &HolonId) -> Result<Arc<RwLock<Holon>>, HolonError>;

    /// Retrieves related holons for the given source holon.
    ///
    /// # Returns
    /// - An `Arc<RwLock<HolonCollection>>` containing the related holons for thread-safe access.
    fn get_related_holons(
        &self,
        source_holon_id: &HolonId,
        relationship_name: &RelationshipName,
    ) -> Result<Arc<RwLock<HolonCollection>>, HolonError>;

    /// Reads membership with a caller freshness requirement.
    fn get_related_holons_with_hint(
        &self,
        source: &HolonId,
        name: &RelationshipName,
        hint: crate::RelationshipReadHint,
    ) -> Result<Arc<RwLock<HolonCollection>>, HolonError> {
        if hint == crate::RelationshipReadHint::RequireFresh {
            return Err(HolonError::NotImplemented(
                "fresh relationship reads unsupported by cache adapter".into(),
            ));
        }
        self.get_related_holons(source, name)
    }

    /// Retains content through a bounded read assessment. Adapters must opt in explicitly.
    fn retain_holon(
        &self,
        _id: &HolonId,
    ) -> Result<super::holon_cache::SavedHolonRetention, HolonError> {
        Err(HolonError::NotImplemented(
            "saved content retention unsupported by cache adapter".into(),
        ))
    }

    /// Prepares explicit membership demand without discovering descriptor relationships.
    /// Returns the memberships so that uncached ones need no second read.
    fn prepare_relationships(
        &self,
        source: &HolonId,
        names: &[RelationshipName],
    ) -> Result<RelationshipMap, HolonError> {
        let mut memberships = RelationshipMap::new_empty();
        for name in names {
            memberships.insert(name.clone(), self.get_related_holons(source, name)?);
        }
        Ok(memberships)
    }

    /// Retrieves all relationships visible from a saved source.
    fn get_all_related_holons(
        &self,
        source_holon_id: &HolonId,
    ) -> Result<RelationshipMap, HolonError>;
}
