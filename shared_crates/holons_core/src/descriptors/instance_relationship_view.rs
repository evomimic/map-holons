//! Source-aware relationship resolution. Governing contracts and a descriptor's
//! own endpoint ancestry remain distinct inputs to one instance surface.
use super::{
    DerivedDescriptor, Descriptor, EffectiveHolonDescriptor, PreparedRelationship,
    QualifiedRelationship, RelationshipDescriptor, RelationshipDirection, RelationshipNavigation,
};
use crate::{HolonReference, ReadableHolon};
use core_types::{HolonError, RelationshipName};
use std::{collections::HashSet, sync::Arc};
use type_names::ToRelationshipName;

/// Applies source-specific availability to EHD references and their prepared metadata.
/// A descriptor's own declarations still govern its instances, rather than itself.
/// Saved source views share the descriptor registry's Session lifetime; mutable
/// sources are rebuilt and never admitted to that saved cache.
pub struct InstanceRelationshipView {
    source: HolonReference,
    governing: EffectiveHolonDescriptor,
    own_descriptor: Option<DerivedDescriptor>,
    relationships: Vec<(HolonReference, PreparedRelationship)>,
}

impl std::fmt::Debug for InstanceRelationshipView {
    /// Shows the source and relationship count without printing the whole prepared graph.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceRelationshipView")
            .field("source", &self.source)
            .field("relationship_count", &self.relationships.len())
            .finish()
    }
}

impl InstanceRelationshipView {
    /// Obtains the source's current relationship view, reusing a saved view when possible.
    /// If its Session ends during acquisition, retries with the newly acquired schema.
    pub fn acquire(source: &HolonReference) -> Result<Arc<Self>, HolonError> {
        loop {
            match Self::from_effective(source, &source.effective_descriptor()?, None) {
                Err(HolonError::ObsoleteSession) => continue,
                other => return other,
            }
        }
    }

    /// Builds or reuses a view from an already prepared contract that governs this source.
    /// The optional size selection limits navigation reads; partial or mutable views are not cached.
    pub(crate) fn from_effective(
        source: &HolonReference,
        governing: &EffectiveHolonDescriptor,
        singular: Option<bool>,
    ) -> Result<Arc<Self>, HolonError> {
        if !super::same_definition(
            source.holon_descriptor()?.holon(),
            governing.described_holon_type()?.holon(),
        )? {
            return Err(HolonError::InvalidParameter(
                "EffectiveHolonDescriptor describes another HolonType".into(),
            ));
        }
        let registry = if matches!(source, HolonReference::Smart(_)) {
            source.space_read_handle().descriptor_registry()
        } else {
            None
        };
        if let Some(registry) = &registry {
            if let Some(view) = registry.get_instance_relationship_view(&source.holon_id()?)? {
                view.check_active()?;
                return Ok(view);
            }
        }
        let session = source.space_read_handle().session()?;
        let (view, complete) = Self::prepare(source, governing, singular)?;
        let view = Arc::new(view);
        view.check_active()?;
        if let Some(registry) = registry {
            if complete
                && view.own_descriptor.is_some()
                && view
                    .relationships
                    .iter()
                    .all(|(reference, _)| matches!(reference, HolonReference::Smart(_)))
            {
                registry.publish_instance_relationship_view(
                    source.holon_id()?,
                    view.clone(),
                    &session,
                )?;
            }
        }
        Ok(view)
    }

    /// Uses EHD's prepared relationships and adds discoveries from the source's own ancestry.
    /// Existing contract and identity helpers establish Core inheritance permission;
    /// DerivedDescriptor supplies the already resolved ancestry when that permission exists.
    /// The returned completeness flag is used only to decide whether to cache the view.
    fn prepare(
        source: &HolonReference,
        governing: &EffectiveHolonDescriptor,
        singular: Option<bool>,
    ) -> Result<(Self, bool), HolonError> {
        let (mut relationships, complete) = governing.prepared_relationship_members(singular)?;
        let mut seen = relationships
            .iter()
            .map(|(reference, _)| reference.full_reference_id_string())
            .collect::<HashSet<_>>();
        let own_descriptor = if governing.declares_core_extends()? {
            let own = DerivedDescriptor::acquire(source.clone())?;
            for descriptor in
                super::effective_relationships::indexed_relationships_in_lineage(&own.lineage()?)?
            {
                if !seen.insert(descriptor.holon().full_reference_id_string()) {
                    continue;
                }
                let metadata = PreparedRelationship::from_descriptor(&descriptor)?;
                relationships.push((descriptor.holon().clone(), metadata));
            }
            Some(own)
        } else {
            None
        };
        Ok((
            Self {
                source: source.clone(),
                governing: governing.clone(),
                own_descriptor,
                relationships,
            },
            complete,
        ))
    }

