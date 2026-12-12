use type_names::relationship_names::CoreRelationshipTypeName;

use crate::core_shared_objects::{
    holon::HolonCloneModel, transactions::TransactionContext,
    transient_holon_manager::ToHolonCloneModel,
};
use crate::reference_layer::readable_impl::ReadableHolonImpl;
use crate::reference_layer::writable_impl::WritableHolonImpl;
use crate::{
    core_shared_objects::holon::state::AccessType,
    reference_layer::{ReadableHolon, SmartReference, StagedReference, TransientReference},
    RelationshipMap,
};
use base_types::{BaseValue, MapString};
use core_types::{
    HolonError, HolonId, HolonNodeModel, PropertyMap, PropertyName, PropertyValue, RelationshipName,
};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use type_names::CorePropertyTypeName;

#[derive(Debug, Clone)]
/// HolonReference provides a general way to access Holons without having to know whether they are in a read-only
/// state (and therefore owned by the CacheManager) or being staged for creation/update (and therefore owned by the
/// Nursery).
///
/// HolonReference also hides whether the referenced holon is in the local space or an external space
pub enum HolonReference {
    Transient(TransientReference),
    Staged(StagedReference),
    Smart(SmartReference),
}

/// Stages a new Holon by cloning an existing Holon from its HolonReference, without retaining lineage to the Holon its cloned from.
impl HolonReference {
    /// Derives a standalone lineage capability only from an exact saved reference.
    pub fn lineage_reference(&self) -> Result<crate::LineageReference, HolonError> {
        match self {
            Self::Smart(reference) => reference.lineage_reference(),
            _ => Err(HolonError::InvalidHolonReference(
                "LineageReference requires an exact saved reference".into(),
            )),
        }
    }

    /// Creates a `HolonReference` wrapping a `SmartReference` for the given `HolonId`.

    #[deprecated(note = "Use `HolonReference::from(staged)` or `staged.into()` instead.")]
    /// Creates a `HolonReference::Staged` variant from a `StagedReference`.
    pub fn from_staged(staged: StagedReference) -> Self {
        HolonReference::Staged(staged)
    }

    #[deprecated(note = "Use `HolonReference::from(smart)` or `smart.into()` instead.")]
    /// Creates a `HolonReference::Smart` variant from a `SmartReference`.
    pub fn from_smart(smart: SmartReference) -> Self {
        HolonReference::Smart(smart)
    }

