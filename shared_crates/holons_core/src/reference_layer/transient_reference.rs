use derive_new::new;
use std::ops::Deref;
use std::{
    fmt,
    sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard},
};
use type_names::relationship_names::CoreRelationshipTypeName;

use base_types::{BaseValue, MapString};
use core_types::{
    HolonError, HolonId, HolonNodeModel, PropertyMap, PropertyName, PropertyValue,
    RelationshipName, TemporaryId,
};

use crate::core_shared_objects::transactions::{
    TransactionContext, TransactionContextHandle, TxId,
};
use crate::reference_layer::readable_impl::ReadableHolonImpl;
use crate::reference_layer::writable_impl::WritableHolonImpl;
use crate::{
    core_shared_objects::{
        holon::{state::AccessType, Holon, HolonCloneModel},
        transient_holon_manager::ToHolonCloneModel,
        ReadableHolonState, WriteableHolonState,
    },
    reference_layer::{HolonReference, ReadableHolon},
    RelationshipMap,
};

#[derive(new, Debug, Clone)]
pub struct TransientReference {
    context_handle: TransactionContextHandle,
    id: TemporaryId,
}

/// Capability token allowing transient manager access only from this module.
pub(crate) struct TransientRefAccessKey(());

impl TransientRefAccessKey {
    fn new() -> Self {
        Self(())
    }
}

impl TransientReference {
    /// Creates a new `TransientReference` from a given TemporaryId without validation.
    ///
    /// # Arguments
    /// * `id` - A TemporaryId
    ///
    /// # Returns
    /// A new `TransientReference` wrapping the provided id.
    ///
    pub fn from_temporary_id(context_handle: TransactionContextHandle, id: &TemporaryId) -> Self {
        TransientReference::new(context_handle, id.clone())
    }

