//! Source-aware relationship resolution. Governing contracts and a descriptor's
//! own endpoint ancestry remain distinct inputs to one instance surface.
use super::{
    DerivedDescriptor, Descriptor, EffectiveHolonDescriptor, QualifiedRelationship,
    RelationshipDescriptor, RelationshipDirection, RelationshipNavigation,
};
use crate::{HolonReference, ReadableHolon};
use core_types::{HolonError, RelationshipName};
use std::{collections::HashSet, sync::Arc};
use type_names::{CoreRelationshipTypeName as R, ToRelationshipName};

struct Member {
    descriptor: RelationshipDescriptor,
    name: RelationshipName,
    policy: crate::RelationshipCachePolicy,
    direction: RelationshipDirection,
    navigation: RelationshipNavigation,
}

/// Prepared membership shared by enumeration and typed instance navigation.
/// It never treats H's InstanceRelationships as declarations governing H.
/// Saved source views share the existing descriptor registry's Session lifetime;
/// mutable sources are rebuilt and never admitted to that saved cache.
pub struct InstanceRelationshipView {
    source: HolonReference,
    complete: bool,
    governing: EffectiveHolonDescriptor,
    own_descriptor: Option<DerivedDescriptor>,
    members: Vec<Member>,
}

impl std::fmt::Debug for InstanceRelationshipView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceRelationshipView")
            .field("source", &self.source)
            .field("member_count", &self.members.len())
            .finish()
    }
}

