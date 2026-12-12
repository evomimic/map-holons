use core::fmt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::slice::Iter;
use std::vec::IntoIter;
use tracing::warn;

use super::holon::state::AccessType;
use crate::reference_layer::{HolonReference, ReadableHolon};
use base_types::{MapInteger, MapString};
use core_types::HolonError;
use std::sync::atomic::{AtomicU64, Ordering};

/// Opaque discriminator meaningful only with its source, relationship and target anchor.
#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[serde(transparent)]
pub struct OccurrenceId(String);

impl OccurrenceId {
    fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(format!("{:016x}", NEXT.fetch_add(1, Ordering::Relaxed)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Eq, PartialEq)]
pub enum CollectionState {
    Immutable, // sealed derived transient collection; never persisted
    Fetched,   // links have been fetched from the persistent store for this collection
    Transient, // this is the target of a transient relationship and no links should be created
    Staged,    // the links for this collection have not been persisted
    Saved,     // a staged collection for which SmartLinks have been successfully committed
    Abandoned, // a previously staged collection that was abandoned prior to being committed
}

impl fmt::Display for CollectionState {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            CollectionState::Immutable => write!(f, "Immutable"),
            CollectionState::Fetched => write!(f, "Fetched"),
            CollectionState::Transient => write!(f, "Transient"),
            CollectionState::Staged => write!(f, "Staged"),
            CollectionState::Saved => write!(f, "Saved"),
            CollectionState::Abandoned => write!(f, "Abandoned"),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct HolonCollection {
    state: CollectionState,
    members: Vec<HolonReference>,
    occurrence_ids: Option<Vec<OccurrenceId>>,
    keyed_index: BTreeMap<MapString, usize>, // usize is an index into the members vector
}

impl HolonCollection {
    // CONSTRUCTORS //

    pub fn new_existing() -> Self {
        HolonCollection {
            state: CollectionState::Fetched,
            members: Vec::new(),
            occurrence_ids: None,
            keyed_index: BTreeMap::new(),
        }
    }

    pub fn new_saved() -> Self {
        HolonCollection {
            state: CollectionState::Saved,
            members: Vec::new(),
            occurrence_ids: None,
            keyed_index: BTreeMap::new(),
        }
    }

    pub fn new_staged() -> Self {
        HolonCollection {
            state: CollectionState::Staged,
            members: Vec::new(),
            occurrence_ids: None,
            keyed_index: BTreeMap::new(),
        }
    }

    pub fn new_transient() -> Self {
        HolonCollection {
            state: CollectionState::Transient,
            members: Vec::new(),
            occurrence_ids: None,
            keyed_index: BTreeMap::new(),
        }
    }

    /// Copies a view into transient storage without creating new membership.
    pub(crate) fn clone_for_transient(&self) -> Result<Self, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let mut collection = self.clone();
        collection.state = CollectionState::Transient;
        Ok(collection)
    }

    pub fn clone_for_new_source(&self) -> Result<Self, HolonError> {
        let mut collection = self.clone_for_transient()?;
        collection.renew_occurrence_ids();
        Ok(collection)
    }

    /// A newly authored source has its own occurrences even when all endpoints are copied.
    pub(crate) fn renew_occurrence_ids(&mut self) {
        if let Some(ids) = &mut self.occurrence_ids {
            let mut used: HashSet<_> = ids.iter().cloned().collect();
            for id in ids {
                loop {
                    let fresh = OccurrenceId::fresh();
                    if used.insert(fresh.clone()) {
                        *id = fresh;
                        break;
                    }
                }
            }
        }
    }

    /// Does not retain members that are TransientReference.
    pub fn clone_for_staged(&self) -> Result<Self, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let mut collection = HolonCollection::new_staged();
        if self.occurrence_ids.is_some() {
            collection.occurrence_ids = Some(Vec::new());
        }
        for (index, reference) in self.members.iter().enumerate() {
            if !reference.is_transient() {
                let retained_index = collection.members.len();
                if let Some(key) = reference.key()? {
                    collection.keyed_index.insert(key, retained_index);
                }
                collection.members.push(reference.clone());
                if let (Some(ids), Some(retained)) =
                    (&self.occurrence_ids, &mut collection.occurrence_ids)
                {
                    retained.push(ids[index].clone());
                }
            }
        }

