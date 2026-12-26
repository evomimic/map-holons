//! Lossless, reference-oriented effective schema computation and lazy vocabulary indexes.
use std::{collections::HashMap, sync::OnceLock};

use base_types::{BaseValue, MapString};
use core_types::HolonError;
use type_names::{CoreHolonTypeName, CorePropertyTypeName, CoreRelationshipTypeName};

use super::{
    ancestors, effective_holon_descriptor::collections, effective_relationships,
    inheritance::relationship_targets_in_lineage, ContractContributions,
    EffectiveRelationshipMember, ValidExtendsLineage,
};
use crate::{DefinitionIdentity, HolonReference, ReadableHolon};

/// One selected declaration occurrence. Position is local to its original source collection.
#[derive(Clone, Debug)]
pub struct EffectiveContribution {
    pub member: HolonReference,
    pub declared_on: HolonReference,
    pub source_collection: CoreRelationshipTypeName,
    pub local_position: usize,
}

/// Name namespaces with explicit uniqueness requirements.
#[derive(Clone, Copy, Debug)]
pub enum EffectiveVocabulary {
    Properties,
    Relationships,
    /// The effective InstanceRelationships declarations used to license authored inputs.
    DeclaredRelationships,
    Dances,
    Commands,
}

impl EffectiveVocabulary {
    pub fn label(self) -> &'static str {
        match self {
            Self::Properties => "property",
            Self::Relationships | Self::DeclaredRelationships => "relationship",
            Self::Dances => "dance",
            Self::Commands => "command",
        }
    }
}

/// A complete index retains conflicts and unnamed declarations as diagnostic evidence.
#[derive(Debug, Default)]
pub struct EffectiveNameIndex {
    pub entries: HashMap<MapString, Vec<EffectiveContribution>>,
    pub unnamed: Vec<EffectiveContribution>,
}

/// The navigable members that could be established, beside those that could not.
/// Validation reports the undetermined members; other consumers use the strict accessors.
pub struct RelationshipVocabulary<'a> {
    pub index: &'a EffectiveNameIndex,
    pub undetermined: &'a [effective_relationships::UndeterminedNavigation],
}

pub(super) struct EffectiveCollection {
    pub source: CoreRelationshipTypeName,
    pub result: CoreRelationshipTypeName,
    pub occurrences: Vec<EffectiveContribution>,
}

struct RestoredLifecycle {
    versioning: Option<Result<bool, HolonError>>,
    relationships: Vec<super::PreparedRelationship>,
}

/// A schema snapshot with no transient allocations and no source-schema validation.
/// References remain bound handles. Discard this snapshot after a contributing schema edit.
/// Navigation and semantic-name indexes are computed at most once, when requested.
pub struct ComputedEffectiveSchema {
    pub target: HolonReference,
    pub lineage: Vec<HolonReference>,
    pub(super) collections: Vec<EffectiveCollection>,
    // Preserve the decoded lifecycle facts when restoring a saved descriptor.
    // A fresh schema uses its already computed lineage and declarations instead.
    restored: Option<Box<RestoredLifecycle>>,
    navigation: OnceLock<Result<effective_relationships::NavigationEvidence, HolonError>>,
    properties: OnceLock<Result<EffectiveNameIndex, HolonError>>,
    relationships: OnceLock<Result<EffectiveNameIndex, HolonError>>,
    declared_relationships: OnceLock<Result<EffectiveNameIndex, HolonError>>,
    dances: OnceLock<Result<EffectiveNameIndex, HolonError>>,
    commands: OnceLock<Result<EffectiveNameIndex, HolonError>>,
}

impl ComputedEffectiveSchema {
    /// Prepares restrictive versioning permission from the already computed ancestry.
    /// Readable policy defects are retained separately from failures to read evidence.
    pub fn prepare_instance_versioning_allowed(
        &self,
    ) -> Result<Result<bool, HolonError>, HolonError> {
        if let Some(metadata) = &self.restored {
            return Ok(metadata.versioning.clone().unwrap_or_else(|| {
                Err(HolonError::InvalidParameter(
                    "Missing prepared instance versioning permission".into(),
                ))
            }));
        }
        super::prepared_schema::prepare_instance_versioning_permission(&self.lineage)
    }

    /// Reuses the exact relationship facts decoded during saved schema restoration.
    pub fn restored_relationships(&self) -> Option<&[super::PreparedRelationship]> {
        self.restored.as_ref().map(|metadata| metadata.relationships.as_slice())
    }

    /// Restores occurrence evidence from a prepared saved-schema result without Extends reads.
    pub fn from_prepared(descriptor: &super::EffectiveHolonDescriptor) -> Result<Self, HolonError> {
        crate::core_shared_objects::read_observations::observe_attempt(
            "saved_restoration_attempts",
            "saved_restoration_successes",
            || Self::restore_prepared(descriptor),
        )
    }