    /// Rejects a view after a retained schema's Session or frozen validation scope has ended.
    fn check_active(&self) -> Result<(), HolonError> {
        self.governing.described_holon_type()?;
        if let Some(own) = &self.own_descriptor {
            own.check_active()?;
        }
        Ok(())
    }

    /// Lists enabled relationships using the existing prepared availability rules.
    /// Inverse relationships require a committed source; plural descriptor warming is advisory.
    pub(crate) fn available(
        &self,
        singular: Option<bool>,
    ) -> Result<Vec<QualifiedRelationship>, HolonError> {
        use crate::reference_layer::readable_impl::ReadableHolonImpl;
        self.check_active()?;
        let committed = self.source.is_committed_source_impl()?;
        let mut selected = Vec::new();
        for relationship in &self.relationships {
            if relationship.1.is_available(committed, singular)? {
                selected.push(relationship);
            }
        }
        if singular != Some(true) {
            self.governing.warm_saved_targets(
                &selected
                    .iter()
                    .filter(|(_, metadata)| {
                        metadata.navigation == Some(RelationshipNavigation::Plural)
                    })
                    .map(|(reference, _)| reference.clone())
                    .collect::<Vec<_>>(),
            );
        }
        Ok(selected
            .into_iter()
            .map(|(reference, metadata)| QualifiedRelationship {
                descriptor: RelationshipDescriptor::from_holon(reference.clone()),
                descriptor_direction: if metadata.updateable {
                    RelationshipDirection::Declared
                } else {
                    RelationshipDirection::Inverse
                },
            })
            .collect())
    }

    /// Finds one currently available relationship by its channel name.
    /// Reports an absent channel or conflicting definitions instead of choosing an arbitrary match.
    pub fn get_available_relationship_by_name(
        &self,
        name: impl ToRelationshipName,
    ) -> Result<RelationshipDescriptor, HolonError> {
        let name = name.to_relationship_name();
        let (reference, _) =
            self.select(&name, true)?.ok_or_else(|| HolonError::DescriptorDeclarationNotFound {
                kind: "relationship".into(),
                name: name.to_string(),
                descriptor: self.source.full_reference_id_string(),
            })?;
        Ok(RelationshipDescriptor::from_holon(reference.clone()))
    }

    /// Returns the exact relationship identity and prepared cache policy for a named channel.
    /// Disabled navigation members still participate because policy binding does not grant navigation.
    pub(crate) fn policy_binding(
        &self,
        name: &RelationshipName,
    ) -> Result<
        Option<crate::core_shared_objects::relationship_fetch::RelationshipPolicyBinding>,
        HolonError,
    > {
        self.select(name, false)?
            .map(|(reference, metadata)| {
                Ok(crate::core_shared_objects::relationship_fetch::RelationshipPolicyBinding {
                    descriptor_id: reference.holon_id()?,
                    policy: metadata.policy,
                })
            })
            .transpose()
    }

    /// Checks the view's lifetime and delegates name matching to EHD's prepared-data helper.
    /// Navigation applies the prepared availability rules; policy binding uses the full contract.
    fn select(
        &self,
        name: &RelationshipName,
        navigation: bool,
    ) -> Result<Option<&(HolonReference, PreparedRelationship)>, HolonError> {
        use crate::reference_layer::readable_impl::ReadableHolonImpl;
        self.check_active()?;
        let committed = self.source.is_committed_source_impl()?;
        EffectiveHolonDescriptor::select_prepared_relationship(
            &self.relationships,
            name,
            |metadata| if navigation { metadata.is_available(committed, None) } else { Ok(true) },
            &self.source.full_reference_id_string(),
        )
    }
}