        Ok(collection)
    }

    // METHODS //

    pub fn from_parts(
        state: CollectionState,
        members: Vec<HolonReference>,
        keyed_index: BTreeMap<MapString, usize>,
    ) -> Result<Self, HolonError> {
        Self::try_from_parts(state, members, None, keyed_index)
    }

    /// Reconstructs membership without inventing or dropping occurrence identity.
    pub fn try_from_parts(
        state: CollectionState,
        members: Vec<HolonReference>,
        occurrence_ids: Option<Vec<OccurrenceId>>,
        keyed_index: BTreeMap<MapString, usize>,
    ) -> Result<Self, HolonError> {
        if keyed_index.values().any(|index| *index >= members.len()) {
            return Err(HolonError::InvalidParameter(
                "collection key index is out of bounds".into(),
            ));
        }
        if let Some(ids) = &occurrence_ids {
            if ids.len() != members.len() || ids.iter().any(|id| id.0.is_empty()) {
                return Err(HolonError::InvalidParameter(
                    "misaligned or empty occurrence identity".into(),
                ));
            }
            let mut seen = HashSet::with_capacity(ids.len());
            for (id, target) in ids.iter().zip(&members) {
                if !seen.insert((id, target)) {
                    return Err(HolonError::InvalidParameter(
                        "duplicate scoped occurrence identity".into(),
                    ));
                }
            }
        }
        Ok(Self { state, members, occurrence_ids, keyed_index })
    }

    pub fn occurrence_ids(&self) -> Option<&[OccurrenceId]> {
        self.occurrence_ids.as_deref()
    }

    /// Initializes required membership identity once; retries retain assigned values.
    pub(crate) fn require_occurrence_ids(&mut self) {
        if self.occurrence_ids.is_none() {
            self.occurrence_ids =
                Some((0..self.members.len()).map(|_| OccurrenceId::fresh()).collect());
        }
    }

    fn fresh_discriminator(existing: &[OccurrenceId]) -> OccurrenceId {
        loop {
            let id = OccurrenceId::fresh();
            if !existing.contains(&id) {
                return id;
            }
        }
    }

    fn append_member(&mut self, reference: HolonReference) {
        if let Some(ids) = &mut self.occurrence_ids {
            ids.push(Self::fresh_discriminator(ids));
        }
        self.members.push(reference);
    }

    fn retain_members(&mut self, mut keep: impl FnMut(&HolonReference) -> bool) {
        if self.occurrence_ids.is_none() {
            self.members.retain(keep);
            return;
        }
        let selected: Vec<_> = self.members.iter().map(&mut keep).collect();
        let mut index = 0;
        self.members.retain(|_| {
            let keep = selected[index];
            index += 1;
            keep
        });
        if let Some(ids) = &mut self.occurrence_ids {
            let mut index = 0;
            ids.retain(|_| {
                let keep = selected[index];
                index += 1;
                keep
            });
        }
    }

