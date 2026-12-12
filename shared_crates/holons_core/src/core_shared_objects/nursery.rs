use super::{
    holon_pool::{HolonPool, StagedHolonPool},
    nursery_access_internal::NurseryAccessInternal,
    transient_holon_manager::ToHolonCloneModel,
    Holon,
};
use crate::core_shared_objects::transactions::{
    TransactionContext, TransactionContextHandle, TxId,
};
use crate::{
    core_shared_objects::{holon::StagedState, StagedHolon},
    reference_layer::{HolonStagingBehavior, StagedReference, TransientReference},
    HolonReference, NurseryAccess, SmartReference, WritableHolon,
};
use base_types::{BaseValue, MapString};
use core_types::{HolonError, HolonId, LocalId, TemporaryId};
use std::{
    any::Any,
    sync::{Arc, RwLock, Weak},
};
use type_names::CorePropertyTypeName;

#[derive(Clone, Debug)]
pub struct Nursery {
    tx_id: TxId,
    context: Weak<TransactionContext>,
    // `StagedHolonPool` is a typed wrapper over the generic `HolonPool`; entries are
    // intentionally stored as `Holon::Staged` to preserve a single pool abstraction.
    staged_holons: Arc<RwLock<StagedHolonPool>>,
}

// The Nursery uses `Arc<RwLock<StagedHolonPool>>` to allow thread-safe mutation of staged holons.
// Each holon is stored in a `HolonPool`, where Holons are individually wrapped in `Arc<RwLock<Holon>>`.
// This structure allows:
//
// - Shared concurrent reads across threads (e.g. for base key lookups)
// - Exclusive mutation when staging or clearing
// - Safe export/import of holons via a runtime `HolonPool`
// - Isolation of each staged holon for commit preparation, minimizing lock contention.
//
// All read/write access to the staged pool is explicitly scoped to avoid lock poisoning or panic scenarios.
impl Nursery {
    // /// Creates a new Nursery with an empty HolonPool
    pub fn new(tx_id: TxId, context: Weak<TransactionContext>) -> Self {
        Self { tx_id, context, staged_holons: Arc::new(RwLock::new(StagedHolonPool::new())) }
    }

    /// Stages a new holon.
    ///
    /// # Arguments
    /// * `holon` - A reference to the holon to be staged.
    ///
    /// # Returns
    /// The TemporaryId, which is used a unique identifier.
    fn stage_holon(&self, holon: StagedHolon) -> Result<TemporaryId, HolonError> {
        self.require_context()?.ensure_staging_allowed()?;
        let mut pool = self.staged_holons.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on staged_holons: {}",
                e
            ))
        })?;
        let id = pool.pool.insert_holon(Holon::Staged(holon))?;
        Ok(id)
    }

    pub(super) fn committed_registration(
        &self,
        source: &LocalId,
    ) -> Result<Option<TemporaryId>, HolonError> {
        self.staged_holons
            .read()
            .map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?
            .registration(source, true)
    }

    /// Provides exclusive access during transaction-level pool adoption.
    pub(super) fn with_staged_pool(
        &self,
        update: impl FnOnce(&mut StagedHolonPool) -> Result<(), HolonError>,
    ) -> Result<(), HolonError> {
        let mut pool = self
            .staged_holons
            .write()
            .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
        update(&mut pool)
    }

    /// This function converts a TemporaryId into a StagedReference.
    /// Returns HolonError::HolonNotFound if id is not present in the holon pool.
    pub(super) fn to_validated_staged_reference(
        &self,
        id: &TemporaryId,
    ) -> Result<StagedReference, HolonError> {
        // Validate that this id exists in the nursery's staged pool.
        let _ = self.get_holon_by_id(id)?;

        let transaction_handle = self.require_handle()?;
        Ok(StagedReference::from_temporary_id(transaction_handle, id))
    }

    fn require_handle(&self) -> Result<TransactionContextHandle, HolonError> {
        let context = self.context.upgrade().ok_or_else(|| {
            HolonError::ServiceNotAvailable(format!(
                "TransactionContext (tx_id={})",
                self.tx_id.value()
            ))
        })?;

        debug_assert_eq!(
            context.tx_id(),
            self.tx_id,
            "Nursery context tx_id mismatch: context={} nursery={}",
            context.tx_id().value(),
            self.tx_id.value()
        );

        // Extra runtime guard for non-debug builds.
        if context.tx_id() != self.tx_id {
            return Err(HolonError::CrossTransactionReference {
                reference_kind: "Nursery".to_string(),
                reference_id: format!("TxId={}", self.tx_id.value()),
                reference_tx: self.tx_id.value(),
                context_tx: context.tx_id().value(),
            });
        }

        Ok(TransactionContextHandle::new(context))
    }

    fn require_context(&self) -> Result<Arc<TransactionContext>, HolonError> {
        self.context.upgrade().ok_or_else(|| {
            HolonError::ServiceNotAvailable(format!(
                "TransactionContext (tx_id={})",
                self.tx_id.value()
            ))
        })
    }
}