    fn restore_prepared(descriptor: &super::EffectiveHolonDescriptor) -> Result<Self, HolonError> {
        use super::Descriptor;
        let target = descriptor.described_holon_type()?.holon().clone();
        let space = descriptor.holon().space_read_handle();
        let metadata = descriptor.prepared_schema()?;
        let lineage = metadata
            .lineage
            .iter()
            .map(|id| HolonReference::smart_from_id(space.clone(), id.clone()))
            .collect::<Vec<_>>();
        let mut restored = Vec::new();
        for (index, (source, result, _, _, _)) in collections().into_iter().enumerate() {
            let members = descriptor
                .holon()
                .related_holons(result.clone())?
                .read()
                .map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?
                .get_members()
                .clone();
            let origins = metadata.origins.get(index).ok_or_else(|| {
                HolonError::InvalidParameter("Missing prepared declaring origins".into())
            })?;
            if origins.len() != members.len() {
                return Err(HolonError::InvalidParameter(
                    "Prepared product/origin length mismatch".into(),
                ));
            }
            let occurrences = members
                .into_iter()
                .zip(origins)
                .map(|(member, (origin, position))| EffectiveContribution {
                    member,
                    declared_on: HolonReference::smart_from_id(space.clone(), origin.clone()),
                    source_collection: source.clone(),
                    local_position: *position,
                })
                .collect();
            restored.push(EffectiveCollection { source, result, occurrences });
        }
        let navigation = OnceLock::new();
        if metadata.navigation_members.len() != metadata.navigation_origins.len() {
            return Err(HolonError::InvalidParameter(
                "Prepared navigation/origin length mismatch".into(),
            ));
        }
        let navigation_members = metadata
            .navigation_members
            .iter()
            .zip(&metadata.navigation_origins)
            .map(|(member, (origin, position, source_of))| EffectiveContribution {
                member: HolonReference::smart_from_id(space.clone(), member.clone()),
                declared_on: HolonReference::smart_from_id(space.clone(), origin.clone()),
                source_collection: if *source_of {
                    CoreRelationshipTypeName::SourceOf
                } else {
                    CoreRelationshipTypeName::InstanceRelationships
                },
                local_position: *position,
            })
            .collect();
        // Only a complete vocabulary is ever materialized.
        let _ = navigation.set(Ok(effective_relationships::NavigationEvidence {
            applicable: navigation_members,
            undetermined: Vec::new(),
        }));
        Ok(Self {
            target,
            lineage,
            collections: restored,
            restored: Some(Box::new(RestoredLifecycle {
                versioning: metadata.instance_versioning_allowed,
                relationships: metadata.relationships,
            })),
            navigation,
            properties: OnceLock::new(),
            relationships: OnceLock::new(),
            declared_relationships: OnceLock::new(),
            dances: OnceLock::new(),
            commands: OnceLock::new(),
        })
    }

    /// Resolves a declared member within this already-computed contract.
    pub fn get_relationship_by_name(
        &self,
        name: impl type_names::ToRelationshipName,
    ) -> Result<super::RelationshipDescriptor, HolonError> {
        use super::Descriptor;
        let requested = name.to_relationship_name();
        for member in self.instance_relationships() {
            let descriptor = super::RelationshipDescriptor::from_holon(member.holon().clone());
            if descriptor.base_relationship_name()? == requested {
                return Ok(descriptor);
            }
        }
        Err(HolonError::DescriptorDeclarationNotFound {
            kind: "relationship".into(),
            name: requested.to_string(),
            descriptor: self.target.reference_id_string(),
        })
    }

    /// Typed local views for bootstrap validation, without allocating runtime results.
    pub fn instance_properties(&self) -> Vec<super::PropertyDescriptor> {
        self.contributions(CoreRelationshipTypeName::InstanceProperties)
            .iter()
            .map(|entry| super::PropertyDescriptor::from_holon(entry.member.clone()))
            .collect()
    }
    pub fn instance_relationships(&self) -> Vec<super::DeclaredRelationshipDescriptor> {
        self.contributions(CoreRelationshipTypeName::InstanceRelationships)
            .iter()
            .map(|entry| {
                super::DeclaredRelationshipDescriptor::from_projected_holon(entry.member.clone())
            })
            .collect()
    }
    pub fn effective_key_rule(&self) -> Result<super::KeyRuleDescriptor, HolonError> {
        self.assess_effective_key_rule().map_err(|error| error.for_descriptor(&self.target))
    }

    /// Resolves the effective selection without erasing readable selection defects.
    pub fn assess_effective_key_rule(
        &self,
    ) -> Result<super::KeyRuleDescriptor, super::KeyRuleResolutionError> {
        super::KeyRuleDescriptor::select(&self.effective_key_rule_members())
    }