impl InstanceRelationshipView {
    pub fn acquire(source: &HolonReference) -> Result<Arc<Self>, HolonError> {
        loop {
            match Self::from_effective(source, &source.effective_descriptor()?, None) {
                Err(HolonError::ObsoleteSession) => continue,
                other => return other,
            }
        }
    }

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
        let view = Arc::new(Self::prepare(source, governing, singular)?);
        view.check_active()?;
        if let Some(registry) = registry {
            // No mutable schema dependencies may enter the saved Session cache.
            if view.complete
                && view.own_descriptor.is_some()
                && view
                    .members
                    .iter()
                    .all(|entry| matches!(entry.descriptor.holon(), HolonReference::Smart(_)))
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

    fn prepare(
        source: &HolonReference,
        governing: &EffectiveHolonDescriptor,
        singular: Option<bool>,
    ) -> Result<Self, HolonError> {
        let (mut members, has_own_lineage, complete) =
            Self::governing_members(governing, singular)?;
        let mut seen = members
            .iter()
            .map(|entry| entry.descriptor.holon().full_reference_id_string())
            .collect::<HashSet<_>>();
        // The governing contract identifies descriptor capability, including roots
        // with no local parent. No type-name/key/Rust-type classification is used.
        let own_descriptor = if has_own_lineage {
            let own = DerivedDescriptor::acquire(source.clone())?;
            for descriptor in
                super::effective_relationships::indexed_relationships_in_lineage(&own.lineage()?)?
            {
                if !seen.insert(descriptor.holon().full_reference_id_string()) {
                    continue;
                }
                members.push(Member {
                    name: descriptor.base_relationship_name()?,
                    policy: descriptor.membership_cache_policy()?,
                    direction: descriptor.direction()?,
                    navigation: RelationshipNavigation::from_descriptor(&descriptor)?,
                    descriptor,
                });
            }
            Some(own)
        } else {
            None
        };
        Ok(Self {
            source: source.clone(),
            complete,
            governing: governing.clone(),
            own_descriptor,
            members,
        })
    }

    fn governing_members(
        governing: &EffectiveHolonDescriptor,
        singular: Option<bool>,
    ) -> Result<(Vec<Member>, bool, bool), HolonError> {
        let prepared = governing.prepared_schema()?;
        let mut members = Vec::new();
        let mut seen = HashSet::new();
        let mut has_own_lineage = false;
        // Keep declaration occurrences, then union navigation discoveries by identity.
        let navigation = if !prepared.navigation_members.is_empty() {
            prepared
                .navigation_members
                .iter()
                .map(|id| {
                    HolonReference::smart_from_id(governing.holon().space_read_handle(), id.clone())
                })
                .collect::<Vec<_>>()
        } else {
            governing.navigation_references(singular)?
        };
        for (declared, references) in [
            (
                true,
                governing
                    .instance_relationships()?
                    .into_iter()
                    .map(|entry| entry.holon().clone())
                    .collect::<Vec<_>>(),
            ),
            (false, navigation),
        ] {
            for reference in references {
                let identity = reference.full_reference_id_string();
                if !seen.insert(identity.clone()) && !declared {
                    continue;
                }
                let metadata = prepared
                    .relationships
                    .iter()
                    .find(|entry| entry.identity == identity)
                    .ok_or_else(|| {
                        HolonError::InvalidState("Missing prepared relationship metadata".into())
                    })?;
                has_own_lineage |= declared
                    && metadata.updateable
                    && metadata.name == R::Extends.to_relationship_name();
                members.push(Member {
                    descriptor: RelationshipDescriptor::from_holon(reference),
                    name: metadata.name.clone(),
                    policy: metadata.policy,
                    direction: if metadata.updateable {
                        RelationshipDirection::Declared
                    } else {
                        RelationshipDirection::Inverse
                    },
                    navigation: metadata.navigation.ok_or_else(|| {
                        HolonError::InvalidState(
                            "Missing prepared navigation classification".into(),
                        )
                    })?,
                });
            }
        }
        Ok((
            members,
            has_own_lineage,
            singular.is_none()
                || !prepared.lineage.is_empty()
                || !prepared.navigation_members.is_empty(),
        ))
    }

    /// Static collection selectors use the governing contract, without enlarging
    /// it from a particular member's own descriptor ancestry.
    pub(crate) fn governing_channel(
        governing: &EffectiveHolonDescriptor,
        name: &RelationshipName,
    ) -> Result<RelationshipDescriptor, HolonError> {
        let (members, _, _) = Self::governing_members(governing, None)?;
        let label = governing.described_holon_type()?.holon().full_reference_id_string();
        let entry = Self::select_from(&members, name, true, true, &label)?.ok_or_else(|| {
            HolonError::DescriptorDeclarationNotFound {
                kind: "relationship".into(),
                name: name.to_string(),
                descriptor: label.clone(),
            }
        })?;
        Ok(RelationshipDescriptor::from_holon(entry.descriptor.holon().clone()))
    }

    fn check_active(&self) -> Result<(), HolonError> {
        self.governing.described_holon_type()?;
        if let Some(own) = &self.own_descriptor {
            own.check_active()?;
        }
        Ok(())
    }

    pub(crate) fn available(
        &self,
        singular: Option<bool>,
    ) -> Result<Vec<QualifiedRelationship>, HolonError> {
        use crate::reference_layer::readable_impl::ReadableHolonImpl;
        self.check_active()?;
        let committed = self.source.is_committed_source_impl()?;
        let entries = self
            .members
            .iter()
            .filter(|entry| {
                entry.navigation.matches(singular)
                    && (committed || entry.direction == RelationshipDirection::Declared)
            })
            .collect::<Vec<_>>();
        if singular != Some(true) {
            self.governing.warm_saved_targets(
                &entries
                    .iter()
                    .filter(|entry| entry.navigation == RelationshipNavigation::Plural)
                    .map(|entry| entry.descriptor.holon().clone())
                    .collect::<Vec<_>>(),
            );
        }
        Ok(entries
            .into_iter()
            .map(|entry| QualifiedRelationship {
                descriptor: RelationshipDescriptor::from_holon(entry.descriptor.holon().clone()),
                descriptor_direction: entry.direction,
            })
            .collect())
    }

    pub fn get_available_relationship_by_name(
        &self,
        name: impl ToRelationshipName,
    ) -> Result<RelationshipDescriptor, HolonError> {
        let name = name.to_relationship_name();
        let entry =
            self.select(&name, true)?.ok_or_else(|| HolonError::DescriptorDeclarationNotFound {
                kind: "relationship".into(),
                name: name.to_string(),
                descriptor: self.source.full_reference_id_string(),
            })?;
        Ok(RelationshipDescriptor::from_holon(entry.descriptor.holon().clone()))
    }

    pub(crate) fn policy_binding(
        &self,
        name: &RelationshipName,
    ) -> Result<
        Option<crate::core_shared_objects::relationship_fetch::RelationshipPolicyBinding>,
        HolonError,
    > {
        self.select(name, false)?
            .map(|entry| {
                Ok(crate::core_shared_objects::relationship_fetch::RelationshipPolicyBinding {
                    descriptor_id: entry.descriptor.holon().holon_id()?,
                    policy: entry.policy,
                })
            })
            .transpose()
    }

    fn select(
        &self,
        name: &RelationshipName,
        navigation: bool,
    ) -> Result<Option<&Member>, HolonError> {
        use crate::reference_layer::readable_impl::ReadableHolonImpl;
        self.check_active()?;
        let committed = self.source.is_committed_source_impl()?;
        Self::select_from(
            &self.members,
            name,
            navigation,
            committed,
            &self.source.full_reference_id_string(),
        )
    }

    fn select_from<'a>(
        members: &'a [Member],
        name: &RelationshipName,
        navigation: bool,
        committed: bool,
        label: &str,
    ) -> Result<Option<&'a Member>, HolonError> {
        let mut found: Option<&Member> = None;
        for entry in members {
            if entry.name != *name
                || (navigation
                    && (!entry.navigation.matches(None)
                        || (!committed && entry.direction == RelationshipDirection::Inverse)))
            {
                continue;
            }
            if let Some(previous) = &found {
                if !super::same_definition(previous.descriptor.holon(), entry.descriptor.holon())? {
                    return Err(HolonError::AmbiguousRelationshipTraversal {
                        relationship: name.to_string(),
                        descriptor: label.into(),
                    });
                }
            } else {
                found = Some(entry);
            }
        }
        Ok(found)
    }
}