    pub fn get_descriptor(&self) -> Result<Option<HolonReference>, HolonError> {
        self.is_accessible(AccessType::Read)?;

        // Locally Scoped Helper: extract a single DESCRIBED_BY reference (cardinality <= 1)
        fn from_collection_arc(
            collection_arc: crate::HolonCollectionHandle,
        ) -> Result<Option<HolonReference>, HolonError> {
            let collection = collection_arc.read().map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on holon collection: {}",
                    e
                ))
            })?;
            collection.is_accessible(AccessType::Read)?;
            let members = collection.get_members();

            if members.len() > 1 {
                return Err(HolonError::Misc(format!(
                    "related_holons for DESCRIBED_BY returned multiple members: {:#?}",
                    members
                )));
            }

            Ok(members.get(0).cloned())
        }

        match self {
            HolonReference::Transient(transient_reference) => {
                let collection_arc =
                    transient_reference.related_holons(CoreRelationshipTypeName::DescribedBy)?;
                from_collection_arc(collection_arc)
            }
            HolonReference::Staged(staged_reference) => {
                let collection_arc =
                    staged_reference.related_holons(CoreRelationshipTypeName::DescribedBy)?;
                from_collection_arc(collection_arc)
            }
            HolonReference::Smart(smart_reference) => {
                let collection_arc =
                    smart_reference.related_holons(CoreRelationshipTypeName::DescribedBy)?;
                from_collection_arc(collection_arc)
            }
        }
    }

    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transient(_) => true,
            _ => false,
        }
    }

    pub fn is_staged(&self) -> bool {
        match self {
            Self::Staged(_) => true,
            _ => false,
        }
    }

    pub fn is_saved(&self) -> bool {
        match self {
            Self::Smart(_) => true,
            _ => false,
        }
    }

    pub fn predecessor(&self) -> Result<Option<HolonReference>, HolonError> {
        self.is_accessible(AccessType::Read)?;
        match self {
            HolonReference::Transient(transient_reference) => transient_reference.predecessor(),
            HolonReference::Staged(staged_reference) => staged_reference.predecessor(),
            HolonReference::Smart(smart_reference) => smart_reference.predecessor(),
        }
    }

    /// Returns the transaction context only for transaction-local reference phases.
    /// Saved references are space-bound and intentionally have no transaction context.
    pub(crate) fn transaction_context(&self) -> Option<Arc<TransactionContext>> {
        match self {
            Self::Smart(_) => None,
            Self::Staged(reference) => Some(reference.bound_context()),
            Self::Transient(reference) => Some(reference.bound_context()),
        }
    }

    /// Returns this reference's Space binding without allocating a transaction.
    pub(crate) fn space_read_handle(&self) -> crate::core_shared_objects::SpaceReadHandle {
        match self {
            Self::Smart(reference) => reference.space_read_handle(),
            Self::Staged(reference) => reference.bound_context().space_read_handle(),
            Self::Transient(reference) => reference.bound_context().space_read_handle(),
        }
    }

    /// Projects the identity used by a declared target binding, without selecting
    /// a lineage head. Saved identities retain the Space of their bound handles.
    pub fn relationship_target_identity(
        &self,
        binding: crate::descriptors::TargetBinding,
    ) -> Result<Self, HolonError> {
        use crate::core_shared_objects::holon::StagedState;
        use crate::descriptors::TargetBinding;
        let saved = match self {
            Self::Smart(saved) => saved.clone(),
            Self::Staged(staged) => {
                let (state, source) = staged.staged_state_and_source()?;
                let id = match state {
                    StagedState::Committed(id) => id,
                    StagedState::ForUpdate | StagedState::ForUpdateGraphOnly => {
                        source.ok_or_else(|| {
                            HolonError::InvalidState("Staged target has no saved source".into())
                        })?
                    }
                    StagedState::ForUpdateNewVersion if binding == TargetBinding::Lineage => source
                        .ok_or_else(|| {
                            HolonError::InvalidState("Staged target has no saved source".into())
                        })?,
                    _ => return Ok(self.clone()),
                };
                SmartReference::new_from_id(self.space_read_handle(), HolonId::Local(id))
            }
            Self::Transient(_) => return Ok(self.clone()),
        };
        if binding == TargetBinding::Lineage {
            Ok(Self::smart_from_id(saved.space_read_handle(), saved.lineage_root_id()?))
        } else {
            Ok(saved.into())
        }
    }

    /// Creates a space-bound `HolonReference::Smart` for the given `HolonId`.
    pub fn smart_from_id(
        space_read_handle: crate::core_shared_objects::SpaceReadHandle,
        holon_id: HolonId,
    ) -> HolonReference {
        HolonReference::Smart(SmartReference::new_from_id(space_read_handle, holon_id))
    }

    /// Constructs a `HolonReference::Smart` for a holon that has been
    /// successfully committed to persistent storage, embedding the holon's
    /// logical key directly into the reference.
    ///
    /// This helper is intended for situations where the holon’s key is already known and should be cached
    /// locally inside the `SmartReference`.
    ///
    /// # Parameters
    /// - `holon_id`: The committed holon's persistent `HolonId`.
    /// - `key`: The holon's key as a `MapString`, which will be wrapped
    ///          as a `BaseValue::StringValue` and inserted into the
    ///          `smart_property_values` map under the `Key` property name.
    ///
    /// # Returns
    /// A fully-initialized `HolonReference::Smart`, containing both the
    /// holon’s ID and its cached key.
    ///
    /// # Notes
    /// - This method is a convenience wrapper around
    ///   [`smart_with_properties`](Self::smart_with_properties).
    /// - The resulting reference can resolve the holon’s key locally,
    ///   without any additional guest-side interaction.
    /// - Other properties may be added later through the generic
    ///   `smart_with_properties` constructor.
    pub fn smart_with_key(
        space_read_handle: crate::core_shared_objects::SpaceReadHandle,
        holon_id: HolonId,
        key: MapString,
    ) -> Self {
        let mut smart_properties = PropertyMap::new();
        smart_properties
            .insert(CorePropertyTypeName::Key.as_property_name(), BaseValue::StringValue(key));
        Self::smart_with_properties(space_read_handle, holon_id, smart_properties)
    }

    /// Constructs a `HolonReference::Smart` with an explicit set of cached
    /// smart properties.
    ///
    /// This is the most general constructor for creating a `SmartReference`.
    /// It embeds a committed holon's `HolonId` together with a caller-supplied
    /// `PropertyMap` that caches selected property values locally. These cached
    /// properties allow clients to resolve frequently-needed values—such as
    /// keys, names, or other scalar attributes—without requiring a fetch of the referenced holon
    ///
    /// # Parameters
    /// - `holon_id`: The persistent `HolonId` of the holon being referenced.
    /// - `smart_properties`: A `PropertyMap` of pre-cached values. Keys are
    ///   `PropertyName`s, and values are runtime `PropertyValue`s
    ///   (`BaseValue`).
    ///
    /// # Returns
    /// A `HolonReference::Smart` variant whose internal `SmartReference`
    /// stores both the `holon_id` and the provided smart property map.
    ///
    /// # Use Cases
    /// - Returning committed holon references from the `commit()` dance with
    ///   keys or other identifiers pre-cached.
    /// - Constructing references during loader or migration operations.
    /// - Optimizing client behavior by eliminating unnecessary context-level
    ///   property resolution steps.
    ///
    /// # Notes
    /// - This constructor does not perform validation of property names.
    /// - If you only need to embed the holon's key, prefer
    ///   [`smart_with_key`](Self::smart_with_key) for convenience.
    pub fn smart_with_properties(
        space_read_handle: crate::core_shared_objects::SpaceReadHandle,
        holon_id: HolonId,
        smart_properties: PropertyMap,
    ) -> Self {
        HolonReference::Smart(SmartReference::new_with_properties(
            space_read_handle,
            holon_id,
            smart_properties,
        ))
    }

    // Simple string representations for errors/logging

    pub fn reference_kind_string(&self) -> String {
        match self {
            HolonReference::Transient(reference) => reference.reference_kind_string(),
            HolonReference::Staged(reference) => reference.reference_kind_string(),
            HolonReference::Smart(reference) => reference.reference_kind_string(),
        }
    }

    pub fn reference_id_string(&self) -> String {
        match self {
            HolonReference::Transient(reference) => reference.reference_id_string(),
            HolonReference::Staged(reference) => reference.reference_id_string(),
            HolonReference::Smart(reference) => reference.reference_id_string(),
        }
    }

    /// Complete identity for associating findings and outcomes with exact references.
    /// `reference_id_string` abbreviates temporary ids, so distinct candidates can collide.
    pub fn full_reference_id_string(&self) -> String {
        match self {
            HolonReference::Transient(reference) => reference.full_reference_id_string(),
            HolonReference::Staged(reference) => reference.full_reference_id_string(),
            HolonReference::Smart(reference) => reference.full_reference_id_string(),
        }
    }
}