impl NurseryAccess for Nursery {
    /// Retrieves a staged holon by index.
    fn get_holon_by_id(&self, id: &TemporaryId) -> Result<Arc<RwLock<Holon>>, HolonError> {
        let pool = self.staged_holons.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged_holons: {}",
                e
            ))
        })?;
        pool.get_holon_by_id(id)
    }
}

impl HolonStagingBehavior for Nursery {
    // Caller is assuming there is only one, returns duplicate error if multiple.
    fn get_staged_holon_by_base_key(&self, key: &MapString) -> Result<StagedReference, HolonError> {
        let mut matches = self.get_staged_holons_by_base_key(key)?;
        if matches.len() > 1 {
            return Err(HolonError::DuplicateError("Holons".into(), format!("key: {key}")));
        }
        matches.pop().ok_or_else(|| HolonError::HolonNotFound(format!("for key: {key}")))
    }

    fn get_staged_holons_by_base_key(
        &self,
        key: &MapString,
    ) -> Result<Vec<StagedReference>, HolonError> {
        let handle = self.require_handle()?;
        let pool = self
            .staged_holons
            .read()
            .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
        let mut references = Vec::new();
        for id in pool.get_ids_by_base_key(key)? {
            let entry = pool.get_holon_by_id(id)?;
            let holon =
                entry.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
            if matches!(&*holon, Holon::Staged(staged) if staged.staged_state() != &StagedState::Abandoned)
            {
                references.push(StagedReference::from_temporary_id(handle.clone(), id));
            }
        }
        if references.is_empty() {
            return Err(HolonError::HolonNotFound(format!("for key: {key}")));
        }
        Ok(references)
    }