    /// Checks if requested `access_type` is acceptable given the collection's current `state`.
    /// If not, returns `NotAccessible` error
    pub fn is_accessible(&self, access_type: AccessType) -> Result<(), HolonError> {
        match self.state {
            CollectionState::Immutable => match access_type {
                AccessType::Read | AccessType::Clone => Ok(()),
                _ => Err(HolonError::NotAccessible(format!("{access_type:?}"), "Immutable".into())),
            },
            CollectionState::Fetched => match access_type {
                AccessType::Read | AccessType::Write | AccessType::Commit => Ok(()), // Write access to cached Holons are ok, Commit is a no op
                AccessType::Abandon | AccessType::Clone => Err(HolonError::NotAccessible(
                    format!("{:?}", access_type),
                    format!("{:?}", self.state),
                )),
            },
            CollectionState::Transient => match access_type {
                AccessType::Read | AccessType::Write | AccessType::Clone => Ok(()), // Write access to cached Holons are ok, Commit is a no op
                AccessType::Abandon | AccessType::Commit => Err(HolonError::NotAccessible(
                    format!("{:?}", access_type),
                    format!("{:?}", self.state),
                )),
            },
            CollectionState::Staged => match access_type {
                AccessType::Abandon
                | AccessType::Clone
                | AccessType::Commit
                | AccessType::Read
                | AccessType::Write => Ok(()),
            },
            CollectionState::Saved => match access_type {
                AccessType::Commit | AccessType::Read => Ok(()),
                AccessType::Clone | AccessType::Write | AccessType::Abandon => {
                    Err(HolonError::NotAccessible(
                        format!("{:?}", access_type),
                        format!("{:?}", self.state),
                    ))
                }
            },
            CollectionState::Abandoned => match access_type {
                AccessType::Abandon | AccessType::Commit => Ok(()),
                AccessType::Clone | AccessType::Read | AccessType::Write => {
                    Err(HolonError::NotAccessible(
                        format!("{:?}", access_type),
                        format!("{:?}", self.state),
                    ))
                }
            },
        }
    }
    /// Seals a derived collection without changing the lifecycle of its targets.
    pub fn mark_as_immutable(&mut self) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Read)?;
        self.state = CollectionState::Immutable;
        Ok(())
    }

    pub fn mark_as_staged(&mut self) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;

        self.state = CollectionState::Staged;

        Ok(())
    }

    pub fn keyed_index(&self) -> BTreeMap<MapString, usize> {
        self.keyed_index.clone()
    }

    /// Returns the current state of the HolonCollection.
    ///
    /// # Semantics
    /// The state indicates the lifecycle stage of the collection, such as whether it has been fetched
    /// from the persistent store, staged for changes, saved after committing changes, or abandoned.
    ///
    /// # Usage
    /// Use this method to inspect the current state of the collection. DO NOT use this method to
    /// make decisions about whether certain operations (e.g., reading, writing, committing) are
    /// permissible. Use `is_accessible()` for this purpose instead.
    pub fn get_state(&self) -> CollectionState {
        self.state.clone()
    }

    /// Returns a reference to the vector of HolonReference members in the collection.
    ///
    /// # Semantics
    /// The members represent individual holons that are part of this collection. Each member is a
    /// reference to a Holon, which can be either staged or saved.
    ///
    /// # Usage
    /// Use this method for read-only access to the members of this collection for iteration,
    /// inspection, or performing bulk operations. This method does not clone the members,
    /// thus avoiding unnecessary copying.

    pub fn get_members(&self) -> &Vec<HolonReference> {
        &self.members
    }
}

impl HolonCollection {
    /// Adds the supplied HolonReferences to this holon collection and updates the keyed_index
    /// accordingly. Currently, this method requires a `context`. Use `add_reference_with_key()` to
    /// add individual references without requiring `context` when the key is known.
    pub fn add_references(&mut self, holons: Vec<HolonReference>) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;