impl From<StagedReference> for HolonReference {
    fn from(staged: StagedReference) -> Self {
        HolonReference::Staged(staged)
    }
}

impl From<&StagedReference> for HolonReference {
    fn from(staged: &StagedReference) -> Self {
        HolonReference::Staged(staged.clone())
    }
}

impl From<SmartReference> for HolonReference {
    fn from(smart: SmartReference) -> Self {
        HolonReference::Smart(smart)
    }
}

impl From<&SmartReference> for HolonReference {
    fn from(smart: &SmartReference) -> Self {
        HolonReference::Smart(smart.clone())
    }
}

impl From<TransientReference> for HolonReference {
    fn from(transient: TransientReference) -> Self {
        HolonReference::Transient(transient)
    }
}

impl From<&TransientReference> for HolonReference {
    fn from(transient: &TransientReference) -> Self {
        HolonReference::Transient(transient.clone())
    }
}

impl fmt::Display for HolonReference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HolonReference::Transient(reference) => write!(f, "{}", reference),
            HolonReference::Staged(reference) => write!(f, "{}", reference),
            HolonReference::Smart(reference) => write!(f, "{}", reference),
        }
    }
}

impl ToHolonCloneModel for HolonReference {
    fn holon_clone_model(&self) -> Result<HolonCloneModel, HolonError> {
        match self {
            HolonReference::Transient(reference) => reference.holon_clone_model(),
            HolonReference::Staged(reference) => reference.holon_clone_model(),
            HolonReference::Smart(reference) => reference.holon_clone_model(),
        }
    }
}