    /// Prepares the strategy family while retaining readable selection defects.
    pub fn classify_effective_key_rule(
        &self,
    ) -> Result<Result<super::KeyRuleStrategy, super::KeyRuleSelectionDefect>, HolonError> {
        super::KeyRuleDescriptor::classify(&self.effective_key_rule_members())
    }

    fn effective_key_rule_members(&self) -> Vec<HolonReference> {
        self.contributions(CoreRelationshipTypeName::InstanceKeyRule)
            .iter()
            .map(|entry| entry.member.clone())
            .collect()
    }

    /// Materializes the result Holon; occurrence provenance stays in this computed projection.
    pub fn materialize(
        &self,
        context: &std::sync::Arc<crate::core_shared_objects::transactions::TransactionContext>,
    ) -> Result<super::EffectiveHolonDescriptor, HolonError> {
        super::effective_holon_descriptor::materialize_effective_schema(context, self, |_, _| {})
    }

    /// Source collections read by complete effective-schema acquisition.
    pub fn source_collections() -> Vec<CoreRelationshipTypeName> {
        collections().into_iter().map(|(source, _, _, _, _)| source).collect()
    }

    /// Reuses the prepared ValueType/PropertyType lineage and inherited commitments.
    /// Other contract collections retain their kernel semantics; no second Extends
    /// traversal or fabricated empty contract is introduced.
    pub fn from_derived(descriptor: &super::DerivedDescriptor) -> Result<Self, HolonError> {
        Self::from_members_with_derived(descriptor.lineage()?, &mut |_, _| {}, Some(descriptor))
    }

    /// Resolves L(T), never L(D(T)); supports invalid but structurally traversable schemas.
    pub fn resolve(target: &HolonReference) -> Result<Self, HolonError> {
        Self::resolve_with_checkpoint(target, &mut |_, _| {})
    }

    /// Reuses the structural lineage already prepared by Commit validation.
    pub fn from_valid_lineage(lineage: ValidExtendsLineage<'_>) -> Result<Self, HolonError> {
        Self::from_members(lineage.members().to_vec(), &mut |_, _| {})
    }

    pub(super) fn resolve_with_checkpoint(
        target: &HolonReference,
        checkpoint: &mut impl FnMut(&str, &str),
    ) -> Result<Self, HolonError> {
        crate::core_shared_objects::read_observations::record_derivation(
            "schema_resolution_requests",
            1,
        );
        let lineage = match target.transaction_context() {
            Some(context) => context
                .frozen_descriptor_lineage(target)?
                .map(Ok)
                .unwrap_or_else(|| ancestors(target))?,
            None => ancestors(target)?,
        };
        checkpoint("lineage", "");
        Self::from_members(lineage, checkpoint)
    }

    fn from_members(
        lineage: Vec<HolonReference>,
        checkpoint: &mut impl FnMut(&str, &str),
    ) -> Result<Self, HolonError> {
        Self::from_members_with_derived(lineage, checkpoint, None)
    }

    fn from_members_with_derived(
        lineage: Vec<HolonReference>,
        checkpoint: &mut impl FnMut(&str, &str),
        derived: Option<&super::DerivedDescriptor>,
    ) -> Result<Self, HolonError> {
        let (attempts, successes) = if derived.is_some() {
            ("derived_projection_attempts", "derived_projection_successes")
        } else {
            ("schema_builder_attempts", "schema_builder_successes")
        };
        crate::core_shared_objects::read_observations::observe_attempt(attempts, successes, || {
            Self::build_from_members(lineage, checkpoint, derived)
        })
    }

    fn build_from_members(
        lineage: Vec<HolonReference>,
        checkpoint: &mut impl FnMut(&str, &str),
        derived: Option<&super::DerivedDescriptor>,
    ) -> Result<Self, HolonError> {
        let target = lineage
            .first()
            .ok_or_else(|| HolonError::InvalidParameter("Empty descriptor lineage".into()))?
            .clone();
        let mut resolved = Vec::new();
        for (source, result, _, _, _) in collections() {
            let selected = match (derived, &source) {
                (Some(derived), CoreRelationshipTypeName::Constraints) => {
                    derived.effective_constraints()?
                }
                (Some(derived), CoreRelationshipTypeName::ValidationBindings) => {
                    derived.effective_validation_bindings()?
                }
                _ => relationship_targets_in_lineage(&lineage, source.clone())?,
            };
            let mut positions = HashMap::<DefinitionIdentity, usize>::new();
            let mut occurrences = Vec::with_capacity(selected.len());
            for contribution in selected {
                let origin = DefinitionIdentity::for_optional_context(
                    &contribution.declared_on,
                    contribution.declared_on.transaction_context().as_ref(),
                )?;
                let position = positions.entry(origin).or_default();
                occurrences.push(EffectiveContribution {
                    member: contribution.member,
                    declared_on: contribution.declared_on,
                    source_collection: source.clone(),
                    local_position: *position,
                });
                *position += 1;
            }
            checkpoint("collection_read", &result.as_relationship_name().to_string());
            resolved.push(EffectiveCollection { source, result, occurrences });
        }
        Ok(Self {
            target,
            lineage,
            collections: resolved,
            restored: None,
            navigation: OnceLock::new(),
            properties: OnceLock::new(),
            relationships: OnceLock::new(),
            declared_relationships: OnceLock::new(),
            dances: OnceLock::new(),
            commands: OnceLock::new(),
        })
    }