    /// Assembles a derived transient collection without fetching target keys.
    /// The resulting collection supports occurrence traversal; semantic name indexes
    /// belong to the computed projection rather than the ordinary keyed index.
    pub(crate) fn add_related_references(
        &mut self,
        name: impl type_names::ToRelationshipName,
        references: Vec<HolonReference>,
    ) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;
        let context = self.context_handle.context();
        for reference in &references {
            crate::reference_layer::assert_reference_transaction_compatible(reference, &context)?;
        }
        let entries = references.into_iter().map(|reference| (reference, None)).collect();
        let holon = self.get_rc_holon()?;
        self.write_holon_guard(&holon, "add_related_references")?
            .add_related_holons_with_keys(name.to_relationship_name(), entries)?;
        Ok(())
    }

    /// Clears the inherited lineage, so this holon begins one of its own when committed.
    ///
    /// Used when a clone is a genuinely new holon rather than a new version of the holon it was
    /// copied from — the copy carries content forward, but not identity.
    pub fn reset_original_id(&self) -> Result<(), HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let mut borrow = rc_holon.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!("Failed to acquire write lock on holon: {}", e))
        })?;
        borrow.update_original_id(None)
    }

    /// Retrieves a shared reference to the holon with interior mutability.
    ///
    /// # Returns
    /// Rc<RefCell<Holon>>>
    ///
    fn get_rc_holon(&self) -> Result<Arc<RwLock<Holon>>, HolonError> {
        // Get TransientManagerAccess
        let transient_manager_access =
            self.context_handle.context().transient_manager_access(TransientRefAccessKey::new());

        // Retrieve the holon by its TemporaryId
        let rc_holon = transient_manager_access.get_holon_by_id(&self.id)?;

        Ok(rc_holon)
    }

    // Locking policy: use these helpers whenever acquiring a lock on a holon in this type.
    // This keeps lock-poisoning behavior consistent and ensures failures are surfaced as
    // HolonError::FailedToAcquireLock instead of panicking.
    fn read_holon_guard<'a>(
        &self,
        rc_holon: &'a Arc<RwLock<Holon>>,
        operation: &str,
    ) -> Result<RwLockReadGuard<'a, Holon>, HolonError> {
        rc_holon.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on transient holon for {}: {}",
                operation, e
            ))
        })
    }

    fn write_holon_guard<'a>(
        &self,
        rc_holon: &'a Arc<RwLock<Holon>>,
        operation: &str,
    ) -> Result<RwLockWriteGuard<'a, Holon>, HolonError> {
        self.bound_context().ensure_state_transfer_allowed()?;
        rc_holon.write().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire write lock on transient holon for {}: {}",
                operation, e
            ))
        })
    }

    /// Seals this completed transient holon and its relationship collections.
    pub fn mark_as_immutable(&self) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Read)?;
        let holon = self.get_rc_holon()?;
        self.write_holon_guard(&holon, "mark_as_immutable")?.mark_as_immutable()?;
        Ok(())
    }

    // ***** ACCESSORS *****

    pub fn temporary_id(&self) -> TemporaryId {
        self.id.clone()
    }

    /// Returns the transaction id this reference is bound to.
    pub fn tx_id(&self) -> TxId {
        self.context_handle.tx_id()
    }

    /// Internal access for descriptor bootstrap lookup through the bound transaction.
    pub(crate) fn bound_context(&self) -> Arc<TransactionContext> {
        self.context_handle.context()
    }

    /// ⚠️ Returns a snapshot of the raw property map of this holon.
    ///
    /// Intended **only** for the holon loader, specifically for LoaderHolons whose
    /// property set is unknown at load time. Do **NOT** use outside the loader context.
    ///
    /// We return an owned `PropertyMap` rather than `&PropertyMap` because the holon is
    /// accessed via `Rc<RefCell<...>>`; any reference would be tied to a temporary borrow.
    pub fn get_raw_property_map(
        &self,
        _context: &Arc<TransactionContext>,
    ) -> Result<PropertyMap, HolonError> {
        // Enforce read access
        self.is_accessible(AccessType::Read)?;

        // Get read access
        let arc_lock = self.get_rc_holon()?;
        let guard = self.read_holon_guard(&arc_lock, "get_raw_property_map")?;

        // Only the Transient variant exposes raw_property_map_clone()
        match guard.deref() {
            Holon::Transient(t) => Ok(t.raw_property_map_clone()),
            _ => Err(HolonError::InvalidHolonReference(
                "get_raw_property_map is only valid for Transient holons".into(),
            )),
        }
    }

    // Simple string representations for errors/logging
    pub fn reference_kind_string(&self) -> String {
        "TransientReference".to_string()
    }

    pub fn reference_id_string(&self) -> String {
        format!("TemporaryId={}", self.id)
    }

    /// Complete identity for associations; `reference_id_string` abbreviates for messages.
    pub fn full_reference_id_string(&self) -> String {
        format!("TemporaryId={}", self.id.0)
    }
}

impl fmt::Display for TransientReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TransientReference({})", self.reference_id_string())
    }
}

// ==========================
//   TRAIT IMPLEMENTATIONS
// ==========================

impl ReadableHolonImpl for TransientReference {
    fn all_related_holons_impl(&self) -> Result<RelationshipMap, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = self.read_holon_guard(&rc_holon, "all_related_holons_impl")?;