impl ReadableHolonImpl for HolonReference {
    fn all_related_holons_impl(&self) -> Result<RelationshipMap, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.all_related_holons_impl()
            }
            HolonReference::Staged(staged_reference) => staged_reference.all_related_holons_impl(),
            HolonReference::Smart(smart_reference) => smart_reference.all_related_holons_impl(),
        }
    }

    fn holon_id_impl(&self) -> Result<HolonId, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => transient_reference.holon_id_impl(),
            HolonReference::Staged(staged_reference) => staged_reference.holon_id_impl(),
            HolonReference::Smart(smart_reference) => smart_reference.holon_id_impl(),
        }
    }

    fn predecessor_impl(&self) -> Result<Option<HolonReference>, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.predecessor_impl()
            }
            HolonReference::Staged(staged_reference) => staged_reference.predecessor_impl(),
            HolonReference::Smart(smart_reference) => smart_reference.predecessor_impl(),
        }
    }

    fn property_value_impl(
        &self,
        property_name: &PropertyName,
    ) -> Result<Option<PropertyValue>, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.property_value_impl(property_name)
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.property_value_impl(property_name)
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.property_value_impl(property_name)
            }
        }
    }

    fn key_impl(&self) -> Result<Option<MapString>, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => transient_reference.key_impl(),
            HolonReference::Staged(staged_reference) => staged_reference.key_impl(),
            HolonReference::Smart(smart_reference) => smart_reference.key_impl(),
        }
    }

    fn related_holons_with_hint_impl(
        &self,
        name: &RelationshipName,
        hint: crate::RelationshipReadHint,
    ) -> Result<crate::HolonCollectionHandle, HolonError> {
        match self {
            Self::Smart(reference) => reference.related_holons_with_hint_impl(name, hint),
            Self::Staged(reference) => reference.related_holons_with_hint_impl(name, hint),
            Self::Transient(reference) => reference.related_holons_with_hint_impl(name, hint),
        }
    }

    fn related_holons_impl(
        &self,
        relationship_name: &RelationshipName,
    ) -> Result<crate::HolonCollectionHandle, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.related_holons_impl(relationship_name)
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.related_holons_impl(relationship_name)
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.related_holons_impl(relationship_name)
            }
        }
    }

    fn versioned_key_impl(&self) -> Result<MapString, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.versioned_key_impl()
            }
            HolonReference::Staged(staged_reference) => staged_reference.versioned_key_impl(),
            HolonReference::Smart(smart_reference) => smart_reference.versioned_key_impl(),
        }
    }

    fn property_map_impl(&self) -> Result<PropertyMap, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.property_map_impl()
            }
            HolonReference::Staged(staged_reference) => staged_reference.property_map_impl(),
            HolonReference::Smart(smart_reference) => smart_reference.property_map_impl(),
        }
    }

    fn summarize_impl(&self) -> Result<String, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => transient_reference.summarize_impl(),
            HolonReference::Staged(staged_reference) => staged_reference.summarize_impl(),
            HolonReference::Smart(smart_reference) => smart_reference.summarize_impl(),
        }
    }

    fn into_model_impl(&self) -> Result<HolonNodeModel, HolonError> {
        match self {
            Self::Transient(reference) => reference.into_model_impl(),
            Self::Staged(reference) => reference.into_model_impl(),
            Self::Smart(reference) => reference.into_model_impl(),
        }
    }

    fn is_accessible_impl(&self, access_type: AccessType) -> Result<(), HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.is_accessible_impl(access_type)
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.is_accessible_impl(access_type)
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.is_accessible_impl(access_type)
            }
        }
    }

    fn is_committed_source_impl(&self) -> Result<bool, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.is_committed_source_impl()
            }
            HolonReference::Staged(staged_reference) => staged_reference.is_committed_source_impl(),
            HolonReference::Smart(smart_reference) => smart_reference.is_committed_source_impl(),
        }
    }

    fn holon_reference_impl(&self) -> HolonReference {
        self.clone()
    }
}