    /// Does a lookup by full (unique) key on staged holons.
    fn get_staged_holon_by_versioned_key(
        &self,
        key: &MapString,
    ) -> Result<StagedReference, HolonError> {
        let pool = self.staged_holons.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged_holons: {}",
                e
            ))
        })?;
        let id = pool.get_id_by_versioned_key(key)?;
        self.to_validated_staged_reference(&id)
    }

    fn staged_count(&self) -> Result<i64, HolonError> {
        let count = self
            .staged_holons
            .read()
            .map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on staged_holons: {}",
                    e
                ))
            })?
            .len() as i64;
        Ok(count)
    }

    fn stage_new_holon(
        &self,
        transient_reference: TransientReference,
    ) -> Result<StagedReference, HolonError> {
        // Staging preserves the transaction's authored transient input so
        // Commit can validate it later, after descriptors have been attached.
        let staged_holon =
            StagedHolon::new_from_clone_model(transient_reference.raw_holon_clone_model()?)?;
        let new_id = self.stage_holon(staged_holon)?;
        let mut staged_reference = self.to_validated_staged_reference(&new_id)?;
        staged_reference.populate_defaults()?;
        Ok(staged_reference)
    }

    /// Stage a new holon by cloning an existing holon, with a new key and
    /// *without* maintaining lineage to the original.
    fn stage_new_from_clone(
        &self,
        original_holon: HolonReference,
        new_key: MapString,
    ) -> Result<StagedReference, HolonError> {
        // Clone into a transient holon
        let mut cloned_transient = self.require_context()?.clone_holon(&original_holon)?;

        // Overwrite the Key property on the clone
        let key_prop = CorePropertyTypeName::Key.as_property_name();
        cloned_transient.with_property_value(key_prop, BaseValue::StringValue(new_key))?;

        // Clear the inherited lineage: this is a new holon, not a new version of the source.
        cloned_transient.reset_original_id()?;

        // Stage the cloned holon
        let mut cloned_staged = self.stage_new_holon(cloned_transient)?;

        // Explicitly clear predecessor for "from clone" semantics
        cloned_staged.with_predecessor(None)?;

        Ok(cloned_staged)
    }

    /// Stage an existing holon for possible version-producing or graph-only mutation.
    /// Records the exact saved source as untouched ancestry, persisted only if a new version is published.
    fn stage_new_version(
        &self,
        current_version: SmartReference,
    ) -> Result<StagedReference, HolonError> {
        let source_local_id = match current_version.holon_id() {
            HolonId::Local(local_id) => local_id,
            HolonId::External(_) => {
                return Err(HolonError::InvalidParameter(
                    "stage_new_version requires a local persisted holon".to_string(),
                ))
            }
        };

        let context = self.require_context()?;
        context.ensure_staging_allowed()?;
        if !current_version.space_read_handle().same_space(&context.space_read_handle()) {
            return Err(HolonError::InvalidParameter(
                "stage_new_version requires a saved source in the transaction's Space".into(),
            ));
        }
        let handle = self.require_handle()?;
        {
            let pool = self
                .staged_holons
                .read()
                .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
            if let Some(id) = pool.registration(&source_local_id, false)? {
                return Ok(StagedReference::from_temporary_id(handle, &id));
            }
        }

        // Snapshot exactly the saved state. Default edits use the normal write API
        // so constructing an update never implicitly requires successor permission.
        // Read through the reference layer outside the Nursery lock.
        let mut staged_holon = StagedHolon::new_for_update_from_clone_model(
            current_version.holon_clone_model()?,
            source_local_id.clone(),
        )?;
        staged_holon.record_staging_predecessor(current_version)?;

        let mut pool = self
            .staged_holons
            .write()
            .map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
        let id = match pool.registration(&source_local_id, false)? {
            Some(id) => id,
            None => pool.insert_update(source_local_id, staged_holon)?,
        };
        Ok(StagedReference::from_temporary_id(handle, &id))
    }
}

impl NurseryAccessInternal for Nursery {
    fn as_any(&self) -> &dyn Any {
        self
    }