        Ok(borrowed_holon.all_related_holons()?)
    }

    fn property_map_impl(&self) -> Result<PropertyMap, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = self.read_holon_guard(&rc_holon, "property_map_impl")?;

        Ok(borrowed_holon.property_map_clone())
    }

    fn holon_id_impl(&self) -> Result<HolonId, HolonError> {
        Err(HolonError::InvalidTransition(
            "Transient holons do not have a HolonId; persistent identity is only available after commit".to_string(),
        ))
    }

    fn into_model_impl(&self) -> Result<HolonNodeModel, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = self.read_holon_guard(&rc_holon, "into_model_impl")?;

        Ok(borrowed_holon.into_node_model())
    }

    fn is_accessible_impl(&self, access_type: AccessType) -> Result<(), HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let holon = self.read_holon_guard(&rc_holon, "is_accessible_impl")?;
        holon.is_accessible(access_type)?;

        Ok(())
    }

    fn is_committed_source_impl(&self) -> Result<bool, HolonError> {
        Ok(false)
    }

    fn holon_reference_impl(&self) -> HolonReference {
        self.into()
    }

    fn key_impl(&self) -> Result<Option<MapString>, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = self.read_holon_guard(&rc_holon, "key_impl")?;

        Ok(borrowed_holon.key().clone())
    }

    fn predecessor_impl(&self) -> Result<Option<HolonReference>, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let collection_arc = self.related_holons(CoreRelationshipTypeName::Predecessor)?;
        let collection = collection_arc.read().map_err(|e| {
            HolonError::FailedToAcquireLock(format!(
                "Failed to acquire read lock on predecessor collection: {}",
                e
            ))
        })?;
        collection.is_accessible(AccessType::Read)?;
        let members = collection.get_members();
        if members.len() > 1 {
            return Err(HolonError::Misc(format!(
                "related_holons for PREDECESSOR returned multiple members: {:#?}",
                members
            )));
        }
        if members.is_empty() {
            Ok(None)
        } else {
            Ok(Some(members[0].clone()))
        }
    }

    fn property_value_impl(
        &self,
        property_name: &PropertyName,
    ) -> Result<Option<PropertyValue>, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = self.read_holon_guard(&rc_holon, "property_value_impl")?;
        borrowed_holon.property_value(property_name)
    }

    fn related_holons_impl(
        &self,
        relationship_name: &RelationshipName,
    ) -> Result<crate::HolonCollectionHandle, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let holon = self.read_holon_guard(&rc_holon, "related_holons_impl")?;

        holon.related_holons(relationship_name)
    }

    fn summarize_impl(&self) -> Result<String, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let borrowed_holon = self.read_holon_guard(&rc_holon, "summarize_impl")?;
        Ok(borrowed_holon.summarize())
    }

    fn versioned_key_impl(&self) -> Result<MapString, HolonError> {
        self.is_accessible(AccessType::Read)?;
        let rc_holon = self.get_rc_holon()?;
        let key = self.read_holon_guard(&rc_holon, "versioned_key_impl")?.versioned_key()?;

        Ok(key)
    }
}

impl WritableHolonImpl for TransientReference {
    fn add_related_holons_impl(
        &mut self,
        relationship_name: RelationshipName,
        holons: Vec<HolonReference>,
    ) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        let holons_with_keys: Vec<(HolonReference, Option<MapString>)> = holons
            .into_iter()
            .map(|h| {
                let key = h.key()?;
                Ok((h, key))
            })
            .collect::<Result<_, HolonError>>()?;
        // Assembly also runs while publishing descriptor products. It must not
        // rediscover policy or reenter the registry here. Existing IDs are retained;
        // query construction and validated Commit preparation initialize required IDs.
        let rc_holon = self.get_rc_holon()?;
        let mut holon_mut = self.write_holon_guard(&rc_holon, "add_related_holons_impl")?;
        holon_mut.add_related_holons_with_keys(relationship_name, holons_with_keys)?;