        let entries = holons
            .into_iter()
            .map(|reference| {
                let key = reference.key()?;
                Ok((reference, key))
            })
            .collect::<Result<Vec<_>, HolonError>>()?;
        self.add_references_with_keys(entries)
    }

    /// Adds the supplied HolonReference to this holon collection and updates the keyed_index
    /// according to the supplied key. This allows the collection to be populated when key is
    /// known and context may not be available.
    pub fn add_reference_with_key(
        &mut self,
        key: Option<&MapString>,
        reference: &HolonReference,
    ) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;

        // The new element will be appended at this index.
        let index = self.members.len();
        self.append_member(reference.clone());
        if let Some(key) = key {
            self.keyed_index.insert(key.clone(), index);
        }
        Ok(())
    }

    /// Adds references using precomputed keys, avoiding any key lookups during mutation.
    pub fn add_references_with_keys(
        &mut self,
        entries: Vec<(HolonReference, Option<MapString>)>,
    ) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;

        // A batch builds this set once, avoiding a scan of all prior IDs per member.
        // Imported discriminators may overlap this process's allocator, so check them too.
        let mut used: HashSet<_> = self.occurrence_ids.iter().flatten().cloned().collect();
        for (reference, key_opt) in entries {
            let index = self.members.len();
            if let Some(ids) = &mut self.occurrence_ids {
                loop {
                    let id = OccurrenceId::fresh();
                    if used.insert(id.clone()) {
                        ids.push(id);
                        break;
                    }
                }
            }
            self.members.push(reference);

            if let Some(key) = key_opt {
                if let Some(&_existing) = self.keyed_index.get(&key) {
                    warn!("Duplicate holons with key {:#?}", key.0.clone());
                } else {
                    self.keyed_index.insert(key, index);
                }
            }
        }

        Ok(())
    }

    pub fn get_count(&self) -> MapInteger {
        MapInteger(self.members.len() as i64)
    }

    pub fn get_by_index(&self, index: usize) -> Result<HolonReference, HolonError> {
        if index < self.members.len() {
            Ok(self.members[index].clone())
        } else {
            Err(HolonError::IndexOutOfRange(format!("Index {} is out of bounds", index)))
        }
    }

    pub fn get_by_key(&self, key: &MapString) -> Result<Option<HolonReference>, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let index: Option<&usize> = self.keyed_index.get(key);
        if let Some(index) = index {
            Ok(Some(self.members[*index].clone()))
        } else {
            Ok(None)
        }
    }

    pub fn remove_references(&mut self, holons: Vec<HolonReference>) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;

        let entries = holons
            .into_iter()
            .map(|reference| {
                let key = reference.key()?;
                Ok((reference, key))
            })
            .collect::<Result<Vec<_>, HolonError>>()?;
        self.remove_references_with_keys(entries)
    }

    /// Removes references using precomputed keys, rebuilding the keyed index without holon lookups.
    pub fn remove_references_with_keys(
        &mut self,
        entries: Vec<(HolonReference, Option<MapString>)>,
    ) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;

        // Build a lookup of existing keys to their holon references so we can
        // rebuild the keyed index without calling `key(context)`.
        let mut reference_keys: Vec<(HolonReference, MapString)> = Vec::new();
        for (key, idx) in &self.keyed_index {
            if let Some(member) = self.members.get(*idx) {
                reference_keys.push((member.clone(), key.clone()));
            }
        }

        // Remove the specified references and drop keyed entries for them.
        for (holon, key_opt) in entries {
            self.retain_members(|x| x != &holon);
            if let Some(key) = key_opt {
                self.keyed_index.remove(&key);
            } else if let Some((_, k)) = reference_keys.iter().find(|(h, _)| h == &holon) {
                // If no key was provided, try to remove by matching the reference.
                self.keyed_index.remove(k);
            }
        }

        // Rebuild keyed_index to reflect the new ordering.
        self.keyed_index.clear();
        for (new_idx, member) in self.members.iter().enumerate() {
            if let Some((_, key)) = reference_keys.iter().find(|(h, _)| h == member) {
                self.keyed_index.insert(key.clone(), new_idx);
            }
        }

        Ok(())
    }
}
// Owned iteration
impl IntoIterator for HolonCollection {
    type Item = HolonReference;
    type IntoIter = IntoIter<HolonReference>;

    fn into_iter(self) -> Self::IntoIter {
        self.members.into_iter()
    }
}

// Iteration by reference
impl<'a> IntoIterator for &'a HolonCollection {
    type Item = &'a HolonReference;
    type IntoIter = Iter<'a, HolonReference>;