    /// Clears all staged holons.
    fn clear_stage(&self) -> Result<(), HolonError> {
        // Failure to acquire the lock is propagated as an error rather than panicking.
        let mut guard = self.staged_holons.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on staged_holons: {}",
                e
            ))
        })?;
        *guard = StagedHolonPool::new();
        Ok(())
    }

    fn get_id_by_versioned_key(&self, key: &MapString) -> Result<TemporaryId, HolonError> {
        let pool = self.staged_holons.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged_holons: {}",
                e
            ))
        })?;
        pool.get_id_by_versioned_key(key)
    }

    /// Exports the staged holons as a runtime `HolonPool`.
    fn export_staged_holons(&self) -> Result<HolonPool, HolonError> {
        let staged_pool = self.staged_holons.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged_holons: {}",
                e
            ))
        })?;
        Ok(staged_pool.pool.clone())
    }

    /// Replaces the current staged holons with those from the provided `HolonPool`.
    fn import_staged_holons(&self, pool: HolonPool) -> Result<(), HolonError> {
        let mut guard = self.staged_holons.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on staged_holons: {}",
                e
            ))
        })?;
        *guard = pool.try_into()?;
        Ok(())
    }

    /// Returns a reference-layer view of all staged holons as `StagedReference`s.
    ///
    /// This is the main entry for the commit pipeline and avoids exposing
    /// the underlying HolonPool or `Arc<RwLock<Holon>>` handles.
    fn get_staged_references(&self) -> Result<Vec<StagedReference>, HolonError> {
        let transaction_handle = self.require_handle()?;
        let guard = self.staged_holons.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged_holons: {}",
                e
            ))
        })?;
        Ok(guard.get_staged_references(transaction_handle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core_shared_objects::{
            holon::SavedHolon, holon_behavior::ReadableHolonState,
            space_manager::HolonSpaceManager, RelationshipMap, ServiceRoutingPolicy,
        },
        reference_layer::{HolonServiceApi, ReadableHolon},
        HolonCollection,
    };
    use base_types::{BaseValue, MapInteger, MapString};
    use core_types::{PropertyMap, PropertyName, RelationshipName};
    use std::any::Any;
    use type_names::{CorePropertyTypeName, CoreRelationshipTypeName, ToRelationshipName};

    #[derive(Debug)]
    struct StageVersionTestService {
        source_id: LocalId,
        source_holon: SavedHolon,
        source_predecessor_id: Option<LocalId>,
        described: bool,
    }

    impl StageVersionTestService {
        fn descriptor_id() -> LocalId {
            LocalId(vec![201])
        }

        fn described_by_id() -> LocalId {
            LocalId(vec![202])
        }

        fn declared_relationship_type_id() -> LocalId {
            LocalId(vec![203])
        }

        fn fixture_descriptor(&self, id: &LocalId) -> Option<SavedHolon> {
            let (key, type_name) = if id == &Self::descriptor_id() {
                ("saved-source-type", "SavedSource")
            } else if id == &Self::described_by_id() {
                ("saved-source-described-by", "DescribedBy")
            } else if id == &LocalId(vec![204]) {
                ("chapters", "Chapters")
            } else if id == &Self::declared_relationship_type_id() {
                ("DeclaredRelationshipType.RelationshipType", "DeclaredRelationshipType")
            } else {
                return None;
            };

            let mut properties = PropertyMap::new();
            properties.insert(
                CorePropertyTypeName::Key.as_property_name(),
                BaseValue::StringValue(MapString(key.into())),
            );
            properties.insert(
                CorePropertyTypeName::TypeName.as_property_name(),
                BaseValue::StringValue(MapString(type_name.into())),
            );
            properties.insert(
                CorePropertyTypeName::InstanceVersioningAllowed.as_property_name(),
                BaseValue::BooleanValue(base_types::MapBoolean(true)),
            );
            if id == &LocalId(vec![204]) {
                for flag in
                    [CorePropertyTypeName::IsOrdered, CorePropertyTypeName::AllowsDuplicates]
                {
                    properties
                        .insert(flag.as_property_name(), BaseValue::BooleanValue(true.into()));
                }
            }
            Some(SavedHolon::new(id.clone(), properties, None, MapInteger(1)))
        }

        fn related_holons(
            &self,
            context: &Arc<TransactionContext>,
            source_id: &HolonId,
            relationship_name: &RelationshipName,
        ) -> Result<HolonCollection, HolonError> {
            let mut collection = HolonCollection::new_existing();
            let name = relationship_name.to_string();

            if source_id.local_id() == &self.source_id {
                if name == CoreRelationshipTypeName::DescribedBy.as_relationship_name().to_string()
                    && self.described
                {
                    collection.add_references(vec![HolonReference::smart_with_key(
                        context.space_read_handle(),
                        HolonId::Local(Self::descriptor_id()),
                        MapString("saved-source-type".into()),
                    )])?;
                }
                if name == "Chapters" {
                    let chapter = HolonReference::smart_with_key(
                        context.space_read_handle(),
                        HolonId::Local(Self::descriptor_id()),
                        "chapter".into(),
                    );
                    collection.add_references(vec![chapter.clone(), chapter])?;
                    collection.require_occurrence_ids();
                }
                if name == CoreRelationshipTypeName::Predecessor.as_relationship_name().to_string()
                {
                    if let Some(predecessor_id) = &self.source_predecessor_id {
                        collection.add_references(vec![HolonReference::smart_with_key(
                            context.space_read_handle(),
                            HolonId::Local(predecessor_id.clone()),
                            MapString("prior-version".into()),
                        )])?;
                    }
                }
                return Ok(collection);
            }

            if self.described
                && source_id.local_id() == &Self::descriptor_id()
                && name
                    == CoreRelationshipTypeName::InstanceRelationships
                        .as_relationship_name()
                        .to_string()
            {
                collection.add_references(vec![HolonReference::smart_with_key(
                    context.space_read_handle(),
                    HolonId::Local(Self::described_by_id()),
                    MapString("saved-source-described-by".into()),
                )])?;
                collection.add_references(vec![HolonReference::smart_with_key(
                    context.space_read_handle(),
                    HolonId::Local(LocalId(vec![204])),
                    "chapters".into(),
                )])?;
            } else if self.described
                && (source_id.local_id() == &Self::described_by_id()
                    || source_id.local_id() == &LocalId(vec![204]))
                && name == CoreRelationshipTypeName::Extends.as_relationship_name().to_string()
            {
                collection.add_references(vec![HolonReference::smart_with_key(
                    context.space_read_handle(),
                    HolonId::Local(Self::declared_relationship_type_id()),
                    MapString("declared-relationship-type".into()),
                )])?;
            }

            Ok(collection)
        }
    }

    impl HolonServiceApi for StageVersionTestService {
        fn construct_effective_holon_descriptor_internal(
            &self,
            context: &Arc<TransactionContext>,
            target: HolonReference,
        ) -> Result<crate::descriptors::EffectiveHolonDescriptor, HolonError> {
            crate::descriptors::test_support::construct_prepared_fixture(context, target)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }

        fn commit_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _staged_references: &[StagedReference],
        ) -> Result<TransientReference, HolonError> {
            Err(HolonError::NotImplemented("commit_internal".to_string()))
        }

        fn delete_holon_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _local_id: &LocalId,
        ) -> Result<(), HolonError> {
            Err(HolonError::NotImplemented("delete_holon_internal".to_string()))
        }

        fn fetch_all_related_holons_internal(
            &self,
            context: &Arc<TransactionContext>,
            source_id: &HolonId,
        ) -> Result<RelationshipMap, HolonError> {
            let mut relationships = RelationshipMap::new_empty();
            for relationship_name in [
                CoreRelationshipTypeName::DescribedBy.to_relationship_name(),
                "Chapters".to_relationship_name(),
                CoreRelationshipTypeName::Predecessor.to_relationship_name(),
                CoreRelationshipTypeName::InstanceRelationships.to_relationship_name(),
                CoreRelationshipTypeName::Extends.to_relationship_name(),
            ] {
                let collection = self.related_holons(context, source_id, &relationship_name)?;
                if !collection.get_members().is_empty() {
                    relationships.insert(relationship_name, Arc::new(RwLock::new(collection)));
                }
            }
            Ok(relationships)
        }

        fn fetch_holon_internal(
            &self,
            _context: &Arc<TransactionContext>,
            id: &HolonId,
        ) -> Result<Holon, HolonError> {
            if id.local_id() == &self.source_id {
                Ok(Holon::Saved(self.source_holon.clone()))
            } else if let Some(descriptor) = self.fixture_descriptor(id.local_id()) {
                Ok(Holon::Saved(descriptor))
            } else {
                Err(HolonError::HolonNotFound(format!("{:?}", id)))
            }
        }

        fn fetch_related_holons_internal(
            &self,
            context: &Arc<TransactionContext>,
            source_id: &HolonId,
            relationship_name: &RelationshipName,
        ) -> Result<HolonCollection, HolonError> {
            self.related_holons(context, source_id, relationship_name)
        }

        fn get_all_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
        ) -> Result<HolonCollection, HolonError> {
            Err(HolonError::NotImplemented("get_all_holons_internal".to_string()))
        }

        fn load_holons_internal(
            &self,
            _context: &Arc<TransactionContext>,
            _load_set: TransientReference,
        ) -> Result<TransientReference, HolonError> {
            Err(HolonError::NotImplemented("load_holons_internal".to_string()))
        }
    }

    fn stage_version_test_context(
        source_id: LocalId,
        source_holon: SavedHolon,
        source_predecessor_id: Option<LocalId>,
        described: bool,
    ) -> Arc<TransactionContext> {
        let holon_service: Arc<dyn HolonServiceApi> = Arc::new(StageVersionTestService {
            source_id,
            source_holon,
            source_predecessor_id,
            described,
        });
        let space_manager = HolonSpaceManager::new_with_managers(
            None,
            holon_service,
            None,
            ServiceRoutingPolicy::BlockExternal,
        );

        space_manager
            .get_transaction_manager()
            .open_public_transaction(Arc::clone(&space_manager))
            .expect("test transaction should open")
    }

    #[test]
    fn saved_clone_requires_a_descriptor_and_copies_only_declared_relationships(
    ) -> Result<(), HolonError> {
        for described in [false, true] {
            let source_id = LocalId(vec![4, 5, 6]);
            let mut properties = PropertyMap::new();
            properties.insert(
                CorePropertyTypeName::Key.as_property_name(),
                BaseValue::StringValue(MapString("saved-source".into())),
            );
            let source = SavedHolon::new(source_id.clone(), properties, None, MapInteger(1));
            let context = stage_version_test_context(
                source_id.clone(),
                source,
                Some(LocalId(vec![7])),
                described,
            );
            let saved =
                SmartReference::new_from_id(context.space_read_handle(), HolonId::Local(source_id));
            let result = context.clone_holon(&saved.into());
            if described {
                let cloned = result?;
                assert_eq!(
                    cloned
                        .related_holons(CoreRelationshipTypeName::DescribedBy)?
                        .read()
                        .unwrap()
                        .get_members()
                        .len(),
                    1
                );
                // The saved read surface contains Predecessor, which this type does not declare.
                assert!(cloned
                    .related_holons(CoreRelationshipTypeName::Predecessor)?
                    .read()
                    .unwrap()
                    .get_members()
                    .is_empty());
            } else {
                assert!(matches!(result, Err(HolonError::MissingDescribedBy { .. })));
            }
        }
        Ok(())
    }

    #[test]
    fn saved_clone_preserves_history_and_classifies_content_changes() -> Result<(), HolonError> {
        for authored in [None, Some(true)] {
            let source_id = LocalId(vec![4, 5, 6]);
            let mut properties = PropertyMap::new();
            properties.insert(
                CorePropertyTypeName::Key.as_property_name(),
                BaseValue::StringValue(MapString("saved-source".into())),
            );
            if let Some(value) = authored {
                properties.insert(
                    PropertyName(MapString("Enabled".into())),
                    BaseValue::BooleanValue(base_types::MapBoolean(value)),
                );
            }
            let source =
                SavedHolon::new(source_id.clone(), properties.clone(), None, MapInteger(1));
            let context = stage_version_test_context(source_id.clone(), source, None, true);
            let saved =
                SmartReference::new_from_id(context.space_read_handle(), HolonId::Local(source_id));
            let cloned = context.clone_holon(&saved.clone().into())?;
            assert_eq!(
                cloned.property_value("Enabled")?,
                authored.map(|value| BaseValue::BooleanValue(base_types::MapBoolean(value)))
            );
            assert_eq!(saved.into_model()?.property_map, properties);

            let independent = context
                .mutation()
                .stage_new_from_clone(saved.clone().into(), MapString("independent".into()))?;
            assert_eq!(independent.property_value("Enabled")?, cloned.property_value("Enabled")?);
            assert_eq!(saved.into_model()?.property_map, properties);

            let staged = context.mutation().stage_new_version(saved.clone())?;
            assert!(staged.is_in_state(&context, StagedState::ForUpdate)?);
            assert_eq!(staged.property_value("Enabled")?, cloned.property_value("Enabled")?);
            // Check the lifecycle consequence of a subsequent non-definitional edit.
            let rc_holon = staged.get_holon_to_commit(&context)?;
            let mut holon = rc_holon.write().unwrap();
            let Holon::Staged(holon) = &mut *holon else { panic!("expected staged update") };
            holon.note_relationship_mutation(false)?;
            assert_eq!(holon.get_staged_state(), StagedState::ForUpdateGraphOnly);
            assert_eq!(saved.into_model()?.property_map, properties);
        }
        Ok(())
    }

    #[test]
    fn saved_ordered_duplicates_survive_staging_and_get_new_ids_only_for_a_new_source(
    ) -> Result<(), HolonError> {
        let id = LocalId(vec![1, 2, 3]);
        let source = SavedHolon::new(id.clone(), PropertyMap::new(), None, MapInteger(1));
        let context = stage_version_test_context(id.clone(), source, None, true);
        let saved = SmartReference::new_from_id(context.space_read_handle(), HolonId::Local(id));
        let mut update = context.mutation().stage_new_version(saved)?;
        let original = update.related_holons("Chapters")?.snapshot()?;
        let ids = original.occurrence_ids().expect("saved occurrence IDs");
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        {
            let rc = update.get_holon_to_commit(&context)?;
            let mut guard = rc.write().unwrap();
            let Holon::Staged(staged) = &mut *guard else { unreachable!() };
            staged.note_relationship_mutation(false)?;
        }
        assert_eq!(update.related_holons("Chapters")?.read()?.occurrence_ids(), Some(ids));
        update.with_property_value("Title", "successor")?;
        let successor = update.related_holons("Chapters")?.snapshot()?;
        assert_eq!(successor.get_members(), original.get_members());
        assert!(successor.occurrence_ids().unwrap().iter().all(|id| !ids.contains(id)));
        Ok(())
    }

    #[test]
    fn one_candidate_retains_edits_until_abandoned_or_published() -> Result<(), HolonError> {
        let source_id = LocalId(vec![1, 2, 3]);
        let key = MapString("same-key".into());
        let source = SavedHolon::new(
            source_id.clone(),
            PropertyMap::from([(
                CorePropertyTypeName::Key.as_property_name(),
                BaseValue::StringValue(key.clone()),
            )]),
            None,
            MapInteger(1),
        );
        let context = stage_version_test_context(source_id.clone(), source, None, true);
        let saved =
            SmartReference::new_from_id(context.space_read_handle(), HolonId::Local(source_id));
        let mut first = context.mutation().stage_new_version(saved.clone())?;
        first.with_property_value(CorePropertyTypeName::Description, "existing edit")?;
        context.import_staged_holons(context.export_staged_holons()?)?;
        let repeated = context.mutation().stage_new_version(saved.clone())?;
        assert_eq!(repeated.temporary_id(), first.temporary_id());
        assert_eq!(
            repeated.property_value(CorePropertyTypeName::Description)?,
            Some(BaseValue::StringValue("existing edit".into()))
        );
        first.abandon_staged_changes(&context)?;
        let restaged = context.mutation().stage_new_version(saved.clone())?;
        assert_ne!(restaged.temporary_id(), first.temporary_id());
        assert_eq!(restaged.property_value(CorePropertyTypeName::Description)?, None);
        assert_eq!(context.lookup().get_staged_holon_by_base_key(&key)?, restaged);
        assert_eq!(context.staged_references()?.len(), 2);
        {
            let rc = restaged.get_holon_to_commit(&context)?;
            let mut holon = rc.write().unwrap();
            let Holon::Staged(staged) = &mut *holon else { panic!("staged update") };
            staged.to_committed(LocalId(vec![7, 8, 9]))?;
        }
        assert!(restaged.abandon_staged_changes(&context).is_err());
        assert_eq!(context.mutation().stage_new_version(saved)?, restaged);
        assert_eq!(context.staged_references()?.len(), 2);
        Ok(())
    }

    #[test]
    fn constructors_determine_lineage_independently_of_keys() -> Result<(), HolonError> {
        for root in [None, Some(LocalId(vec![4, 5, 6]))] {
            let source_id = LocalId(vec![1, 2, 3]);
            let key = MapString("shared-key".into());
            let source = SavedHolon::new(
                source_id.clone(),
                PropertyMap::from([(
                    CorePropertyTypeName::Key.as_property_name(),
                    BaseValue::StringValue(key.clone()),
                )]),
                root.clone(),
                MapInteger(2),
            );
            let context = stage_version_test_context(source_id.clone(), source, None, true);
            let saved = SmartReference::new_from_id(
                context.space_read_handle(),
                HolonId::Local(source_id.clone()),
            );
            let lineage = crate::LineageIdentity::Saved(HolonId::Local(root.unwrap_or(source_id)));
            assert_eq!(
                crate::LineageIdentity::for_reference(&saved.clone().into(), &context)?,
                lineage
            );

            let mut update = context.mutation().stage_new_version(saved.clone())?;
            assert_eq!(
                crate::LineageIdentity::for_reference(&update.clone().into(), &context)?,
                lineage
            );
            update.with_property_value(CorePropertyTypeName::Key, "new-key")?;
            assert_eq!(update.staged_state()?, StagedState::ForUpdateNewVersion);
            assert_eq!(crate::LineageIdentity::for_reference(&update.into(), &context)?, lineage);

            let create = context
                .mutation()
                .stage_new_holon(context.mutation().new_holon(Some(key.clone()))?)?;
            let other =
                context.mutation().stage_new_from_clone(saved.clone().into(), "other".into())?;
            let clone = context.mutation().stage_new_from_clone(saved.clone().into(), key)?;
            assert_ne!(other.temporary_id(), clone.temporary_id());
            assert_eq!(other.versioned_source_id()?, None);
            assert_eq!(clone.versioned_source_id()?, None);
            assert_eq!(
                context.mutation().stage_new_version(saved)?.staged_state()?,
                StagedState::ForUpdateNewVersion
            );
            for candidate in [&create, &clone] {
                assert_eq!(candidate.staged_state()?, StagedState::ForCreate);
                assert_eq!(
                    crate::LineageIdentity::for_reference(&candidate.into(), &context)?,
                    crate::LineageIdentity::New(candidate.temporary_id())
                );
            }
            assert_ne!(
                crate::LineageIdentity::for_reference(&create.into(), &context)?,
                crate::LineageIdentity::for_reference(&clone.into(), &context)?
            );
        }
        Ok(())
    }

    #[test]
    fn saved_lineage_identity_retains_external_space() -> Result<(), HolonError> {
        use core_types::{ExternalId, OutboundProxyId};

        for original_id in [None, Some(LocalId(vec![7; 39]))] {
            let source_id = LocalId(vec![1; 39]);
            let service = Arc::new(StageVersionTestService {
                source_id: source_id.clone(),
                source_holon: SavedHolon::new(
                    source_id.clone(),
                    PropertyMap::new(),
                    original_id.clone(),
                    MapInteger(2),
                ),
                source_predecessor_id: None,
                described: false,
            });
            let manager = HolonSpaceManager::new_with_managers(
                None,
                service,
                None,
                ServiceRoutingPolicy::Combined,
            );
            let context =
                manager.get_transaction_manager().open_public_transaction(manager.clone())?;
            let mut identities = std::collections::HashSet::new();
            for space in [2, 3] {
                let space_id = OutboundProxyId(LocalId(vec![space; 39]));
                let reference = HolonReference::smart_from_id(
                    context.space_read_handle(),
                    HolonId::External(ExternalId {
                        space_id: space_id.clone(),
                        local_id: source_id.clone(),
                    }),
                );
                let identity = crate::LineageIdentity::for_reference(&reference, &context)?;
                assert_eq!(
                    identity,
                    crate::LineageIdentity::Saved(HolonId::External(ExternalId {
                        space_id,
                        local_id: original_id.clone().unwrap_or_else(|| source_id.clone()),
                    }))
                );
                identities.insert(identity);
            }
            assert_eq!(identities.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn stage_new_version_records_exact_non_root_source_without_touching_ancestry(
    ) -> Result<(), HolonError> {
        let source_id = LocalId(vec![1, 2, 3]);
        let original_title = BaseValue::StringValue(MapString("Original Title".to_string()));
        let mut properties = PropertyMap::new();
        let title = PropertyName(MapString("Title".to_string()));
        properties.insert(
            CorePropertyTypeName::Key.as_property_name(),
            BaseValue::StringValue(MapString("book-one".to_string())),
        );
        properties.insert(title.clone(), original_title.clone());
        let source_holon = SavedHolon::new(
            source_id.clone(),
            properties,
            Some(LocalId(vec![9, 8, 7])),
            MapInteger(3),
        );
        let context = stage_version_test_context(
            source_id.clone(),
            source_holon,
            Some(LocalId(vec![9, 8, 7])),
            true,
        );
        let current_version = SmartReference::new_from_id(
            context.space_read_handle(),
            HolonId::Local(source_id.clone()),
        );

        let staged_reference = context.mutation().stage_new_version(current_version)?;

        assert_eq!(staged_reference.versioned_source_id()?, Some(source_id.clone()));
        assert_eq!(
            crate::DefinitionIdentity::for_reference(&staged_reference.clone().into(), &context)?,
            crate::DefinitionIdentity::Saved(HolonId::Local(source_id.clone())),
        );
        assert!(staged_reference.is_in_state(&context, StagedState::ForUpdate)?);
        assert_eq!(
            staged_reference.predecessor()?.unwrap().holon_id()?,
            HolonId::Local(source_id.clone())
        );

        let staged_holon = staged_reference.get_holon_to_commit(&context)?;
        let staged_holon = staged_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on staged holon: {}",
                e
            ))
        })?;
        let Holon::Staged(staged_holon) = &*staged_holon else {
            panic!("stage_new_version should stage a StagedHolon");
        };

        assert_eq!(staged_holon.versioned_source_id_ref(), Some(&source_id));
        assert!(staged_holon.touched_relationship_names().is_empty());
        assert_eq!(staged_holon.original_id_ref(), Some(&LocalId(vec![9, 8, 7])));
        assert_eq!(staged_holon.version(), &MapInteger(3));
        assert_eq!(staged_holon.property_value(&title)?, Some(original_title));

        Ok(())
    }
}