        Ok(self)
    }

    fn remove_related_holons_impl(
        &mut self,
        relationship_name: RelationshipName,
        holons: Vec<HolonReference>,
    ) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        let holons_with_keys: Vec<(HolonReference, Option<MapString>)> = holons
            .into_iter()
            .map(|h| {
                let key = h.key()?;
                Ok((h, key))
            })
            .collect::<Result<_, HolonError>>()?;
        let rc_holon = self.get_rc_holon()?;
        let mut holon_mut = self.write_holon_guard(&rc_holon, "remove_related_holons_impl")?;
        holon_mut.remove_related_holons_with_keys(&relationship_name, holons_with_keys)?;

        Ok(self)
    }

    fn with_property_value_impl(
        &mut self,
        property: PropertyName,
        value: BaseValue,
    ) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        let rc_holon = self.get_rc_holon()?;
        let mut holon_mut = self.write_holon_guard(&rc_holon, "with_property_value_impl")?;

        holon_mut.with_property_value(property, value)?;

        Ok(self)
    }

    fn remove_property_value_impl(&mut self, name: PropertyName) -> Result<&mut Self, HolonError> {
        self.is_accessible(AccessType::Write)?;
        let rc_holon = self.get_rc_holon()?;
        let mut holon_mut = self.write_holon_guard(&rc_holon, "remove_property_value_impl")?;

        holon_mut.remove_property_value(&name)?;

        Ok(self)
    }

    fn with_descriptor_impl(
        &mut self,
        descriptor_reference: HolonReference,
    ) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;

        // Get the descriptor of the current holon, if any
        let self_ref = HolonReference::Transient(self.clone());
        let existing_descriptor_option = self_ref.get_descriptor()?;

        if let Some(existing_descriptor) = existing_descriptor_option {
            // Remove the current descriptor edge from this holon
            self.remove_related_holons_impl(
                CoreRelationshipTypeName::DescribedBy.as_relationship_name(),
                vec![existing_descriptor],
            )?;
        }

        // Attach the new descriptor edge
        self.add_related_holons_impl(
            CoreRelationshipTypeName::DescribedBy.as_relationship_name(),
            vec![descriptor_reference],
        )?;

        Ok(())
    }

    fn with_predecessor_impl(
        &mut self,
        predecessor_reference_option: Option<HolonReference>, // None passed just removes predecessor
    ) -> Result<(), HolonError> {
        self.is_accessible(AccessType::Write)?;
        let existing_predecessor_option = self.clone().predecessor()?;
        if let Some(predecessor) = existing_predecessor_option {
            self.remove_related_holons_impl(
                CoreRelationshipTypeName::Predecessor.as_relationship_name(),
                vec![predecessor.clone()],
            )?;
        }
        if let Some(predecessor_reference) = predecessor_reference_option {
            self.add_related_holons_impl(
                CoreRelationshipTypeName::Predecessor.as_relationship_name(),
                vec![predecessor_reference.clone()],
            )?;
        }

        Ok(())
    }
}

impl ToHolonCloneModel for TransientReference {
    fn holon_clone_model(&self) -> Result<HolonCloneModel, HolonError> {
        self.is_accessible(AccessType::Clone)?;
        // Preserve in-progress authored state; descriptors may be attached later.
        self.raw_holon_clone_model()
    }
}

impl TransientReference {
    /// Initializes identity-bearing transient membership without changing its targets.
    pub(crate) fn prepare_relationship_occurrence_identity(
        &self,
        name: &RelationshipName,
    ) -> Result<(), HolonError> {
        let holon = self.get_rc_holon()?;
        let mut guard =
            holon.write().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
        match &mut *guard {
            crate::core_shared_objects::Holon::Transient(source) => {
                source.prepare_relationship_occurrence_identity(name)
            }
            _ => Err(HolonError::InvalidState(
                "transient identity preparation requires a transient source".into(),
            )),
        }
    }

    /// Returns authored state without requiring descriptor completion.
    pub(crate) fn raw_holon_clone_model(&self) -> Result<HolonCloneModel, HolonError> {
        let rc_holon = self.get_rc_holon()?;
        let holon_clone_model =
            self.read_holon_guard(&rc_holon, "holon_clone_model")?.holon_clone_model();

        Ok(holon_clone_model)
    }
}

impl PartialEq for TransientReference {
    fn eq(&self, other: &Self) -> bool {
        self.context_handle.tx_id() == other.context_handle.tx_id() && self.id == other.id
    }
}

impl Eq for TransientReference {}