impl WritableHolonImpl for HolonReference {
    fn add_related_holons_impl(
        &mut self,
        relationship_name: RelationshipName,
        holons: Vec<HolonReference>,
    ) -> Result<&mut Self, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.add_related_holons_impl(relationship_name, holons)?;
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.add_related_holons_impl(relationship_name, holons)?;
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.add_related_holons_impl(relationship_name, holons)?;
            }
        }

        Ok(self)
    }

    fn remove_related_holons_impl(
        &mut self,
        relationship_name: RelationshipName,
        holons: Vec<HolonReference>,
    ) -> Result<&mut Self, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.remove_related_holons_impl(relationship_name, holons)?;
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.remove_related_holons_impl(relationship_name, holons)?;
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.remove_related_holons_impl(relationship_name, holons)?;
            }
        }

        Ok(self)
    }

    fn with_property_value_impl(
        &mut self,
        property: PropertyName,
        value: BaseValue,
    ) -> Result<&mut Self, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.with_property_value_impl(property, value)?;
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.with_property_value_impl(property, value)?;
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.with_property_value_impl(property, value)?;
            }
        }

        Ok(self)
    }

    fn remove_property_value_impl(&mut self, name: PropertyName) -> Result<&mut Self, HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.remove_property_value_impl(name)?;
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.remove_property_value_impl(name)?;
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.remove_property_value_impl(name)?;
            }
        }
        Ok(self)
    }

    fn with_descriptor_impl(
        &mut self,
        descriptor_reference: HolonReference,
    ) -> Result<(), HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.with_descriptor_impl(descriptor_reference)
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.with_descriptor_impl(descriptor_reference)
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.with_descriptor_impl(descriptor_reference)
            }
        }
    }

    fn with_predecessor_impl(
        &mut self,
        predecessor_reference_option: Option<HolonReference>,
    ) -> Result<(), HolonError> {
        match self {
            HolonReference::Transient(transient_reference) => {
                transient_reference.with_predecessor_impl(predecessor_reference_option)
            }
            HolonReference::Staged(staged_reference) => {
                staged_reference.with_predecessor_impl(predecessor_reference_option)
            }
            HolonReference::Smart(smart_reference) => {
                smart_reference.with_predecessor_impl(predecessor_reference_option)
            }
        }
    }
}

impl PartialEq for HolonReference {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (HolonReference::Smart(a), HolonReference::Smart(b)) => a == b,
            (HolonReference::Staged(a), HolonReference::Staged(b)) => {
                a.tx_id() == b.tx_id() && a.temporary_id() == b.temporary_id()
            }
            (HolonReference::Transient(a), HolonReference::Transient(b)) => {
                a.tx_id() == b.tx_id() && a.temporary_id() == b.temporary_id()
            }
            _ => false,
        }
    }
}

impl Eq for HolonReference {}