    fn into_iter(self) -> Self::IntoIter {
        self.members.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::test_support::build_context;
    use crate::HolonCollectionHandle;
    use std::sync::{Arc, RwLock};

    #[test]
    fn filtered_transfer_preserves_ids_and_keyless_member_offsets() -> Result<(), HolonError> {
        let context = build_context();
        let transient = context.mutation().new_holon(None)?;
        let first = context.mutation().stage_new_holon(context.mutation().new_holon(None)?)?;
        let keyed = context
            .mutation()
            .stage_new_holon(context.mutation().new_holon(Some(MapString("keyed".into())))?)?;
        let mut collection = HolonCollection::new_transient();
        collection.require_occurrence_ids();
        collection.add_references_with_keys(vec![
            (transient.into(), None),
            (first.into(), None),
            (keyed.into(), Some(MapString("keyed".into()))),
        ])?;
        let staged = collection.clone_for_staged()?;
        assert_eq!(staged.get_members().len(), 2);
        assert_eq!(staged.occurrence_ids(), Some(&collection.occurrence_ids().unwrap()[1..]));
        assert_eq!(staged.keyed_index()[&MapString("keyed".into())], 1);
        use crate::core_shared_objects::{ReadableRelationship, TransientRelationshipMap};
        let name = core_types::RelationshipName("Members".into());
        let map = TransientRelationshipMap::from_collections(BTreeMap::from([(
            name.clone(),
            collection,
        )]))?;
        let original_view = map.get_related_holons(&name);
        let transferred = map.to_staged()?;
        assert_eq!(transferred.get_related_holons(&name).snapshot()?, staged);
        assert_eq!(original_view.read()?.get_state(), CollectionState::Transient);
        assert_eq!(original_view.read()?.get_members().len(), 3);
        Ok(())
    }

    #[test]
    fn independent_clone_refreshes_ids_but_view_copy_does_not() -> Result<(), HolonError> {
        let context = build_context();
        let reference = context.mutation().new_holon(None)?;
        let mut collection = HolonCollection::new_transient();
        collection.require_occurrence_ids();
        collection.add_reference_with_key(None, &reference.into())?;
        assert_eq!(collection.clone().occurrence_ids(), collection.occurrence_ids());
        assert_eq!(collection.clone_for_transient()?.occurrence_ids(), collection.occurrence_ids());
        assert_ne!(
            collection.clone_for_new_source()?.occurrence_ids(),
            collection.occurrence_ids()
        );
        Ok(())
    }

    #[test]
    fn retained_model_materialization_preserves_ids_while_source_cloning_refreshes_them(
    ) -> Result<(), HolonError> {
        use crate::core_shared_objects::transient_holon_manager::ToHolonCloneModel;
        use crate::WritableHolon;
        use type_names::ToRelationshipName;
        let context = build_context();
        let mut source = context.mutation().new_holon(None)?;
        let target: HolonReference = context.mutation().new_holon(None)?.into();
        source.prepare_relationship_occurrence_identity(&"Members".to_relationship_name())?;
        source.add_related_holons("Members", vec![target.clone()])?;
        let original = source.related_holons("Members")?.snapshot()?;
        let transferred = context.new_transient_from_clone_model(source.holon_clone_model()?)?;
        assert_eq!(
            transferred.related_holons("Members")?.snapshot()?.occurrence_ids(),
            original.occurrence_ids()
        );
        let cloned = context.clone_holon(&source.into())?;
        let cloned = cloned.related_holons("Members")?.snapshot()?;
        assert_ne!(cloned.occurrence_ids(), original.occurrence_ids());
        assert_eq!(cloned.get_members(), &vec![target]);
        Ok(())
    }

    #[test]
    fn identity_validation_is_target_scoped_and_checks_alignment() -> Result<(), HolonError> {
        let context = build_context();
        let first: HolonReference = context.mutation().new_holon(None)?.into();
        let second: HolonReference = context.mutation().new_holon(None)?.into();
        let id = OccurrenceId("shared-discriminator".into());
        assert!(HolonCollection::try_from_parts(
            CollectionState::Transient,
            vec![first.clone(), second],
            Some(vec![id.clone(), id.clone()]),
            BTreeMap::new()
        )
        .is_ok());
        assert!(HolonCollection::try_from_parts(
            CollectionState::Transient,
            vec![first.clone(), first.clone()],
            Some(vec![id.clone(), id.clone()]),
            BTreeMap::new()
        )
        .is_err());
        assert!(HolonCollection::try_from_parts(
            CollectionState::Transient,
            vec![first.clone()],
            Some(Vec::new()),
            BTreeMap::new()
        )
        .is_err());
        assert!(HolonCollection::try_from_parts(
            CollectionState::Transient,
            vec![first],
            None,
            BTreeMap::from([(MapString("bad".into()), 1)])
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn local_all_related_reads_are_detached_and_map_clones_cannot_edit_source(
    ) -> Result<(), HolonError> {
        use crate::core_shared_objects::{ReadableRelationship, TransientRelationshipMap};
        use crate::WritableHolon;
        let context = build_context();
        let mut source = context.mutation().new_holon(None)?;
        let target: HolonReference = context.mutation().new_holon(None)?.into();
        let name = core_types::RelationshipName("Members".into());
        source.prepare_relationship_occurrence_identity(&name)?;
        source.add_related_holons("Members", vec![target.clone()])?;
        let named = source.related_holons("Members")?;
        let all = source.all_related_holons()?;
        let lookup = all.get_collection_for_relationship(&name).unwrap();
        let iterated = all.iter().into_iter().find(|(key, _)| key == &name).unwrap().1;
        let original_ids = named.snapshot()?.occurrence_ids().unwrap().to_vec();
        let transferred = all.clone_for_transient()?;
        assert_eq!(
            transferred.get_related_holons(&name).read()?.occurrence_ids(),
            Some(original_ids.as_slice())
        );
        let mut detached = lookup.snapshot()?;
        detached.add_reference_with_key(None, &target)?;
        assert_eq!(named.read()?.get_count(), MapInteger(1));
        source.add_related_holons("Members", vec![target.clone()])?;
        assert_eq!(named.read()?.get_count(), MapInteger(2));
        assert_eq!(lookup.read()?.get_count(), MapInteger(1));
        assert_eq!(iterated.read()?.occurrence_ids(), Some(original_ids.as_slice()));
        let map = TransientRelationshipMap::from_collections(BTreeMap::from([(
            name.clone(),
            lookup.snapshot()?,
        )]))?;
        let mut clone = map.clone();
        clone.add_related_holons(name.clone(), vec![target])?;
        assert_eq!(map.get_related_holons(&name).read()?.get_count(), MapInteger(1));
        assert_eq!(clone.get_related_holons(&name).read()?.get_count(), MapInteger(2));
        Ok(())
    }

    #[test]
    fn removal_preserves_alignment_and_read_snapshot_is_detached() -> Result<(), HolonError> {
        let context = build_context();
        let first: HolonReference = context.mutation().new_holon(None)?.into();
        let second: HolonReference = context.mutation().new_holon(None)?.into();
        let mut collection = HolonCollection::new_transient();
        collection.require_occurrence_ids();
        collection.add_references_with_keys(vec![
            (first.clone(), None),
            (second.clone(), Some(MapString("second".into()))),
        ])?;
        let retained = collection.occurrence_ids().unwrap()[1].clone();
        collection.remove_references_with_keys(vec![(first.clone(), None)])?;
        assert_eq!(collection.occurrence_ids(), Some([retained].as_slice()));
        assert_eq!(collection.keyed_index()[&MapString("second".into())], 0);
        let shared = Arc::new(RwLock::new(collection));
        let read = HolonCollectionHandle::from_shared(shared.clone());
        let mut snapshot = read.snapshot()?;
        snapshot.add_reference_with_key(None, &first)?;
        assert_eq!(read.read()?.get_members(), &vec![second]);
        assert_eq!(snapshot.get_members().len(), 2);
        shared.write().unwrap().add_reference_with_key(None, &first)?;
        assert_eq!(read.read()?.get_members().len(), 2);
        Ok(())
    }
}
