use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, RwLock},
};

use super::{ReadableRelationship, TransientRelationshipMap};
use crate::{core_shared_objects::HolonCollection, StagedRelationshipMap};
use core_types::{HolonError, RelationshipName};

/// Runtime-only `RelationshipMap` used for caching related holons.
///
/// This type is **never serialized** and exists solely to support
/// in-memory relationship caching and traversal during execution.
#[derive(Clone, Debug)]
pub struct RelationshipMap {
    map: HashMap<RelationshipName, Arc<RwLock<HolonCollection>>>,
}
impl RelationshipMap {
    pub(crate) fn new(map: HashMap<RelationshipName, Arc<RwLock<HolonCollection>>>) -> Self {
        Self { map }
    }

    /// Checked detached construction; no caller-owned mutable lock is retained.
    pub fn from_collections(
        collections: HashMap<RelationshipName, HolonCollection>,
    ) -> Result<Self, HolonError> {
        let mut map = HashMap::new();
        for (name, collection) in collections {
            let collection = HolonCollection::try_from_parts(
                collection.get_state(),
                collection.get_members().clone(),
                collection.occurrence_ids().map(<[_]>::to_vec),
                collection.keyed_index(),
            )?;
            map.insert(name, Arc::new(RwLock::new(collection)));
        }
        Ok(Self { map })
    }

    /// Creates a new, empty `RelationshipMap`.
    pub fn new_empty() -> Self {
        Self { map: HashMap::new() }
    }

    /// Copies the same memberships into detached transient storage, preserving IDs.
    /// Use independent-source cloning only when creating new memberships.
    pub fn clone_for_transient(&self) -> Result<TransientRelationshipMap, HolonError> {
        let mut map = BTreeMap::new();
        for (name, collection) in &self.map {
            let collection = collection
                .read()
                .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?
                .clone_for_transient()?;
            map.insert(name.clone(), Arc::new(RwLock::new(collection)));
        }
        Ok(TransientRelationshipMap::new(map))
    }

    /// Converts to a StagedRelationshipMap.
    ///
    /// Any `TransientReference` entries are intentionally skipped during cloning.
    pub fn clone_for_staged(&self) -> Result<StagedRelationshipMap, HolonError> {
        let mut cloned_map = BTreeMap::new();
        for (name, arc_lock) in self.map.iter() {
            let collection = arc_lock
                .read()
                .map_err(|e| {
                    HolonError::FailedToAcquireLock(format!(
                        "Failed to acquire read lock on holon collection: {}",
                        e
                    ))
                })?
                .clone_for_staged()?; // Skips any TransientReference members
            cloned_map.insert(name.clone(), Arc::new(RwLock::new(collection)));
        }
        Ok(StagedRelationshipMap::new(cloned_map))
    }

    /// Returns a restricted shared read handle for the given relationship.
    /// Returns `None` if the relationship is not found.
    pub fn get_collection_for_relationship(
        &self,
        relationship_name: &RelationshipName,
    ) -> Option<crate::HolonCollectionHandle> {
        self.map.get(relationship_name).cloned().map(crate::HolonCollectionHandle::from_shared)
    }
    /// Inserts a `HolonCollection` into the `RelationshipMap` for the given `relationship_name`.
    pub(crate) fn insert(
        &mut self,
        relationship_name: RelationshipName,
        collection: Arc<RwLock<HolonCollection>>,
    ) {
        self.map.insert(relationship_name, collection);
    }

    /// Gets the amount of relationships in map
    pub fn count(&self) -> usize {
        self.map.len()
    }

    /// Iterates over all relationships in the `RelationshipMap`.
    /// Returns owned name/read-handle pairs; reordering them does not change the map.
    pub fn iter(&self) -> Vec<(RelationshipName, crate::HolonCollectionHandle)> {
        self.map
            .iter()
            .map(|(k, v)| (k.clone(), crate::HolonCollectionHandle::from_shared(Arc::clone(v))))
            .collect()
    }
}

impl ReadableRelationship for RelationshipMap {
    // =====================
    //     CONSTRUCTORS
    // =====================

    /// Since all Holons begin their lifecylce as Transient, so too does their relationship_map.
    fn clone_for_new_source(&self) -> Result<TransientRelationshipMap, HolonError> {
        let mut cloned_map = BTreeMap::new();
        for (name, arc_lock) in self.map.iter() {
            let cloned_collection = arc_lock
                .read()
                .map_err(|e| {
                    HolonError::FailedToAcquireLock(format!(
                        "Failed to acquire read lock on holon collection: {}",
                        e
                    ))
                })?
                .clone_for_new_source()?;
            cloned_map.insert(name.clone(), Arc::new(RwLock::new(cloned_collection)));
        }
        Ok(TransientRelationshipMap::new(cloned_map))
    }

    // ====================
    //    DATA ACCESSORS
    // ====================

    fn get_related_holons(
        &self,
        relationship_name: &RelationshipName,
    ) -> crate::HolonCollectionHandle {
        crate::HolonCollectionHandle::from_shared(
            if let Some(arc_lock) = self.map.get(relationship_name) {
                Arc::clone(arc_lock)
            } else {
                Arc::new(RwLock::new(HolonCollection::new_staged()))
            },
        )
    }
}

// --- RelationshipMap states that it should not be serialized ---
// // Implement Serialize for RelationshipMap
// impl Serialize for RelationshipMap {
//     fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
//     where
//         S: serde::Serializer,
//     {
//         let mut serializable_map = HashMap::new();
//         for (key, arc_lock) in &self.map {
//             let coll = arc_lock.read().map_err(|e| {
//                 serde::ser::Error::custom(format!(
//                     "Failed to acquire read lock on holon collection: {}",
//                     e
//                 ))
//             })?;
//             serializable_map.insert(key.clone(), coll.clone());
//         }
//         serializable_map.serialize(serializer)
//     }
// }
//
// // Implement Deserialize for RelationshipMap
// impl<'de> Deserialize<'de> for RelationshipMap {
//     fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
//     where
//         D: serde::Deserializer<'de>,
//     {
//         let deserialized_map: HashMap<RelationshipName, HolonCollection> =
//             HashMap::deserialize(deserializer)?;
//         let wrapped_map: HashMap<_, _> = deserialized_map
//             .into_iter()
//             .map(|(key, value)| (key, Arc::new(RwLock::new(value))))
//             .collect();
//
//         Ok(RelationshipMap { map: wrapped_map })
//     }
// }

impl From<StagedRelationshipMap> for RelationshipMap {
    fn from(staged: StagedRelationshipMap) -> Self {
        // Ownership is transferred; cloning the staged map has already detached its values.
        Self::new(staged.map.into_iter().collect())
    }
}

impl From<TransientRelationshipMap> for RelationshipMap {
    fn from(transient: TransientRelationshipMap) -> Self {
        Self::new(transient.map.into_iter().collect())
    }
}
