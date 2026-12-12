use super::holon::state::AccessType;
use super::holon_collection::{CollectionState, OccurrenceId};
use crate::{HolonCollection, HolonReference};
use base_types::{MapInteger, MapString};
use core_types::HolonError;
use std::sync::{Arc, RwLock, RwLockReadGuard};

/// Shared read capability for membership; it grants no source-collection mutation.
///
/// ```compile_fail
/// use holons_core::HolonCollectionHandle;
/// fn cannot_write(collection: HolonCollectionHandle) { collection.write().unwrap(); }
/// ```
#[derive(Clone, Debug)]
pub struct HolonCollectionHandle {
    collection: Arc<RwLock<HolonCollection>>,
}

impl HolonCollectionHandle {
    #[cfg(test)]
    pub(crate) fn storage_identity(&self) -> usize {
        Arc::as_ptr(&self.collection) as usize
    }

    pub(crate) fn from_shared(collection: Arc<RwLock<HolonCollection>>) -> Self {
        Self { collection }
    }

    /// Owns a detached value, never an externally retained mutable source lock.
    pub fn from_owned(collection: HolonCollection) -> Self {
        Self::from_shared(Arc::new(RwLock::new(collection)))
    }

    pub fn read(&self) -> Result<HolonCollectionReadGuard<'_>, HolonError> {
        let guard = self
            .collection
            .read()
            .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
        guard.is_accessible(AccessType::Read)?;
        Ok(HolonCollectionReadGuard { guard })
    }

    /// Copies current membership and metadata without lending a mutable source capability.
    pub fn snapshot(&self) -> Result<HolonCollection, HolonError> {
        Ok(self.read()?.guard.clone())
    }
}

/// Deliberately does not dereference to the concrete mutable collection API.
///
/// ```compile_fail
/// use holons_core::{HolonCollectionHandle, HolonReference};
/// fn cannot_edit(handle: HolonCollectionHandle, target: HolonReference) {
///     handle.read().unwrap().add_references(vec![target]).unwrap();
/// }
/// ```
///
/// ```compile_fail
/// use holons_core::{HolonCollection, HolonCollectionHandle};
/// fn concrete(_: &HolonCollection) {}
/// fn cannot_deref(handle: HolonCollectionHandle) { concrete(&handle.read().unwrap()); }
/// ```
pub struct HolonCollectionReadGuard<'a> {
    guard: RwLockReadGuard<'a, HolonCollection>,
}

impl HolonCollectionReadGuard<'_> {
    pub fn snapshot(&self) -> HolonCollection {
        self.guard.clone()
    }

    pub(crate) fn clone_for_transient(&self) -> Result<HolonCollection, HolonError> {
        self.guard.clone_for_transient()
    }

    pub fn get_members(&self) -> &Vec<HolonReference> {
        self.guard.get_members()
    }
    pub fn get_count(&self) -> MapInteger {
        self.guard.get_count()
    }
    pub fn get_by_index(&self, index: usize) -> Result<HolonReference, HolonError> {
        self.guard.get_by_index(index)
    }
    pub fn get_by_key(&self, key: &MapString) -> Result<Option<HolonReference>, HolonError> {
        self.guard.get_by_key(key)
    }
    /// Owned index metadata for checked transport projection.
    pub fn keyed_index(&self) -> std::collections::BTreeMap<MapString, usize> {
        self.guard.keyed_index()
    }
    pub fn get_state(&self) -> CollectionState {
        self.guard.get_state()
    }
    pub fn occurrence_ids(&self) -> Option<&[OccurrenceId]> {
        self.guard.occurrence_ids()
    }
    pub fn is_accessible(&self, access: AccessType) -> Result<(), HolonError> {
        match access {
            AccessType::Read | AccessType::Clone => self.guard.is_accessible(AccessType::Read),
            _ => Err(HolonError::NotAccessible(format!("{access:?}"), "Read handle".into())),
        }
    }
}

impl<'a, 'b> IntoIterator for &'a HolonCollectionReadGuard<'b> {
    type Item = &'a HolonReference;
    type IntoIter = std::slice::Iter<'a, HolonReference>;
    fn into_iter(self) -> Self::IntoIter {
        self.get_members().iter()
    }
}