// Consistent with `PartialEq`: the phase discriminant separates variants that
// never compare equal, and each variant hashes exactly the identity its
// equality compares. It does not redefine identity.
impl Hash for HolonReference {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            HolonReference::Smart(smart_reference) => smart_reference.hash(state),
            HolonReference::Staged(staged_reference) => {
                staged_reference.tx_id().hash(state);
                staged_reference.temporary_id().hash(state);
            }
            HolonReference::Transient(transient_reference) => {
                transient_reference.tx_id().hash(state);
                transient_reference.temporary_id().hash(state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;

    use super::*;
    use crate::core_shared_objects::transactions::TransactionContextHandle;
    use crate::descriptors::test_support::{build_context, new_test_holon};
    use core_types::{LocalId, OutboundProxyId};

    fn hash_of(reference: &HolonReference) -> u64 {
        let mut hasher = DefaultHasher::new();
        reference.hash(&mut hasher);
        hasher.finish()
    }

    /// Equal, and therefore hashed alike.
    fn assert_same_identity(a: &HolonReference, b: &HolonReference) {
        assert_eq!(a, b);
        assert_eq!(hash_of(a), hash_of(b), "equal references must hash alike");
    }

    fn local(value: u8) -> HolonId {
        HolonId::Local(LocalId(vec![value; 39]))
    }

    fn external(proxy: u8, value: u8) -> HolonId {
        HolonId::from((OutboundProxyId(LocalId(vec![proxy; 39])), LocalId(vec![value; 39])))
    }

    #[test]
    fn transaction_local_references_share_identity_by_transaction_and_temporary_id() {
        let context = build_context();
        let transient = new_test_holon(&context, "transient").unwrap();
        let rebound = TransientReference::from_temporary_id(
            TransactionContextHandle::new(Arc::clone(&context)),
            &transient.temporary_id(),
        );
        assert_same_identity(&transient.clone().into(), &rebound.into());

        let staged = context.mutation().stage_new_holon(transient).unwrap();
        let staged_rebound = StagedReference::from_temporary_id(
            TransactionContextHandle::new(Arc::clone(&context)),
            &staged.temporary_id(),
        );
        assert_same_identity(&staged.into(), &staged_rebound.into());
    }

    #[test]
    fn references_in_different_phases_are_never_equal() {
        let context = build_context();
        let transient = new_test_holon(&context, "lineage").unwrap();
        let staged = context.mutation().stage_new_holon(transient.clone()).unwrap();
        let transient: HolonReference = transient.into();
        let staged: HolonReference = staged.into();
        let saved = HolonReference::smart_from_id(context.space_read_handle(), local(1));

        assert_ne!(transient, staged);
        assert_ne!(transient, saved);
        assert_ne!(staged, saved);
    }

    #[test]
    fn the_same_temporary_id_in_another_transaction_is_another_identity() {
        let context = build_context();
        let other = context.open_isolated_transaction().unwrap();
        let transient = new_test_holon(&context, "scoped").unwrap();
        let elsewhere = TransientReference::from_temporary_id(
            TransactionContextHandle::new(Arc::clone(&other)),
            &transient.temporary_id(),
        );
        assert_ne!(HolonReference::from(transient), HolonReference::from(elsewhere));

        let staged = context
            .mutation()
            .stage_new_holon(new_test_holon(&context, "staged-scoped").unwrap())
            .unwrap();
        let staged_elsewhere = StagedReference::from_temporary_id(
            TransactionContextHandle::new(other),
            &staged.temporary_id(),
        );
        assert_ne!(HolonReference::from(staged), HolonReference::from(staged_elsewhere));
    }

    #[test]
    fn saved_references_share_identity_by_holon_id_and_owning_space() {
        let context = build_context();
        let space = context.space_read_handle();
        let saved = |id| HolonReference::smart_from_id(space.clone(), id);

        assert_same_identity(&saved(local(1)), &saved(local(1)));
        assert_ne!(saved(local(1)), saved(local(2)));

        // Cached property hints are not identity.
        let hinted = HolonReference::Smart(SmartReference::new_with_properties(
            space.clone(),
            local(1),
            PropertyMap::from([(
                PropertyName(MapString("Title".to_string())),
                BaseValue::StringValue(MapString("hint".to_string())),
            )]),
        ));
        assert_same_identity(&saved(local(1)), &hinted);

        // Same Space Manager across transactions: still the same saved holon.
        let other = context.open_isolated_transaction().unwrap();
        assert_same_identity(
            &saved(local(1)),
            &HolonReference::smart_from_id(other.space_read_handle(), local(1)),
        );

        // A different Space Manager instance is a different owning space for
        // local ids; external ids carry their own scope.
        let foreign = build_context().space_read_handle();
        assert_ne!(saved(local(1)), HolonReference::smart_from_id(foreign.clone(), local(1)));
        assert_same_identity(
            &saved(external(9, 1)),
            &HolonReference::smart_from_id(foreign, external(9, 1)),
        );
        assert_ne!(saved(external(9, 1)), saved(external(9, 2)));
        assert_ne!(saved(external(9, 1)), saved(external(8, 1)));

        // Local and external HolonId variants are never equal.
        assert_ne!(saved(local(1)), saved(external(1, 1)));
    }
}