    /// Checks only the well-known HolonType ancestor key, without resolving an anchor.
    pub fn defines_holon_instances(&self) -> Result<bool, HolonError> {
        let key = CoreHolonTypeName::HolonType.descriptor_key(&CoreHolonTypeName::TypeDescriptor);
        for ancestor in &self.lineage {
            if matches!(ancestor.property_value(CorePropertyTypeName::Key)?, Some(BaseValue::StringValue(ref value)) if value == &key)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn contributions(&self, source: CoreRelationshipTypeName) -> &[EffectiveContribution] {
        self.collections
            .iter()
            .find(|collection| {
                std::mem::discriminant(&collection.source) == std::mem::discriminant(&source)
            })
            .map(|collection| collection.occurrences.as_slice())
            .unwrap_or_default()
    }

    /// Complete navigable vocabulary, retaining conflicting declarations and their origins.
    /// A member whose applicability cannot be established is an error.
    pub fn navigable_relationships(&self) -> Result<&[EffectiveContribution], HolonError> {
        self.navigation_evidence()?.complete()
    }

    /// Navigable names that could be established, with every member that could not.
    /// Shares the computation behind the strict navigation accessors.
    pub fn relationship_vocabulary(&self) -> Result<RelationshipVocabulary<'_>, HolonError> {
        Ok(RelationshipVocabulary {
            index: self.cached_name_index(EffectiveVocabulary::Relationships)?,
            undetermined: &self.navigation_evidence()?.undetermined,
        })
    }

    fn navigation_evidence(
        &self,
    ) -> Result<&effective_relationships::NavigationEvidence, HolonError> {
        self.navigation_with(&mut effective_relationships::resolve_authored_source)
    }

    /// Computes navigation with the caller's shared source declarations and returns every
    /// candidate, established or not. Navigation that already exists is returned unchanged.
    pub fn prepare_navigation(
        &self,
        resolve_source: &mut effective_relationships::SourceResolver<'_>,
    ) -> Result<impl Iterator<Item = &EffectiveContribution>, HolonError> {
        let evidence = self.navigation_with(resolve_source)?;
        Ok(evidence
            .applicable
            .iter()
            .chain(evidence.undetermined.iter().map(|entry| &entry.contribution)))
    }

    fn navigation_with(
        &self,
        resolve_source: &mut effective_relationships::SourceResolver<'_>,
    ) -> Result<&effective_relationships::NavigationEvidence, HolonError> {
        self.navigation
            .get_or_init(|| {
                effective_relationships::navigable_occurrences_in_lineage(
                    &self.lineage,
                    self.contributions(CoreRelationshipTypeName::InstanceRelationships).to_vec(),
                    resolve_source,
                )
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Adapter for existing Commit consumers; the projection retains original positions.
    pub fn contract_contributions(&self) -> ContractContributions {
        let members = |source| {
            self.contributions(source)
                .iter()
                .map(|entry| EffectiveRelationshipMember {
                    member: entry.member.clone(),
                    declared_on: entry.declared_on.clone(),
                })
                .collect()
        };
        ContractContributions {
            properties: members(CoreRelationshipTypeName::InstanceProperties),
            relationships: members(CoreRelationshipTypeName::InstanceRelationships),
        }
    }

    /// Complete name index for one vocabulary. Relationship names require every navigation
    /// candidate's applicability to be established.
    pub fn name_index(
        &self,
        vocabulary: EffectiveVocabulary,
    ) -> Result<&EffectiveNameIndex, HolonError> {
        if matches!(vocabulary, EffectiveVocabulary::Relationships) {
            self.navigable_relationships()?;
        }
        self.cached_name_index(vocabulary)
    }

    /// Builds each index once. The relationship index holds established members only, so
    /// callers must account for undetermined navigation themselves.
    fn cached_name_index(
        &self,
        vocabulary: EffectiveVocabulary,
    ) -> Result<&EffectiveNameIndex, HolonError> {
        let cache = match vocabulary {
            EffectiveVocabulary::Properties => &self.properties,
            EffectiveVocabulary::Relationships => &self.relationships,
            EffectiveVocabulary::DeclaredRelationships => &self.declared_relationships,
            EffectiveVocabulary::Dances => &self.dances,
            EffectiveVocabulary::Commands => &self.commands,
        };
        cache
            .get_or_init(|| {
                crate::core_shared_objects::read_observations::record_derivation(
                    "name_index_builds",
                    1,
                );
                let occurrences = match vocabulary {
                    EffectiveVocabulary::Properties => {
                        self.contributions(CoreRelationshipTypeName::InstanceProperties)
                    }
                    EffectiveVocabulary::Relationships => &self.navigation_evidence()?.applicable,
                    EffectiveVocabulary::DeclaredRelationships => {
                        self.contributions(CoreRelationshipTypeName::InstanceRelationships)
                    }
                    EffectiveVocabulary::Dances => {
                        self.contributions(CoreRelationshipTypeName::AffordsDance)
                    }
                    EffectiveVocabulary::Commands => {
                        self.contributions(CoreRelationshipTypeName::AffordsCommand)
                    }
                };
                let mut index = EffectiveNameIndex::default();
                for occurrence in occurrences {
                    match occurrence.member.property_value(CorePropertyTypeName::TypeName)? {
                        Some(BaseValue::StringValue(name)) if !name.0.is_empty() => {
                            index.entries.entry(name).or_default().push(occurrence.clone())
                        }
                        _ => index.unnamed.push(occurrence.clone()),
                    }
                }
                Ok(index)
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Average O(1) lookup after the vocabulary index is built. Conflicts never pick a winner.
    pub fn named(
        &self,
        vocabulary: EffectiveVocabulary,
        name: &MapString,
    ) -> Result<Option<HolonReference>, HolonError> {
        match self.name_index(vocabulary)?.entries.get(name).map(Vec::as_slice).unwrap_or_default()
        {
            [] => Ok(None),
            [only] => Ok(Some(only.member.clone())),
            _ => Err(HolonError::DuplicateInheritedDeclaration {
                kind: vocabulary.label().into(),
                name: name.0.clone(),
                descriptor: self.target.reference_id_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::test_support::{
        build_context, build_context_with_read_errors, new_descriptor_holon, new_test_holon,
    };
    use crate::WritableHolon;
    use core_types::{HolonId, LocalId, PropertyMap};

    fn fixture() -> Result<
        (
            std::sync::Arc<crate::core_shared_objects::transactions::TransactionContext>,
            crate::TransientReference,
            crate::TransientReference,
        ),
        HolonError,
    > {
        let context = build_context();
        let root = new_descriptor_holon(&context, "HolonType.TypeDescriptor", "HolonType", "")?;
        let root = context.mutation().stage_new_holon(root)?;
        let mut parent = new_test_holon(&context, "projection-parent")?;
        parent.add_related_holons(CoreRelationshipTypeName::Extends, vec![root.into()])?;
        let mut child = new_test_holon(&context, "projection-child")?;
        child.add_related_holons(CoreRelationshipTypeName::Extends, vec![parent.clone().into()])?;
        let descriptor = new_descriptor_holon(
            &context,
            "EffectiveHolonDescriptor.HolonType",
            "EffectiveHolonDescriptor",
            "",
        )?;
        context.mutation().stage_new_holon(descriptor)?;
        Ok((context, parent, child))
    }

    #[test]
    fn restored_and_computed_products_preserve_navigation_and_occurrence_evidence(
    ) -> Result<(), HolonError> {
        use crate::descriptors::{EffectiveHolonDescriptor, PreparedSchema};
        use type_names::ToPropertyName;
        let id = |n| HolonId::Local(LocalId(vec![n; 39]));
        let records = [
            (1, "HolonType.TypeDescriptor"),
            (2, "Governor"),
            (3, "Property"),
            (4, "Inverse"),
            (5, "DeclaredAndIndexed"),
            (6, "DeclaredOutsideLineage"),
            (7, "DeclaredOnly"),
        ]
        .into_iter()
        .map(|(n, key)| {
            crate::core_shared_objects::SavedHolon::new(
                id(n).local_id().clone(),
                PropertyMap::from([
                    (
                        CorePropertyTypeName::Key.to_property_name(),
                        BaseValue::StringValue(key.into()),
                    ),
                    (
                        CorePropertyTypeName::TypeName.to_property_name(),
                        BaseValue::StringValue(key.into()),
                    ),
                ]),
                None,
                base_types::MapInteger(1),
            )
        })
        .collect();
        let context = crate::descriptors::test_support::build_context_with_saved_holons(
            records,
            HashMap::from([
                ((id(2), CoreRelationshipTypeName::Extends.as_relationship_name()), vec![id(1)]),
                (
                    (id(2), CoreRelationshipTypeName::InstanceProperties.as_relationship_name()),
                    vec![id(3), id(3)],
                ),
                (
                    (id(2), CoreRelationshipTypeName::SourceOf.as_relationship_name()),
                    vec![id(5), id(4)],
                ),
                (
                    (id(2), CoreRelationshipTypeName::InstanceRelationships.as_relationship_name()),
                    vec![id(7), id(5), id(6), id(7)],
                ),
                ((id(5), CoreRelationshipTypeName::SourceType.as_relationship_name()), vec![id(2)]),
                ((id(6), CoreRelationshipTypeName::SourceType.as_relationship_name()), vec![id(3)]),
                ((id(7), CoreRelationshipTypeName::SourceType.as_relationship_name()), vec![id(1)]),
                ((id(4), CoreRelationshipTypeName::SourceType.as_relationship_name()), vec![id(2)]),
            ]),
        );
        let target = HolonReference::smart_from_id(context.space_read_handle(), id(2));
        let computed = ComputedEffectiveSchema::resolve(&target)?;
        let mut result = context.mutation().new_holon(None)?;
        result.add_related_holons(CoreRelationshipTypeName::DescribedHolonType, vec![target])?;
        for collection in &computed.collections {
            result.add_related_holons(
                collection.result.clone(),
                collection.occurrences.iter().map(|e| e.member.clone()).collect(),
            )?;
        }
        let navigation = computed.navigable_relationships()?;
        // Declared occurrences in order, then members known only from the index.
        assert_eq!(
            navigation
                .iter()
                .map(|e| (e.member.holon_id().unwrap(), e.local_position))
                .collect::<Vec<_>>(),
            [(id(7), 0), (id(5), 1), (id(7), 3), (id(4), 1)]
        );
        let metadata = PreparedSchema {
            lineage: computed
                .lineage
                .iter()
                .map(ReadableHolon::holon_id)
                .collect::<Result<_, _>>()?,
            origins: computed
                .collections
                .iter()
                .map(|c| {
                    c.occurrences
                        .iter()
                        .map(|e| Ok((e.declared_on.holon_id()?, e.local_position)))
                        .collect()
                })
                .collect::<Result<_, HolonError>>()?,
            navigation_members: navigation
                .iter()
                .map(|e| e.member.holon_id())
                .collect::<Result<_, _>>()?,
            navigation_origins: navigation
                .iter()
                .map(|e| {
                    Ok((
                        e.declared_on.holon_id()?,
                        e.local_position,
                        matches!(e.source_collection, CoreRelationshipTypeName::SourceOf),
                    ))
                })
                .collect::<Result<_, HolonError>>()?,
            ..Default::default()
        };
        result.with_property_value(
            CorePropertyTypeName::PreparedSchema,
            MapString(serde_json::to_string(&metadata).unwrap()),
        )?;
        result.mark_as_immutable()?;
        let prepared = EffectiveHolonDescriptor::from_constructed_holon(result.into());
        let restored = ComputedEffectiveSchema::from_prepared(&prepared)?;
        let signature = |entries: &[EffectiveContribution]| {
            entries
                .iter()
                .map(|e| {
                    (
                        e.member.reference_id_string(),
                        e.declared_on.reference_id_string(),
                        e.source_collection.as_relationship_name().to_string(),
                        e.local_position,
                    )
                })
                .collect::<Vec<_>>()
        };
        for source in ComputedEffectiveSchema::source_collections() {
            assert_eq!(
                signature(computed.contributions(source.clone())),
                signature(restored.contributions(source))
            );
        }
        assert_eq!(
            signature(computed.navigable_relationships()?),
            signature(restored.navigable_relationships()?)
        );
        for vocabulary in [
            EffectiveVocabulary::Properties,
            EffectiveVocabulary::Relationships,
            EffectiveVocabulary::DeclaredRelationships,
            EffectiveVocabulary::Dances,
            EffectiveVocabulary::Commands,
        ] {
            let first = computed.name_index(vocabulary)?;
            let second = restored.name_index(vocabulary)?;
            assert_eq!(first.entries.len(), second.entries.len());
            for (name, matches) in &first.entries {
                assert_eq!(signature(matches), signature(&second.entries[name]));
            }
        }
        Ok(())
    }

    #[test]
    fn observation_distinguishes_failed_lineage_resolution_from_builder_work(
    ) -> Result<(), HolonError> {
        use crate::core_shared_objects::read_observations::DerivationProbe;
        let (_context, _parent, mut child) = fixture()?;
        let probe = DerivationProbe::start(true);
        ComputedEffectiveSchema::resolve(&child.clone().into())?;
        let counts = probe.finish().0;
        assert_eq!(counts["schema_resolution_requests"], 1);
        assert_eq!(counts["schema_builder_attempts"], 1);
        assert_eq!(counts["schema_builder_successes"], 1);
        child.add_related_holons(CoreRelationshipTypeName::Extends, vec![child.clone().into()])?;
        let probe = DerivationProbe::start(true);
        assert!(ComputedEffectiveSchema::resolve(&child.into()).is_err());
        let counts = probe.finish().0;
        assert_eq!(counts["schema_resolution_requests"], 1);
        assert!(!counts.contains_key("schema_builder_attempts"));
        Ok(())
    }

    #[test]
    fn occurrences_and_local_positions_survive_additive_inheritance_and_name_conflicts(
    ) -> Result<(), HolonError> {
        let (context, mut parent, mut child) = fixture()?;
        let mut member = new_test_holon(&context, "repeated-member")?;
        member.with_property_value(CorePropertyTypeName::TypeName, "Name")?;
        let mut conflicting = new_test_holon(&context, "other-member")?;
        conflicting.with_property_value(CorePropertyTypeName::TypeName, "Name")?;
        let mut unique = new_test_holon(&context, "unique-member")?;
        unique.with_property_value(CorePropertyTypeName::TypeName, "Other")?;
        parent.add_related_holons(
            CoreRelationshipTypeName::InstanceProperties,
            vec![member.clone().into(), member.clone().into()],
        )?;
        child.add_related_holons(
            CoreRelationshipTypeName::InstanceProperties,
            vec![conflicting.into(), unique.clone().into(), member.into()],
        )?;
        let before = context.lookup().transient_count()?;
        let projection = ComputedEffectiveSchema::resolve(&child.into())?;
        assert_eq!(context.lookup().transient_count()?, before);
        let occurrences = projection.contributions(CoreRelationshipTypeName::InstanceProperties);
        assert_eq!(occurrences.len(), 5);
        assert_eq!(
            occurrences.iter().map(|entry| entry.local_position).collect::<Vec<_>>(),
            vec![0, 1, 0, 1, 2]
        );
        assert_eq!(
            projection.name_index(EffectiveVocabulary::Properties)?.entries
                [&MapString("Name".into())]
                .len(),
            4
        );
        assert!(projection
            .named(EffectiveVocabulary::Properties, &MapString("Name".into()))
            .is_err());
        assert!(super::super::same_definition(
            &projection
                .named(EffectiveVocabulary::Properties, &MapString("Other".into()))?
                .unwrap(),
            &unique.into()
        )?);
        assert!(std::ptr::eq(
            projection.name_index(EffectiveVocabulary::Properties)?,
            projection.name_index(EffectiveVocabulary::Properties)?
        ));
        Ok(())
    }

    #[test]
    fn override_keeps_nearest_collection_even_when_that_collection_is_invalid(
    ) -> Result<(), HolonError> {
        let (context, mut parent, mut child) = fixture()?;
        let first = new_test_holon(&context, "parent-rule")?;
        let second = new_test_holon(&context, "invalid-child-rule")?;
        parent.add_related_holons(CoreRelationshipTypeName::InstanceKeyRule, vec![first.into()])?;
        child.add_related_holons(
            CoreRelationshipTypeName::InstanceKeyRule,
            vec![second.clone().into(), second.into()],
        )?;
        let projection = ComputedEffectiveSchema::resolve(&child.clone().into())?;
        let selected = projection.contributions(CoreRelationshipTypeName::InstanceKeyRule);
        assert_eq!(selected.len(), 2);
        assert!(selected.iter().all(|entry| super::super::same_definition(
            &entry.declared_on,
            &child.clone().into()
        )
        .unwrap()));
        Ok(())
    }

    #[test]
    fn navigation_keeps_duplicate_declarations_and_distinct_conflicting_candidates(
    ) -> Result<(), HolonError> {
        let (context, _, mut child) = fixture()?;
        let mut declared = new_test_holon(&context, "projection-declared")?;
        declared.with_property_value(CorePropertyTypeName::TypeName, "Peers")?;
        declared
            .add_related_holons(CoreRelationshipTypeName::SourceType, vec![child.clone().into()])?;
        let mut inverse = new_test_holon(&context, "projection-inverse")?;
        inverse.with_property_value(CorePropertyTypeName::TypeName, "Peers")?;
        inverse
            .add_related_holons(CoreRelationshipTypeName::SourceType, vec![child.clone().into()])?;
        child.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![declared.clone().into(), declared.clone().into()],
        )?;
        child.add_related_holons(
            CoreRelationshipTypeName::SourceOf,
            vec![declared.into(), inverse.into()],
        )?;
        let projection = ComputedEffectiveSchema::resolve(&child.into())?;
        assert_eq!(projection.navigable_relationships()?.len(), 3);
        assert!(projection
            .named(EffectiveVocabulary::Relationships, &MapString("Peers".into()))
            .is_err());
        Ok(())
    }

    #[test]
    fn strict_and_partial_navigation_share_one_computation() -> Result<(), HolonError> {
        use crate::core_shared_objects::read_observations::DerivationProbe;
        for (sources, declared) in [(0, true), (2, true), (0, false), (2, false)] {
            let (context, _, mut child) = fixture()?;
            let mut usable = new_test_holon(&context, "usable-relationship")?;
            usable.with_property_value(CorePropertyTypeName::TypeName, "Usable")?;
            usable.add_related_holons(
                CoreRelationshipTypeName::SourceType,
                vec![child.clone().into()],
            )?;
            let mut defective = new_test_holon(&context, "defective-relationship")?;
            defective.with_property_value(CorePropertyTypeName::TypeName, "Defective")?;
            if sources > 0 {
                defective.add_related_holons(
                    CoreRelationshipTypeName::SourceType,
                    vec![child.clone().into(); sources],
                )?;
            }
            // Discovery through SourceOf adds no second occurrence of a declared member.
            child.add_related_holons(
                CoreRelationshipTypeName::SourceOf,
                vec![usable.clone().into(), defective.clone().into()],
            )?;
            if declared {
                child.add_related_holons(
                    CoreRelationshipTypeName::InstanceRelationships,
                    vec![defective.clone().into(), usable.into()],
                )?;
            }
            let schema = ComputedEffectiveSchema::resolve(&child.into())?;
            let probe = DerivationProbe::start(true);
            let strict_error = |error: HolonError| match sources {
                0 => matches!(error, HolonError::MissingRequiredRelationship { .. }),
                _ => matches!(error, HolonError::MultipleRelatedHolons { count: 2, .. }),
            };
            let name = MapString("Usable".into());
            assert!(schema.navigable_relationships().is_err_and(strict_error));
            assert!(schema.name_index(EffectiveVocabulary::Relationships).is_err_and(strict_error));
            assert!(schema
                .named(EffectiveVocabulary::Relationships, &name)
                .is_err_and(strict_error));

            let vocabulary = schema.relationship_vocabulary()?;
            assert_eq!(vocabulary.index.entries.keys().collect::<Vec<_>>(), [&name]);
            assert_eq!(vocabulary.index.entries[&name].len(), 1);
            let [undetermined] = vocabulary.undetermined else {
                panic!("one undetermined member: {:?}", vocabulary.undetermined)
            };
            assert!(super::super::same_definition(
                &undetermined.contribution.member,
                &defective.into()
            )?);
            assert_eq!(undetermined.source.occurrences(), sources);
            assert_eq!(
                matches!(
                    undetermined.contribution.source_collection,
                    CoreRelationshipTypeName::InstanceRelationships
                ),
                declared
            );
            // The partial view never relaxes a later strict request.
            assert!(schema.name_index(EffectiveVocabulary::Relationships).is_err_and(strict_error));
            assert_eq!(probe.finish().0.get("name_index_builds"), Some(&1));
        }
        Ok(())
    }

    #[test]
    fn computation_and_materialization_never_fetch_unread_source_members() -> Result<(), HolonError>
    {
        let (context, _, mut child) = fixture()?;
        let missing: HolonReference = HolonReference::smart_from_id(
            context.space_read_handle(),
            HolonId::Local(LocalId(vec![77; 39])),
        );
        child
            .add_related_references(CoreRelationshipTypeName::InstanceProperties, vec![missing])?;
        let before = context.lookup().transient_count()?;
        let projection = ComputedEffectiveSchema::resolve(&child.into())?;
        assert_eq!(context.lookup().transient_count()?, before);
        let result = projection.materialize(&context)?;
        assert_eq!(context.lookup().transient_count()?, before + 1);
        assert_eq!(result.instance_properties()?.len(), 1);
        assert!(result.contributions()?.is_empty());
        Ok(())
    }

    #[test]
    fn membership_reads_do_not_load_source_content_but_actual_content_errors_survive(
    ) -> Result<(), HolonError> {
        let id = HolonId::Local(LocalId(vec![42; 39]));
        let saved = crate::core_shared_objects::holon::SavedHolon::new(
            id.local_id().clone(),
            PropertyMap::new(),
            None,
            base_types::MapInteger(1),
        );
        let context = build_context_with_read_errors(
            vec![saved],
            HashMap::new(),
            HashMap::from([(
                id.clone(),
                HolonError::InvalidState("content read forbidden".into()),
            )]),
        );
        let reference: HolonReference = crate::SmartReference::new_with_properties(
            context.space_read_handle(),
            id,
            PropertyMap::from([(
                type_names::ToPropertyName::to_property_name(CorePropertyTypeName::Key),
                BaseValue::StringValue(MapString("saved-source".into())),
            )]),
        )
        .into();
        assert!(reference
            .related_holons(CoreRelationshipTypeName::Extends)?
            .read()
            .unwrap()
            .get_members()
            .is_empty());
        assert!(reference.property_value(CorePropertyTypeName::TypeName).is_err());
        Ok(())
    }
}
