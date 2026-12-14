use std::{
    collections::{BTreeMap, HashMap},
    ops::{Deref, DerefMut},
    sync::{Arc, RwLock},
};

use super::{Holon, ReadableHolonState, WriteableHolonState};
use crate::core_shared_objects::transactions::TransactionContextHandle;
use crate::utils::uuid::create_temporary_id_from_key;
use crate::StagedReference;
use base_types::MapString;
use core_types::{HolonError, LocalId, TemporaryId};
//
// === HolonPool NewTypes ===
//

#[derive(Debug, Clone)]
pub struct TransientHolonPool(pub HolonPool);

impl From<HolonPool> for TransientHolonPool {
    fn from(pool: HolonPool) -> Self {
        TransientHolonPool(pool)
    }
}

impl Deref for TransientHolonPool {
    type Target = HolonPool;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for TransientHolonPool {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

#[derive(Debug, Clone)]
pub struct StagedHolonPool {
    pub(super) pool: HolonPool,
    // A restored pool can contain conflicting registrations. Keep all of them
    // for admission, and check abandonment against the authoritative entry.
    sources: HashMap<LocalId, Vec<TemporaryId>>,
}

impl TryFrom<HolonPool> for StagedHolonPool {
    type Error = HolonError;

    fn try_from(pool: HolonPool) -> Result<Self, HolonError> {
        let mut sources = HashMap::<LocalId, Vec<TemporaryId>>::new();
        for (id, entry) in pool.holons_by_id() {
            let holon = entry.read().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
            if let Holon::Staged(staged) = &*holon {
                if let Some(source) = staged.versioned_source_id_ref() {
                    sources.entry(source.clone()).or_default().push(id.clone());
                }
            }
        }
        Ok(Self { pool, sources })
    }
}

impl StagedHolonPool {
    pub(super) fn new() -> Self {
        Self { pool: HolonPool::new(), sources: HashMap::new() }
    }

    pub(super) fn insert_update(
        &mut self,
        source: LocalId,
        holon: super::StagedHolon,
    ) -> Result<TemporaryId, HolonError> {
        let id = self.pool.insert_holon(Holon::Staged(holon))?;
        // The lookup under this same lock established that any old entries were abandoned.
        self.sources.insert(source, vec![id.clone()]);
        Ok(id)
    }

    pub(super) fn registration(
        &self,
        source: &LocalId,
        committed_only: bool,
    ) -> Result<Option<TemporaryId>, HolonError> {
        use super::holon::StagedState;
        for id in self.sources.get(source).into_iter().flatten() {
            let entry = self.get_holon_by_id(id)?;
            let holon = entry.read().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
            if let Holon::Staged(staged) = &*holon {
                match staged.staged_state() {
                    StagedState::Abandoned => continue,
                    StagedState::Committed(_) => return Ok(Some(id.clone())),
                    _ if !committed_only => return Ok(Some(id.clone())),
                    _ => {}
                }
            }
        }
        Ok(None)
    }
}

impl Deref for StagedHolonPool {
    type Target = HolonPool;

    fn deref(&self) -> &Self::Target {
        &self.pool
    }
}

// (SerializableHolonPool and related wire helpers moved to holons_boundary)

//
// === HolonPool ===
//
// HolonPool no longer derives `PartialEq` or `Eq` because it stores Holons as `Arc<RwLock<Holon>>`.
// These types do not implement equality by default, and comparing them would require
// acquiring locks and comparing underlying Holon values, which is non-trivial and potentially blocking.
//
// Instead, equality comparisons should be done on the wire pool representation,
// which is derived from HolonPool and contains plain, serializable Holons.

/// A general-purpose container that manages owned Holons with key-based and index-based lookups.
#[derive(Debug, Clone)]
pub struct HolonPool {
    holons: BTreeMap<TemporaryId, Arc<RwLock<Holon>>>,
    keyed_index: BTreeMap<MapString, TemporaryId>,
}

impl HolonPool {
    /// Creates an empty HolonPool
    pub fn new() -> Self {
        Self { holons: BTreeMap::new(), keyed_index: BTreeMap::new() }
    }

    /// Creates a HolonPool from its internal parts.
    pub fn from_parts(
        holons: BTreeMap<TemporaryId, Arc<RwLock<Holon>>>,
        keyed_index: BTreeMap<MapString, TemporaryId>,
    ) -> Self {
        Self { holons, keyed_index }
    }

    /// Returns a reference to the internal holon map (by temporary id).
    pub fn holons_by_id(&self) -> &BTreeMap<TemporaryId, Arc<RwLock<Holon>>> {
        &self.holons
    }

    /// Returns a reference to the keyed index.
    pub fn keyed_index(&self) -> &BTreeMap<MapString, TemporaryId> {
        &self.keyed_index
    }

    /// Clears all Holons and their associated key mappings.
    pub fn clear(&mut self) {
        self.holons.clear();
        self.keyed_index.clear();
    }

    /// Get a vector of references to the Holons in the HolonPool.
    ///
    /// ⚠️ Only intended during the commit process due to mutable access risks.
    pub fn get_all_holons(&self) -> Vec<Arc<RwLock<Holon>>> {
        self.holons.values().cloned().collect()
    }

    /// Retrieves a Holon by its temporary id.
    pub fn get_holon_by_id(&self, id: &TemporaryId) -> Result<Arc<RwLock<Holon>>, HolonError> {
        self.holons
            .get(id)
            .cloned()
            .ok_or_else(|| HolonError::HolonNotFound(format!("for id: {:?}", id)))
    }

    /// Retrieves a Holon by its versioned (unique) key.
    pub fn get_holon_by_versioned_key(&self, key: &MapString) -> Option<Arc<RwLock<Holon>>> {
        self.keyed_index.get(key).and_then(|id| self.holons.get(id).cloned())
    }

    /// Retrieves the temporary id of a Holon by its **base key**.
    ///
    /// Assumptions:
    /// - Versioned keys are stored in `keyed_index` using the convention
    ///   `"<base_key>__<version>_<phase>"`, with phase `transient` or `staged`.
    /// - This helper is used when the caller expects **exactly one**
    ///   Holon for the given base key (across all versions).
    ///
    /// Behavior:
    /// - If no entries match the base key → `HolonNotFound`.
    /// - If more than one entry matches (multiple versions) → `DuplicateError`.
    /// - Otherwise returns the single matching `TemporaryId`.
    pub fn get_id_by_base_key(&self, key: &MapString) -> Result<TemporaryId, HolonError> {
        let ids = self.get_ids_by_base_key(key)?;

        if ids.len() > 1 {
            return Err(HolonError::DuplicateError("Holons".to_string(), format!("key: {}", key)));
        }

        // Safe: we already know len() > 0 from get_ids_by_base_key
        Ok(ids[0].clone())
    }

    /// Returns `TemporaryId`s for all Holons that share the same **base key**.
    ///
    /// A "base key" is the logical key stored in the Holon's `Key` property.
    /// Versioned keys in the pool are expected to follow the convention:
    ///
    /// - `"<base_key>__<version>_<phase>"`, where phase is `transient` or `staged`.
    ///
    /// This function:
    /// - Includes an exact match for `base_key` if present.
    /// - Includes all versioned keys whose string starts with `"<base_key>__"`.
    ///
    /// Examples:
    /// - base `"Book"` matches:
    ///     - `"Book"`
    ///     - `"Book__7_transient"`, `"Book__8_staged"`, ...
    /// - base `"Book.Edition"` matches:
    ///     - `"Book.Edition__12_staged"`, ...
    /// - base `"Book"` does **not** match `"Book.Edition__..."`.
    pub fn get_ids_by_base_key(&self, key: &MapString) -> Result<Vec<&TemporaryId>, HolonError> {
        // Prefix that delimits the version section of the key.
        // This prevents collisions like "Book" vs "Book.Edition".
        let versioned_prefix = format!("{}__", key.0);
        let start = MapString(versioned_prefix.clone());

        let mut ids: Vec<&TemporaryId> = Vec::new();

        // 1) Include an exact base-key match if one exists (defensive; not all pools
        //    are guaranteed to only store versioned keys).
        if let Some((_, id)) = self.keyed_index.get_key_value(key) {
            ids.push(id);
        }

        // 2) Collect all versioned entries for this base key:
        //    keys in the form "<base_key>__<version>_<phase>".
        //
        // Because `keyed_index` is ordered, all such keys form a contiguous range
        // starting at `versioned_prefix`. We walk until the prefix no longer matches.
        for (k, v) in self.keyed_index.range(start..) {
            if !k.0.starts_with(&versioned_prefix) {
                break;
            }
            ids.push(v);
        }

        if ids.is_empty() {
            return Err(HolonError::HolonNotFound(format!("for key: {}", key)));
        }

        Ok(ids)
    }

    /// Retrieves the temporary id of a Holon by its versioned key.
    pub fn get_id_by_versioned_key(&self, key: &MapString) -> Result<TemporaryId, HolonError> {
        self.keyed_index
            .get(key)
            .cloned()
            .ok_or_else(|| HolonError::HolonNotFound(format!("for key: {}", key)))
    }

    /// Returns a vector of `StagedReference`s for all holons currently staged in this pool.
    ///
    /// This provides a reference-layer view of the pool contents without exposing
    /// the underlying Holon structs or locks. All returned references are explicitly
    /// bound to the supplied transaction context.
    pub fn get_staged_references(
        &self,
        transaction_handle: TransactionContextHandle,
    ) -> Vec<StagedReference> {
        self.holons
            .keys()
            .map(|temp_id| StagedReference::from_temporary_id(transaction_handle.clone(), temp_id))
            .collect()
    }

    /// Replaces the current holons with those from another runtime HolonPool.
    pub fn import_pool(&mut self, pool: HolonPool) {
        self.holons.clear();
        self.keyed_index.clear();
        self.holons.extend(pool.holons);
        self.keyed_index.extend(pool.keyed_index);
    }

    /// Inserts a new Holon into the pool.
    pub fn insert_holon(&mut self, mut holon: Holon) -> Result<TemporaryId, HolonError> {
        if matches!(&holon, Holon::Transient(_) | Holon::Staged(_)) && holon.key().is_none() {
            // Allocation identity is pool-local bookkeeping, never a semantic Key.
            // Start beyond current membership and probe so imported pools remain safe.
            let mut candidate = self.holons.len() as u128;
            loop {
                // Phase namespaces prevent a transient and its staged clone
                // from accidentally sharing a temporary lineage identity.
                let namespace = match &holon {
                    Holon::Transient(_) => 0x7472616e7369656e_u128,
                    Holon::Staged(_) => 0x7374616765640000_u128,
                    _ => unreachable!(),
                };
                let id = TemporaryId(uuid::Uuid::from_u128((namespace << 64) | candidate));
                if !self.holons.contains_key(&id) {
                    self.holons.insert(id.clone(), Arc::new(RwLock::new(holon)));
                    return Ok(id);
                }
                candidate += 1;
            }
        }
        let mut versioned_key = holon.versioned_key()?;

        while self.keyed_index.get(&versioned_key).is_some() {
            holon.increment_version()?;
            versioned_key = holon.versioned_key()?;
        }

        let id = create_temporary_id_from_key(&versioned_key);

        // After resolving key collisions, an ID collision can only arise from
        // index/map divergence (from_parts/import_pool) or a hash collision.
        if self.holons.contains_key(&id) {
            return Err(HolonError::DuplicateError(
                "Holon pool candidate".into(),
                format!("{id:?}"),
            ));
        }

        self.keyed_index.insert(versioned_key, id.clone());
        // Store new holon wrapped in Arc<RwLock>
        self.holons.insert(id.clone(), Arc::new(RwLock::new(holon)));

        Ok(id)
    }

    /// Returns the number of Holons in the pool.
    pub fn len(&self) -> usize {
        self.holons.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_shared_objects::holon::StagedHolon;
    use base_types::BaseValue;
    use type_names::CorePropertyTypeName;

    fn candidate(key: &str) -> Result<Holon, HolonError> {
        let mut holon = StagedHolon::new_for_create();
        holon.with_property_value(
            CorePropertyTypeName::Key.as_property_name(),
            BaseValue::StringValue(MapString(key.into())),
        )?;
        Ok(Holon::Staged(holon))
    }

    #[test]
    fn keyless_staged_holons_have_distinct_allocation_ids_without_keys() -> Result<(), HolonError> {
        let mut transient_pool = HolonPool::new();
        let transient_id = transient_pool.insert_holon(Holon::Transient(
            crate::core_shared_objects::holon::TransientHolon::from_parts(
                base_types::MapInteger(0),
                crate::core_shared_objects::holon::state::HolonState::Mutable,
                crate::core_shared_objects::holon::state::ValidationState::ValidationRequired,
                core_types::PropertyMap::new(),
                crate::core_shared_objects::TransientRelationshipMap::new_empty(),
                None,
            ),
        ))?;
        let mut pool = HolonPool::new();
        let first = pool.insert_holon(Holon::Staged(StagedHolon::new_for_create()))?;
        let second = pool.insert_holon(Holon::Staged(StagedHolon::new_for_create()))?;
        assert_ne!(first, second);
        assert_ne!(first, transient_id);
        assert!(pool.keyed_index().is_empty());
        assert!(pool.get_holon_by_id(&first)?.read().unwrap().key().is_none());
        let existing = pool.holons_by_id().clone();
        pool.import_pool(HolonPool::from_parts(existing, pool.keyed_index().clone()));
        let third = pool.insert_holon(Holon::Staged(StagedHolon::new_for_create()))?;
        assert_ne!(third, first);
        assert_ne!(third, second);
        assert_eq!(pool.len(), 3);
        assert!(pool.keyed_index().is_empty());
        Ok(())
    }

    #[test]
    fn repeated_id_preserves_existing_holon_and_key_index() -> Result<(), HolonError> {
        // Cover a missing index entry both before and after key collision handling.
        for collide_on_key in [false, true] {
            let mut incoming = candidate("candidate")?;
            let mut pool = HolonPool::new();
            if collide_on_key {
                pool.insert_holon(candidate("candidate")?)?;
                incoming.increment_version()?;
            }
            let repeated_id = create_temporary_id_from_key(&incoming.versioned_key()?);
            let existing = Arc::new(RwLock::new(candidate("retained")?));
            let mut holons = pool.holons_by_id().clone();
            holons.insert(repeated_id.clone(), existing.clone());
            let keys_before = pool.keyed_index().clone();
            // Pool reconstruction/import can expose map/index divergence. The
            // incoming candidate must not overwrite an entry hidden from the index.
            pool.import_pool(HolonPool::from_parts(holons, keys_before.clone()));
            let ids_before: Vec<_> = pool.holons_by_id().keys().cloned().collect();

            assert!(matches!(
                pool.insert_holon(candidate("candidate")?),
                Err(HolonError::DuplicateError(_, _))
            ));
            assert!(Arc::ptr_eq(&existing, &pool.get_holon_by_id(&repeated_id)?));
            assert_eq!(pool.keyed_index(), &keys_before);
            assert_eq!(pool.holons_by_id().keys().cloned().collect::<Vec<_>>(), ids_before);
        }
        Ok(())
    }

    #[test]
    fn same_key_candidates_remain_distinct_and_enumerable() -> Result<(), HolonError> {
        let mut pool = HolonPool::new();
        let ids = (0..3)
            .map(|_| pool.insert_holon(candidate("shared-key")?))
            .collect::<Result<std::collections::BTreeSet<_>, HolonError>>()?;
        assert_eq!(ids.len(), 3);
        assert_eq!(pool.len(), 3);
        assert_eq!(pool.get_all_holons().len(), 3);
        assert_eq!(
            pool.get_ids_by_base_key(&MapString("shared-key".into()))?
                .into_iter()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
            ids
        );
        for (key, id) in pool.keyed_index() {
            assert!(Arc::ptr_eq(
                &pool.get_holon_by_id(id)?,
                &pool.get_holon_by_versioned_key(key).unwrap(),
            ));
        }
        Ok(())
    }
}
