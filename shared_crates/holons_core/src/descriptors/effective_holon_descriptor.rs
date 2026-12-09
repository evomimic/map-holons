//! Reference-backed effective Holon schema, prepared eagerly and owned by its runtime context.
use std::sync::Arc;

use crate::core_shared_objects::relationship_fetch::RelationshipPolicyBinding;
use base_types::{BaseValue, MapString};
use core_types::{HolonError, RelationshipName};
use type_names::{
    CoreHolonTypeName, CorePropertyTypeName, CoreRelationshipTypeName, ToRelationshipName,
};

use super::{accessor_helpers, *};
use crate::core_shared_objects::holon::state::AccessType;
use crate::core_shared_objects::transactions::TransactionContext;
use crate::{DefinitionIdentity, HolonReference, ReadableHolon, WritableHolon};

/// One immutable derived Holon schema graph retained by its owning Session or candidate context.
/// Collections are read from relationships; the shared derived handle enforces retirement.
///
/// # Prepared HolonType payload
///
/// Instance properties, declared instance relationships, singular/plural
/// navigable relationships, afforded Dances and Commands, constraints, validation
/// bindings, the effective instance key rule, and restrictive instance deletion
/// permission. Combined navigation composes
/// the two partitions without removing occurrences. Supporting state identifies
/// the described type and carries prepared relationship policies and origins.
///
/// Effective Instance TypeKind is prepared from the same lineage. Saved results
/// share the space Session token; mutable inputs are reusable only in frozen
/// validation. Direct holders report retirement; HolonDescriptor reacquires lazily.
/// See map-dev-docs `docs/core/core-runtime/descriptors/descriptors-design-spec.md`,
/// "Derived payload inventory by descriptor kind".
#[derive(Debug, Clone)]
pub struct EffectiveHolonDescriptor {
    derived: DerivedDescriptor,
}

impl EffectiveHolonDescriptor {
    /// Acquires the schema of this exact HolonType, rather than its describing meta-type.
    pub fn acquire(target: HolonReference) -> Result<Self, HolonError> {
        if matches!(target, HolonReference::Smart(_)) {
            if let Some(prepared) = Self::find_prepared(&target)? {
                return Ok(prepared);
            }
        }
        let context = Self::construction_owner(&target)?;
        let acquire = || {
            context
                .get_holon_service()
                .acquire_effective_holon_descriptor_internal(&context, target.clone())
        };
        if matches!(target, HolonReference::Smart(_)) {
            acquire()
        } else {
            context.acquire_frozen_effective(&target, acquire)
        }
    }

    /// Ends the saved cache Session and reacquires this exact descriptor version.
    /// Existing direct results report retirement; ordinary wrappers reacquire lazily.
    pub fn pull(&self) -> Result<Self, HolonError> {
        let target = self.described_holon_type()?.holon().clone();
        target.space_read_handle().reset_session()?;
        Self::acquire(target)
    }

    /// Reads this instance's space-registry prepared contract without initiating construction.
    /// Persistence uses this after assessment, when all candidate decisions are already fixed.
    pub fn find_for_instance(source: &HolonReference) -> Result<Option<Self>, HolonError> {
        let Some(context) = source.transaction_context() else {
            return Ok(None);
        };
        let descriptor = source.holon_descriptor()?;
        Self::find_in_context(&context, descriptor.holon())
    }

    /// Reads existing preparation through the reference's owner or space registry.
    pub(crate) fn find_prepared(target: &HolonReference) -> Result<Option<Self>, HolonError> {
        if let Some(context) = target.transaction_context() {
            if !matches!(target, HolonReference::Smart(_)) {
                return context.find_frozen_effective(target);
            }
            return Self::find_in_context(&context, target);
        }
        match target.space_read_handle().descriptor_registry() {
            Some(registry) => registry.get(&target.holon_id()?),
            None => Ok(None),
        }
    }

    /// Construction requires an owner for its transient result graph. Reuse a real
    /// transaction or the Session's retained owner before allocating a fallback.
    fn construction_owner(target: &HolonReference) -> Result<Arc<TransactionContext>, HolonError> {
        if let Some(context) = target.transaction_context() {
            return Ok(context);
        }
        let space = target.space_read_handle();
        if let Some(registry) = space.descriptor_registry() {
            return registry.context();
        }
        space.open_descriptor_construction_context()
    }

    /// Finds saved entries in the installed space registry without following Extends.
    pub fn find_in_context(
        context: &Arc<TransactionContext>,
        target: &HolonReference,
    ) -> Result<Option<Self>, HolonError> {
        if !matches!(target, HolonReference::Smart(_)) {
            return Ok(None);
        }
        match context.descriptor_registry() {
            Some(registry) => registry.get(&target.holon_id()?),
            None => Ok(None),
        }
    }

    /// Filters the prepared outbound vocabulary by this instance's lifecycle state.
    pub fn available_relationships(
        &self,
        source: &HolonReference,
    ) -> Result<Vec<RelationshipDescriptor>, HolonError> {
        self.derived.read(|| {
            let entries = crate::reference_layer::available_relationships::available_relationships_from_effective(source, self)?;
            Ok(entries.into_iter().map(|entry| entry.descriptor).collect())
        })
    }

    /// Returns available maximum-one navigation without reading the plural collection.
    pub fn available_singular_relationships(
        &self,
        source: &HolonReference,
    ) -> Result<Vec<RelationshipDescriptor>, HolonError> {
        self.derived.read(|| {
            let entries = crate::reference_layer::available_relationships::available_relationships_from_effective_partition(source, self, Some(true))?;
            Ok(entries.into_iter().map(|entry| entry.descriptor).collect())
        })
    }

    /// Returns available finite-many or unbounded navigation, warming only plural targets.
    pub fn available_plural_relationships(
        &self,
        source: &HolonReference,
    ) -> Result<Vec<RelationshipDescriptor>, HolonError> {
        self.derived.read(|| {
            let entries = crate::reference_layer::available_relationships::available_relationships_from_effective_partition(source, self, Some(false))?;
            Ok(entries.into_iter().map(|entry| entry.descriptor).collect())
        })
    }

    pub fn allows_property(
        &self,
        name: impl type_names::ToPropertyName,
    ) -> Result<PropertyDescriptor, HolonError> {
        self.derived.read(|| self.get_property_by_name(name))
    }
    pub fn affords_dance(
        &self,
        name: impl type_names::ToDanceName,
    ) -> Result<DanceDescriptor, HolonError> {
        self.derived.read(|| self.get_dance_by_name(name))
    }
    pub fn affords_command(
        &self,
        name: impl type_names::ToCommandName,
    ) -> Result<CommandDescriptor, HolonError> {
        self.derived.read(|| self.get_command_by_name(name))
    }

    pub fn get_property_by_name(
        &self,
        name: impl type_names::ToPropertyName,
    ) -> Result<PropertyDescriptor, HolonError> {
        self.derived.read(|| {
            let name = name.to_property_name();
            for descriptor in self.instance_properties()? {
                if descriptor.property_name()? == name {
                    return Ok(descriptor);
                }
            }
            Err(self.missing("property", name.to_string()))
        })
    }

    pub fn get_relationship_by_name(
        &self,
        name: impl ToRelationshipName,
    ) -> Result<RelationshipDescriptor, HolonError> {
        self.derived.read(|| {
            let name = name.to_relationship_name();
            let mut found: Option<RelationshipDescriptor> = None;
            for descriptor in self.navigable_relationships()? {
                if descriptor.base_relationship_name()? == name {
                    if let Some(previous) = &found {
                        if !same_definition(previous.holon(), descriptor.holon())? {
                            return Err(HolonError::AmbiguousRelationshipTraversal {
                                relationship: name.to_string(),
                                descriptor: accessor_helpers::descriptor_label(
                                    self.described_holon_type()?.holon(),
                                ),
                            });
                        }
                    } else {
                        found = Some(descriptor);
                    }
                }
            }
            found.ok_or_else(|| self.missing("relationship", name.to_string()))
        })
    }

    /// Resolves a channel licensed for described instances, retaining explicit
    /// contract members outside this type's endpoint-filtered navigation.
    /// Collection queries use this static surface rather than member subtypes.
    pub fn get_instance_relationship_by_name(
        &self,
        name: impl ToRelationshipName,
    ) -> Result<RelationshipDescriptor, HolonError> {
        let name = name.to_relationship_name();
        self.derived.read(|| {
            let (relationships, _) = self.prepared_relationship_members(None)?;
            let label = self.described_holon_type()?.holon().full_reference_id_string();
            let (reference, _) = Self::select_prepared_relationship(
                &relationships,
                &name,
                |metadata| metadata.is_available(true, None),
                &label,
            )?
            .ok_or_else(|| self.missing("relationship", name.to_string()))?;
            Ok(RelationshipDescriptor::from_holon(reference.clone()))
        })
    }

    /// Checks whether this contract licenses the actual Core inheritance relationship.
    /// A same-named application declaration does not give its instances descriptor behavior.
    pub(crate) fn declares_core_extends(&self) -> Result<bool, HolonError> {
        let licensed =
            match self.get_declared_relationship_by_name(CoreRelationshipTypeName::Extends) {
                Ok(relationship) => relationship,
                Err(HolonError::DescriptorDeclarationNotFound { .. }) => return Ok(false),
                Err(error) => return Err(error),
            };
        let endpoint = CoreHolonTypeName::TypeDescriptor.as_holon_name();
        let key = CoreRelationshipTypeName::Extends.descriptor_key(&endpoint, &endpoint);
        let canonical = resolve_core_descriptor_for(self.holon(), &key.0)?;
        same_definition(licensed.holon(), &canonical)
    }

    /// Finds an authored instance declaration, independently of navigable inverses
    /// and maximum-zero navigation filtering. Conflicting names remain errors.
    pub fn get_declared_relationship_by_name(
        &self,
        name: impl ToRelationshipName,
    ) -> Result<DeclaredRelationshipDescriptor, HolonError> {
        self.derived.read(|| {
            let requested = name.to_relationship_name();
            let prepared = self.prepared_schema()?;
            let mut found = None;
            for descriptor in self.declared_relationships()? {
                let identity = descriptor.holon().full_reference_id_string();
                if prepared
                    .relationships
                    .iter()
                    .any(|entry| entry.identity == identity && entry.name == requested)
                {
                    found = Some(descriptor);
                }
            }
            found.ok_or_else(|| self.missing("relationship", requested.to_string()))
        })
    }

    /// Enumerates the authored contract for mutation and cloning, rejecting duplicate names.
    /// The lossless instance_relationships collection remains available for diagnostics.
    pub fn declared_relationships(
        &self,
    ) -> Result<Vec<DeclaredRelationshipDescriptor>, HolonError> {
        self.derived.read(|| {
            let declarations = self.instance_relationships()?;
            let prepared = self.prepared_schema()?;
            let policies = prepared
                .relationships
                .iter()
                .map(|entry| (entry.identity.as_str(), entry))
                .collect::<std::collections::HashMap<_, _>>();
            let mut seen = std::collections::HashSet::new();
            for descriptor in &declarations {
                let identity = descriptor.holon().full_reference_id_string();
                let policy = policies.get(identity.as_str()).ok_or_else(|| {
                    HolonError::InvalidParameter("Missing prepared declaration policy".into())
                })?;
                let name = &policy.name;
                if !seen.insert(name.clone()) {
                    return Err(HolonError::DuplicateInheritedDeclaration {
                        kind: "relationship".into(),
                        name: name.to_string(),
                        descriptor: accessor_helpers::descriptor_label(
                            self.described_holon_type()?.holon(),
                        ),
                    });
                }
                if !policy.updateable {
                    return Err(HolonError::WrongDescriptorKind {
                        expected: CoreHolonTypeName::DeclaredRelationshipType
                            .as_holon_name()
                            .to_string(),
                        found: name.to_string(),
                        descriptor: identity,
                    });
                }
            }
            Ok(declarations)
        })
    }

    /// Reads the prepared restrictive permission; never reinterprets ancestor properties.
    pub fn instance_deletion_allowed(&self) -> Result<bool, HolonError> {
        self.derived.read(|| {
            self.prepared_schema()?.instance_deletion_allowed.ok_or_else(|| {
                HolonError::InvalidParameter("Missing prepared instance deletion permission".into())
            })?
        })
    }

    pub fn get_dance_by_name(
        &self,
        name: impl type_names::ToDanceName,
    ) -> Result<DanceDescriptor, HolonError> {
        self.derived.read(|| {
            let name = name.to_dance_name();
            for descriptor in self.afforded_dances()? {
                if descriptor.dance_name()? == name {
                    return Ok(descriptor);
                }
            }
            Err(self.missing("dance", name.to_string()))
        })
    }

    pub fn get_command_by_name(
        &self,
        name: impl type_names::ToCommandName,
    ) -> Result<CommandDescriptor, HolonError> {
        self.derived.read(|| {
            let name = name.to_command_name();
            for descriptor in self.afforded_commands()? {
                if descriptor.command_name()? == name {
                    return Ok(descriptor);
                }
            }
            Err(self.missing("command", name.to_string()))
        })
    }

    fn missing(&self, kind: &str, name: String) -> HolonError {
        HolonError::DescriptorDeclarationNotFound {
            kind: kind.into(),
            name,
            descriptor: self
                .described_holon_type()
                .map(|descriptor| accessor_helpers::descriptor_label(descriptor.holon()))
                .unwrap_or_else(|_| self.holon().reference_id_string()),
        }
    }

    /// Wraps the successful result of the typed construction service without revalidation.
    /// Arbitrary references must use `try_from_holon` instead.
    pub fn from_constructed_holon(holon: HolonReference) -> Self {
        Self { derived: DerivedDescriptor::from_constructed_holon(holon) }
    }

    /// Narrows a readable transient result by its describing type.
    pub fn try_from_holon(holon: HolonReference) -> Result<Self, HolonError> {
        require_transient_type(&holon, CoreHolonTypeName::EffectiveHolonDescriptor)?;
        Self::from_prepared_holon(holon)
    }

    /// Trusted command/transport narrowing of an already prepared result. Recovers
    /// Session retirement without repeating schema discovery or construction.
    pub fn from_prepared_holon(holon: HolonReference) -> Result<Self, HolonError> {
        let result = Self::from_constructed_holon(holon);
        // Transport/narrowing must recover the selected result's token rather
        // than turn a Session-owned result into an unrestricted snapshot.
        if let Some(registry) = result.holon().space_read_handle().descriptor_registry() {
            if let Some(owner) = result.holon().transaction_context() {
                if registry.owned_context(owner.tx_id()).is_some() {
                    let target = result.described_holon_type()?;
                    if let Some(selected) = Self::find_prepared(target.holon())? {
                        if selected.holon() == result.holon() {
                            return Ok(selected);
                        }
                    }
                    return Err(HolonError::ObsoleteSession);
                }
            }
        }
        Ok(result)
    }

    /// Trusted construction/transport access to the retained result reference.
    /// Semantic consumers use the guarded accessors rather than reading this carrier.
    pub fn holon(&self) -> &HolonReference {
        self.derived.holon()
    }

    pub(crate) fn in_session(
        mut self,
        session: Arc<crate::core_shared_objects::space_session::SpaceSession>,
    ) -> Self {
        self.derived = self.derived.in_session(session);
        self
    }

    pub(crate) fn in_frozen_validation(
        mut self,
        token: Arc<crate::core_shared_objects::transactions::FrozenValidationToken>,
    ) -> Self {
        self.derived = self.derived.in_frozen_validation(token);
        self
    }

    fn targets(&self, name: CoreRelationshipTypeName) -> Result<Vec<HolonReference>, HolonError> {
        self.derived.read(|| targets(self.holon(), name))
    }

    fn single(&self, name: CoreRelationshipTypeName) -> Result<HolonReference, HolonError> {
        self.derived.read(|| single(self.holon(), name))
    }

    /// Nearest Instance TypeKind anchor from the constructor's retained lineage.
    pub fn instance_type_kind(&self) -> Result<Option<HolonReference>, HolonError> {
        self.derived.read(|| self.derived.instance_type_kind())
    }

    /// Returns the authoritative type whose schema was resolved.
    pub fn described_holon_type(&self) -> Result<HolonDescriptor, HolonError> {
        self.derived.read(|| {
            // Construction established target eligibility using its retained lineage.
            Ok(HolonDescriptor::from_holon(
                self.single(CoreRelationshipTypeName::DescribedHolonType)?,
            ))
        })
    }

    /// Reads selected property occurrences without revalidating their definitions.
    pub fn instance_properties(&self) -> Result<Vec<PropertyDescriptor>, HolonError> {
        self.derived.read(|| {
            Ok(self
                .targets(CoreRelationshipTypeName::EffectiveInstanceProperties)?
                .into_iter()
                .map(PropertyDescriptor::from_holon)
                .collect())
        })
    }

    /// Reads projected declaration roles without reclassifying the source schema.
    pub fn instance_relationships(
        &self,
    ) -> Result<Vec<DeclaredRelationshipDescriptor>, HolonError> {
        self.derived.read(|| {
            Ok(self
                .targets(CoreRelationshipTypeName::EffectiveInstanceRelationships)?
                .into_iter()
                .map(DeclaredRelationshipDescriptor::from_projected_holon)
                .collect())
        })
    }

    /// Composes singular then plural outbound references without deduplication. Maximum-zero
    /// definitions remain in the instance contract but are absent from navigation.
    pub fn navigable_relationships(&self) -> Result<Vec<RelationshipDescriptor>, HolonError> {
        self.derived.read(|| {
            let mut relationships = self.singular_navigable_relationships()?;
            relationships.extend(self.plural_navigable_relationships()?);
            Ok(relationships)
        })
    }

    /// Reads maximum-one navigation references, retaining contributed duplicates.
    pub fn singular_navigable_relationships(
        &self,
    ) -> Result<Vec<RelationshipDescriptor>, HolonError> {
        self.derived.read(|| {
            Ok(self
                .targets(CoreRelationshipTypeName::SingularNavigableRelationships)?
                .into_iter()
                .map(RelationshipDescriptor::from_holon)
                .collect())
        })
    }

    /// Reads finite-many or unbounded navigation references, retaining contributed duplicates.
    pub fn plural_navigable_relationships(
        &self,
    ) -> Result<Vec<RelationshipDescriptor>, HolonError> {
        self.derived.read(|| {
            let members = self.targets(CoreRelationshipTypeName::PluralNavigableRelationships)?;
            self.warm_saved_targets(&members);
            Ok(members.into_iter().map(RelationshipDescriptor::from_holon).collect())
        })
    }

    /// Advisory population leaves occurrence order, duplicates, and ordinary read errors intact.
    pub(crate) fn warm_saved_targets(&self, members: &[HolonReference]) {
        let mut seen = std::collections::HashSet::new();
        let mut ids = Vec::new();
        for member in members {
            if !matches!(member, HolonReference::Smart(_)) {
                continue;
            }
            match member.holon_id() {
                Ok(id) if seen.insert(id.clone()) => ids.push(id),
                Ok(_) => {}
                Err(error) => tracing::warn!(?error, "Unable to identify saved navigation target"),
            }
        }
        if ids.is_empty() {
            return;
        }
        for error in self.holon().space_read_handle().ensure_cached(&ids) {
            tracing::warn!(?error, "Unable to warm saved navigation targets");
        }
    }

    pub(crate) fn navigation_references(
        &self,
        singular: Option<bool>,
    ) -> Result<Vec<HolonReference>, HolonError> {
        self.derived.read(|| {
            let mut members = Vec::new();
            if singular != Some(false) {
                members.extend(
                    self.targets(CoreRelationshipTypeName::SingularNavigableRelationships)?,
                );
            }
            if singular != Some(true) {
                members
                    .extend(self.targets(CoreRelationshipTypeName::PluralNavigableRelationships)?);
            }
            Ok(members)
        })
    }

    pub fn prepared_schema(&self) -> Result<PreparedSchema, HolonError> {
        self.derived.read(|| self.derived.read(|| PreparedSchema::read(self.holon())))
    }

    /// Returns this type's full declared relationship contract plus prepared navigation members.
    /// Reuses the same reference union and metadata association as saved membership binding.
    /// It does not walk inheritance, hydrate targets, or reinterpret cardinality.
    pub(crate) fn prepared_relationship_members(
        &self,
        singular: Option<bool>,
    ) -> Result<(Vec<(HolonReference, PreparedRelationship)>, bool), HolonError> {
        self.derived.read(|| {
            let prepared = self.prepared_schema()?;
            let navigation = if prepared.navigation_members.is_empty() {
                self.navigation_references(singular)?
            } else {
                prepared
                    .navigation_members
                    .iter()
                    .map(|id| {
                        HolonReference::smart_from_id(self.holon().space_read_handle(), id.clone())
                    })
                    .collect()
            };
            let members = self
                .relationship_references(navigation)?
                .into_iter()
                .map(|reference| {
                    let metadata = Self::relationship_metadata(&reference, &prepared)?.clone();
                    Ok((reference, metadata))
                })
                .collect::<Result<Vec<_>, HolonError>>()?;
            Ok((
                members,
                singular.is_none()
                    || !prepared.lineage.is_empty()
                    || !prepared.navigation_members.is_empty(),
            ))
        })
    }

    /// Finds one eligible exact relationship definition using prepared data only.
    /// The caller supplies availability rules. Repeated occurrences of one definition are
    /// allowed, while different eligible definitions with the same name are ambiguous.
    pub(crate) fn select_prepared_relationship<'a>(
        relationships: &'a [(HolonReference, PreparedRelationship)],
        name: &RelationshipName,
        eligible: impl Fn(&PreparedRelationship) -> Result<bool, HolonError>,
        label: &str,
    ) -> Result<Option<&'a (HolonReference, PreparedRelationship)>, HolonError> {
        let mut found: Option<&(HolonReference, PreparedRelationship)> = None;
        for relationship in relationships {
            let (reference, metadata) = relationship;
            if metadata.name != *name || !eligible(metadata)? {
                continue;
            }
            if let Some((previous, _)) = found {
                if !same_definition(previous, reference)? {
                    return Err(HolonError::AmbiguousRelationshipTraversal {
                        relationship: name.to_string(),
                        descriptor: label.into(),
                    });
                }
            } else {
                found = Some(relationship);
            }
        }
        Ok(found)
    }

    /// Adds navigation references to the full declared contract without repeating discoveries.
    /// Authored declaration occurrences remain intact so invalid repetitions stay observable.
    fn relationship_references(
        &self,
        navigation: Vec<HolonReference>,
    ) -> Result<Vec<HolonReference>, HolonError> {
        let mut members = self.targets(CoreRelationshipTypeName::EffectiveInstanceRelationships)?;
        let mut seen = members
            .iter()
            .map(HolonReference::full_reference_id_string)
            .collect::<std::collections::HashSet<_>>();
        members.extend(
            navigation.into_iter().filter(|member| seen.insert(member.full_reference_id_string())),
        );
        Ok(members)
    }

    /// Associates a bound definition with exactly one prepared metadata entry.
    /// Missing or duplicate metadata is an error rather than a guessed schema interpretation.
    fn relationship_metadata<'a>(
        member: &HolonReference,
        prepared: &'a PreparedSchema,
    ) -> Result<&'a PreparedRelationship, HolonError> {
        let identity = member.full_reference_id_string();
        let mut entries = prepared.relationships.iter().filter(|entry| entry.identity == identity);
        let entry = entries.next().ok_or_else(|| {
            HolonError::InvalidState(format!(
                "Missing prepared relationship metadata for {identity}"
            ))
        })?;
        if entries.next().is_some() {
            return Err(HolonError::InvalidState(format!(
                "Duplicate prepared relationship metadata for {identity}"
            )));
        }
        Ok(entry)
    }

    /// Tests the authored instance contract, independently of broader navigation.
    pub(crate) fn declares_relationship(
        &self,
        name: &RelationshipName,
    ) -> Result<bool, HolonError> {
        self.derived.read(|| {
            let members = self.targets(CoreRelationshipTypeName::EffectiveInstanceRelationships)?;
            Ok(!self
                .relationship_bindings_for_members(members, &self.prepared_schema()?, Some(name))?
                .is_empty())
        })
    }

    /// Projects complete saved content vocabulary without hydrating descriptor targets.
    /// Declared contract members survive navigation filtering; inverse members use
    /// the already-filtered navigation products (including maximum-zero exclusion).
    pub(crate) fn saved_content_relationship_bindings(
        &self,
    ) -> Result<Vec<(RelationshipName, RelationshipPolicyBinding)>, HolonError> {
        self.derived.read(|| {
            let members = self.relationship_references(self.navigation_references(None)?)?;
            self.relationship_bindings_for_members(members, &self.prepared_schema()?, None)
        })
    }

    /// Reads a saved named association from existing preparation only. The full
    /// navigation provenance also retains definitions omitted by presentation.
    pub(crate) fn saved_relationship_binding(
        &self,
        name: &RelationshipName,
    ) -> Result<Option<RelationshipPolicyBinding>, HolonError> {
        self.derived.read(|| {
            let prepared = self.prepared_schema()?;
            let navigation = prepared
                .navigation_members
                .iter()
                .map(|id| {
                    HolonReference::smart_from_id(self.holon().space_read_handle(), id.clone())
                })
                .collect();
            let members = self.relationship_references(navigation)?;
            Ok(self
                .relationship_bindings_for_members(members, &prepared, Some(name))?
                .into_iter()
                .find(|(candidate, _)| candidate == name)
                .map(|(_, binding)| binding))
        })
    }

    fn relationship_bindings_for_members(
        &self,
        members: Vec<HolonReference>,
        prepared: &PreparedSchema,
        requested_name: Option<&RelationshipName>,
    ) -> Result<Vec<(RelationshipName, RelationshipPolicyBinding)>, HolonError> {
        let mut seen = std::collections::HashSet::new();
        let mut bindings = Vec::new();
        for member in members {
            let identity = member.full_reference_id_string();
            if !seen.insert(identity.clone()) {
                continue;
            }
            // Recover exact IDs from bound references, never by parsing display identities.
            let descriptor_id = member.holon_id()?;
            let entry = Self::relationship_metadata(&member, prepared)?;
            if requested_name.is_some_and(|name| name != &entry.name) {
                continue;
            }
            if bindings.iter().any(|(name, _)| name == &entry.name) {
                return Err(HolonError::AmbiguousRelationshipTraversal {
                    relationship: entry.name.to_string(),
                    descriptor: self.described_holon_type()?.holon().full_reference_id_string(),
                });
            }
            bindings.push((
                entry.name.clone(),
                RelationshipPolicyBinding { descriptor_id, policy: entry.policy },
            ));
        }
        Ok(bindings)
    }

    /// Reads resolved Dance affordances from the completed graph.
    pub fn afforded_dances(&self) -> Result<Vec<DanceDescriptor>, HolonError> {
        self.derived.read(|| {
            Ok(self
                .targets(CoreRelationshipTypeName::EffectiveAffordsDance)?
                .into_iter()
                .map(DanceDescriptor::from_holon)
                .collect())
        })
    }

    pub fn afforded_commands(&self) -> Result<Vec<CommandDescriptor>, HolonError> {
        self.derived.read(|| {
            Ok(self
                .targets(CoreRelationshipTypeName::EffectiveAffordsCommand)?
                .into_iter()
                .map(CommandDescriptor::from_holon)
                .collect())
        })
    }

    pub fn effective_constraints(&self) -> Result<Vec<HolonReference>, HolonError> {
        self.derived.read(|| self.targets(CoreRelationshipTypeName::EffectiveConstraints))
    }

    pub fn effective_validation_bindings(&self) -> Result<Vec<HolonReference>, HolonError> {
        self.derived.read(|| self.targets(CoreRelationshipTypeName::EffectiveValidationBindings))
    }

    pub fn effective_key_rule(&self) -> Result<KeyRuleDescriptor, HolonError> {
        self.assess_effective_key_rule().map_err(|error| {
            error.into_holon_error(|| {
                let target = self.described_holon_type();
                super::accessor_helpers::descriptor_label(
                    target.as_ref().map_or_else(|_| self.holon(), |target| target.holon()),
                )
            })
        })
    }

    /// Reads the effective Override selection while retaining typed selection defects.
    pub fn assess_effective_key_rule(
        &self,
    ) -> Result<KeyRuleDescriptor, super::KeyRuleResolutionError> {
        let (members, prepared) = self.derived.read(|| {
            Ok((
                self.targets(CoreRelationshipTypeName::EffectiveInstanceKeyRule)?,
                self.prepared_schema()?.key_rule_strategy,
            ))
        })?;
        if let Some(strategy) = prepared {
            let member = match members.as_slice() {
                [member] => member.clone(),
                _ => return KeyRuleDescriptor::select(&members),
            };
            let strategy = strategy.map_err(super::KeyRuleResolutionError::Selection)?;
            return Ok(KeyRuleDescriptor::from_holon(member).with_prepared_strategy(strategy));
        }
        KeyRuleDescriptor::select(&members)
    }

    /// Explicitly validates contribution sequences against their projected result products.
    /// Construction and ordinary projection reads never call this method.
    /// Uses only retained references and source occurrences, never the target lineage.
    pub fn validate_contributions(&self) -> Result<(), HolonError> {
        self.derived.read(|| {
            let contributions = self.contributions()?;
            // Construction leaves this collection empty. There is no claimed
            // Holon-based occurrence sequence to compare with the direct products.
            if contributions.is_empty() {
                return Ok(());
            }
            let context = self.holon().transaction_context();
            let mut grouped =
                std::collections::HashMap::<String, Vec<(i64, HolonReference)>>::new();
            for record in contributions {
                record.validate_provenance()?;
                let name = record.collection()?.base_relationship_name()?.to_string();
                grouped
                    .entry(name)
                    .or_default()
                    .push((record.position()?, record.member()?.member));
            }
            for (source, result, _, _, _) in collections() {
                let mut records =
                    grouped.remove(&source.to_relationship_name().to_string()).unwrap_or_default();
                records.sort_by_key(|(position, _)| *position);
                for (index, (position, _)) in records.iter().enumerate() {
                    if *position != index as i64 {
                        return Err(HolonError::InvalidParameter(
                            "Contribution positions must be contiguous and unique".into(),
                        ));
                    }
                }
                let direct = self
                    .targets(result)?
                    .into_iter()
                    .map(|member| {
                        DefinitionIdentity::for_optional_context(&member, context.as_ref())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if records.is_empty() && direct.is_empty() {
                    continue;
                }
                let expected = records
                    .into_iter()
                    .map(|(_, member)| {
                        DefinitionIdentity::for_optional_context(&member, context.as_ref())
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let mut actual_counts = std::collections::HashMap::new();
                let mut expected_counts = std::collections::HashMap::new();
                for member in &direct {
                    *actual_counts.entry(member.clone()).or_insert(0_usize) += 1;
                }
                for member in &expected {
                    *expected_counts.entry(member.clone()).or_insert(0_usize) += 1;
                }
                if actual_counts != expected_counts || direct != expected {
                    return Err(HolonError::InvalidParameter(
                        "Contribution sequence does not match the effective product".into(),
                    ));
                }
            }
            Ok(())
        })
    }

    /// Reads distinct contribution records. Position is scoped to each source collection.
    pub fn contributions(&self) -> Result<Vec<EffectiveSchemaContribution>, HolonError> {
        self.derived.read(|| {
            self.targets(CoreRelationshipTypeName::EffectiveContributions)?
                .into_iter()
                .map(|holon| Ok(EffectiveSchemaContribution { holon }))
                .collect()
        })
    }
}

impl super::derived_descriptor::DerivedProduct for EffectiveHolonDescriptor {
    fn acquire_product(target: HolonReference) -> Result<Self, HolonError> {
        Self::acquire(target)
    }
    fn retained_result(&self) -> &DerivedDescriptor {
        &self.derived
    }
}

/// One selected source occurrence, represented entirely by ordinary graph state.
pub struct EffectiveSchemaContribution {
    holon: HolonReference,
}
impl EffectiveSchemaContribution {
    /// Narrows a readable transient provenance record.
    pub fn try_from_holon(holon: HolonReference) -> Result<Self, HolonError> {
        require_transient_type(&holon, CoreHolonTypeName::EffectiveSchemaContribution)?;
        Ok(Self { holon })
    }
    /// Returns this record's ordinary transient reference.
    pub fn holon(&self) -> &HolonReference {
        &self.holon
    }
    /// Identifies the authoritative source collection, rather than the result relationship.
    pub fn collection(&self) -> Result<RelationshipDescriptor, HolonError> {
        Ok(RelationshipDescriptor::from_holon(single(
            &self.holon,
            CoreRelationshipTypeName::ContributionCollection,
        )?))
    }

    fn checked_collection(&self) -> Result<RelationshipDescriptor, HolonError> {
        let reference = single(&self.holon, CoreRelationshipTypeName::ContributionCollection)?;
        require_descriptor_category(
            &reference,
            &CoreHolonTypeName::RelationshipType
                .descriptor_key(&CoreHolonTypeName::TypeDescriptor)
                .0,
        )?;
        // Collection authority is independent of relationship direction. Only the
        // seven canonical collections used by construction may identify origins.
        for (_, _, key, _, _) in collections() {
            match resolve_core_descriptor_for(&reference, &key.0) {
                Ok(expected) if same_definition(&reference, &expected)? => {
                    return Ok(RelationshipDescriptor::from_holon(reference));
                }
                Ok(_) | Err(HolonError::HolonNotFound(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Err(HolonError::InvalidParameter("Not an authoritative contribution collection".into()))
    }
    /// Projects the existing provenance shape from this record's relationships.
    pub fn member(&self) -> Result<EffectiveRelationshipMember, HolonError> {
        Ok(EffectiveRelationshipMember {
            member: single(&self.holon, CoreRelationshipTypeName::ContributionMember)?,
            declared_on: single(&self.holon, CoreRelationshipTypeName::ContributionDeclaredOn)?,
        })
    }
    /// Checks the record against its actual authoritative source occurrence.
    /// Does not resolve the target type's lineage or normalize contributions.
    pub fn validate_provenance(&self) -> Result<(), HolonError> {
        let collection = self.checked_collection()?;
        let contribution = self.member()?;
        self.position()?;
        let name = collection.base_relationship_name()?;
        let (_, _, _, category, contract) = collections()
            .into_iter()
            .find(|(source, ..)| source.to_relationship_name() == name)
            .ok_or_else(|| {
                HolonError::InvalidParameter("Unknown contribution collection".into())
            })?;
        if contract {
            require_descriptor_category(&contribution.member, &category.0)?;
        } else if name == CoreRelationshipTypeName::InstanceKeyRule.as_relationship_name() {
            KeyRuleDescriptor::from_holon(contribution.member.clone())
                .resolve()
                .map_err(|error| error.for_descriptor(&contribution.declared_on))?;
        } else {
            if !has_type(
                &contribution.member,
                &resolve_core_descriptor_for(&self.holon, &category.0)?,
            )? {
                return Err(HolonError::InvalidParameter(
                    "Contribution member has the wrong configured type".into(),
                ));
            }
        }
        let members = targets(&contribution.declared_on, name)?;
        for member in members {
            if same_definition(&member, &contribution.member)? {
                return Ok(());
            }
        }
        Err(HolonError::InvalidParameter(
            "Contribution member is absent from its declaring collection".into(),
        ))
    }

    /// Returns this occurrence's nonnegative position in its source collection's sequence.
    pub fn position(&self) -> Result<i64, HolonError> {
        match self.holon.property_value(CorePropertyTypeName::ContributionPosition)? {
            Some(BaseValue::IntegerValue(position)) if position.0 >= 0 => Ok(position.0),
            other => Err(HolonError::InvalidParameter(format!(
                "Invalid ContributionPosition: {other:?}"
            ))),
        }
    }
}

/// Constructs one coherent resolved schema using exactly one complete target-lineage walk.
/// The caller must keep the contributing schema graph unchanged during construction and
/// reconstruct after relevant edits. No instances or replacement definitions are consulted.
pub fn construct_effective_holon_descriptor(
    context: &Arc<TransactionContext>,
    target: HolonReference,
) -> Result<EffectiveHolonDescriptor, HolonError> {
    construct_effective_holon_descriptor_impl(context, target, |_, _| {})
}

/// Controlled profiling entry point for the reference-oriented projection.
#[cfg(feature = "descriptor-performance-profiling")]
pub fn profile_effective_holon_descriptor_construction(
    context: &Arc<TransactionContext>,
    target: HolonReference,
    checkpoint: impl FnMut(&str, &str),
) -> Result<EffectiveHolonDescriptor, HolonError> {
    construct_effective_holon_descriptor_impl(context, target, checkpoint)
}

fn construct_effective_holon_descriptor_impl(
    context: &Arc<TransactionContext>,
    target: HolonReference,
    mut checkpoint: impl FnMut(&str, &str),
) -> Result<EffectiveHolonDescriptor, HolonError> {
    let computed = ComputedEffectiveSchema::resolve_with_checkpoint(&target, &mut checkpoint)?;
    materialize_effective_schema(context, &computed, checkpoint)
}

/// Materializes an already computed projection without traversing its lineage again.
pub(super) fn materialize_effective_schema(
    context: &Arc<TransactionContext>,
    computed: &ComputedEffectiveSchema,
    mut checkpoint: impl FnMut(&str, &str),
) -> Result<EffectiveHolonDescriptor, HolonError> {
    let target = computed.target.clone();
    if !computed.defines_holon_instances()? {
        return Err(HolonError::WrongDescriptorKind {
            expected: CoreHolonTypeName::HolonType.as_holon_name().0,
            found: "other descriptor".into(),
            descriptor: target.reference_id_string(),
        });
    }
    checkpoint("target_category", "");
    let prepared = PreparedSchema::compute(computed)?;
    let mut singular = Vec::new();
    let mut plural = Vec::new();
    for occurrence in computed.navigable_relationships()? {
        let identity = occurrence.member.full_reference_id_string();
        match prepared
            .relationships
            .iter()
            .find(|entry| entry.identity == identity)
            .and_then(|entry| entry.navigation)
            .ok_or_else(|| {
                HolonError::InvalidState("Missing prepared navigation classification".into())
            })? {
            RelationshipNavigation::Disabled => {}
            RelationshipNavigation::Singular => singular.push(occurrence.member.clone()),
            RelationshipNavigation::Plural => plural.push(occurrence.member.clone()),
        }
    }
    checkpoint("navigation", "");
    // Dependencies may publish into the same registry and prune unadmitted
    // construction envelopes. Resolve them before allocating this outer result.
    let (instance_kind, value_kind) =
        super::value_kind::prepare_kind_products(&computed.target, &computed.lineage)?;
    checkpoint("prepared_dependencies", "");
    let result_type = resolve_core_descriptor(
        context,
        &CoreHolonTypeName::EffectiveHolonDescriptor
            .descriptor_key(&CoreHolonTypeName::HolonType)
            .0,
    )?;
    let owner = context.get_space_holon()?;
    let mut result = context.mutation().new_holon(None)?;
    result.add_related_references(CoreRelationshipTypeName::DescribedBy, vec![result_type])?;
    if let Some(space) = &owner {
        result.add_related_references(CoreRelationshipTypeName::OwnedBy, vec![space.clone()])?;
    }
    result.add_related_references(CoreRelationshipTypeName::DescribedHolonType, vec![target])?;
    result.add_related_references(
        CoreRelationshipTypeName::SingularNavigableRelationships,
        singular,
    )?;
    result
        .add_related_references(CoreRelationshipTypeName::PluralNavigableRelationships, plural)?;
    checkpoint("result_allocation", "");
    for collection in &computed.collections {
        let result_name = collection.result.clone();
        let contributions = &collection.occurrences;
        let values = contributions.iter().map(|entry| entry.member.clone()).collect();
        let result_label = result_name.as_relationship_name().to_string();
        result.add_related_references(result_name, values)?;
        checkpoint("product_population", &result_label);
    }
    result.add_related_references(CoreRelationshipTypeName::EffectiveContributions, vec![])?;
    result.with_property_value(
        CorePropertyTypeName::PreparedSchema,
        MapString(
            serde_json::to_string(&prepared)
                .map_err(|error| HolonError::InvalidParameter(error.to_string()))?,
        ),
    )?;
    result.add_related_references(
        CoreRelationshipTypeName::DerivedLineage,
        computed.lineage.clone(),
    )?;
    result.with_property_value(
        CorePropertyTypeName::DerivedInstanceTypeKind,
        MapString(
            serde_json::to_string(&instance_kind)
                .map_err(|e| HolonError::InvalidParameter(e.to_string()))?,
        ),
    )?;
    // HolonType's specialized products above remain authoritative. The common
    // carrier supplies lineage/kind and leaves unrelated category products empty.
    result.with_property_value(
        CorePropertyTypeName::DerivedOrigins,
        MapString("[[],[],[]]".into()),
    )?;
    result.with_property_value(
        CorePropertyTypeName::DerivedValueKind,
        MapString(
            serde_json::to_string(&value_kind)
                .map_err(|e| HolonError::InvalidParameter(e.to_string()))?,
        ),
    )?;
    result.with_property_value(
        CorePropertyTypeName::DerivedRelationshipPolicy,
        MapString("null".into()),
    )?;
    for name in [
        CoreRelationshipTypeName::DerivedConstraints,
        CoreRelationshipTypeName::DerivedValidationBindings,
        CoreRelationshipTypeName::DerivedOperators,
    ] {
        result.add_related_references(name, vec![])?;
    }
    result.mark_as_immutable()?;
    let result = Ok(EffectiveHolonDescriptor::from_constructed_holon(result.into()));
    checkpoint("finalize", "");
    result
}

// Descriptor Runtime owns result pairs; authoritative collections retain their package identities.
pub(super) fn collections(
) -> [(CoreRelationshipTypeName, CoreRelationshipTypeName, MapString, MapString, bool); 7] {
    let holon_type =
        CoreHolonTypeName::HolonType.descriptor_key(&CoreHolonTypeName::TypeDescriptor);
    let type_descriptor = CoreHolonTypeName::TypeDescriptor.as_holon_name();
    [
        (
            CoreRelationshipTypeName::InstanceProperties,
            CoreRelationshipTypeName::EffectiveInstanceProperties,
            holon_type.clone(),
            CoreHolonTypeName::PropertyType.descriptor_key(&CoreHolonTypeName::TypeDescriptor),
            true,
        ),
        (
            CoreRelationshipTypeName::InstanceRelationships,
            CoreRelationshipTypeName::EffectiveInstanceRelationships,
            holon_type.clone(),
            CoreHolonTypeName::DeclaredRelationshipType
                .descriptor_key(&CoreHolonTypeName::RelationshipType),
            true,
        ),
        (
            CoreRelationshipTypeName::AffordsDance,
            CoreRelationshipTypeName::EffectiveAffordsDance,
            holon_type.clone(),
            CoreHolonTypeName::DanceType.descriptor_key(&CoreHolonTypeName::HolonType),
            true,
        ),
        (
            CoreRelationshipTypeName::AffordsCommand,
            CoreRelationshipTypeName::EffectiveAffordsCommand,
            holon_type.clone(),
            CoreHolonTypeName::CommandType.descriptor_key(&CoreHolonTypeName::HolonType),
            true,
        ),
        (
            CoreRelationshipTypeName::ValidationBindings,
            CoreRelationshipTypeName::EffectiveValidationBindings,
            type_descriptor.clone(),
            CoreHolonTypeName::ValidationRule.descriptor_key(&CoreHolonTypeName::HolonType),
            false,
        ),
        (
            CoreRelationshipTypeName::Constraints,
            CoreRelationshipTypeName::EffectiveConstraints,
            type_descriptor,
            CoreHolonTypeName::Constraint.descriptor_key(&CoreHolonTypeName::HolonType),
            false,
        ),
        (
            CoreRelationshipTypeName::InstanceKeyRule,
            CoreRelationshipTypeName::EffectiveInstanceKeyRule,
            holon_type,
            CoreHolonTypeName::KeyRuleType.descriptor_key(&CoreHolonTypeName::HolonType),
            false,
        ),
    ]
    .map(|(source, result, source_type, category, contract)| {
        let key = source.descriptor_key(&source_type, &category);
        (source, result, key, category, contract)
    })
}

fn require_descriptor_category(target: &HolonReference, key: &str) -> Result<(), HolonError> {
    let anchor = resolve_core_descriptor_for(target, key)?;
    if equals_or_extends(target, &anchor)? {
        return Ok(());
    }
    Err(HolonError::WrongDescriptorKind {
        expected: key.into(),
        found: "other descriptor".into(),
        descriptor: target.reference_id_string(),
    })
}
fn require_transient_type(
    holon: &HolonReference,
    name: CoreHolonTypeName,
) -> Result<(), HolonError> {
    let name = name.as_holon_name();
    if !holon.is_transient() {
        return Err(HolonError::InvalidHolonReference(format!("{name} must be transient")));
    }
    holon.is_accessible(AccessType::Read)?;
    require_holon_type(holon, &name)
}
fn targets(
    holon: &HolonReference,
    name: impl ToRelationshipName,
) -> Result<Vec<HolonReference>, HolonError> {
    let collection = holon.related_holons(name)?;
    let members = collection.read().map_err(accessor_helpers::lock_error)?.get_members().clone();
    Ok(members)
}
fn single(
    holon: &HolonReference,
    name: CoreRelationshipTypeName,
) -> Result<HolonReference, HolonError> {
    accessor_helpers::require_single_related(holon, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::test_support::{
        build_key_rule_context, new_descriptor_holon, new_test_holon,
    };
    use crate::WritableHolon;

    fn canonical(
        context: &Arc<TransactionContext>,
        key: &str,
        name: &str,
    ) -> Result<HolonReference, HolonError> {
        Ok(context
            .mutation()
            .stage_new_holon(new_descriptor_holon(context, key, name, "")?)?
            .into())
    }

    /// Attaches explicit directional bounds to a relationship fixture.
    fn constrain(
        context: &Arc<TransactionContext>,
        relationship: &mut HolonReference,
        maximum: Option<i64>,
    ) -> Result<(), HolonError> {
        let descriptor = context.mutation().stage_new_holon(new_descriptor_holon(
            context,
            "cardinality-type",
            "CardinalityConstraint",
            "",
        )?)?;
        let mut constraint = new_test_holon(context, "cardinality")?;
        constraint
            .add_related_holons(CoreRelationshipTypeName::DescribedBy, vec![descriptor.into()])?;
        constraint.with_property_value("Minimum", 0i64)?;
        if let Some(maximum) = maximum {
            constraint.with_property_value("Maximum", maximum)?;
        }
        let constraint = context.mutation().stage_new_holon(constraint)?;
        relationship
            .add_related_holons(CoreRelationshipTypeName::Constraints, vec![constraint.into()])?;
        Ok(())
    }

    #[test]
    fn prepared_collection_inventory_requires_commit_reset() {
        use type_names::ToRelationshipName;
        let source_id = core_types::LocalId(vec![91; 39]);
        for (source, _, _, _, _) in collections() {
            let name = source.to_relationship_name();
            let mut effects = crate::descriptors::DescriptorCommitEffects::default();
            effects.record_relationship_write(&source_id, &name);
            assert!(effects.reset_required(), "Untracked prepared input: {name}");
        }
    }

    #[test]
    fn navigation_partitions_preserve_occurrences_and_omit_only_zero_maximum(
    ) -> Result<(), HolonError> {
        let (context, mut parent, target) = fixture()?;
        let anchor =
            resolve_core_descriptor(&context, "DeclaredRelationshipType.RelationshipType")?;
        let mut members = Vec::new();
        for (name, maximum) in
            [("Disabled", Some(0)), ("One", Some(1)), ("Many", Some(3)), ("Unbounded", None)]
        {
            let mut relationship: HolonReference = context
                .mutation()
                .stage_new_holon(new_descriptor_holon(&context, name, name, "")?)?
                .into();
            relationship
                .add_related_holons(CoreRelationshipTypeName::Extends, vec![anchor.clone()])?;
            relationship
                .add_related_holons(CoreRelationshipTypeName::SourceType, vec![parent.clone()])?;
            relationship
                .add_related_holons(CoreRelationshipTypeName::TargetType, vec![parent.clone()])?;
            relationship.with_property_value(CorePropertyTypeName::IsDefinitional, true)?;
            constrain(&context, &mut relationship, maximum)?;
            members.push(relationship);
        }
        // Repeated authored occurrences remain visible to downstream validation.
        parent.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![members[2].clone(), members[1].clone(), members[0].clone(), members[3].clone()],
        )?;
        let mut child = target.clone();
        child.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![members[1].clone()],
        )?;
        let result = construct_effective_holon_descriptor(&context, target)?;
        let names = |entries: Vec<RelationshipDescriptor>| {
            entries
                .into_iter()
                .map(|entry| entry.base_relationship_name().map(|name| name.to_string()))
                .collect::<Result<Vec<_>, _>>()
        };
        assert_eq!(names(result.singular_navigable_relationships()?)?, ["One", "One"]);
        assert_eq!(names(result.plural_navigable_relationships()?)?, ["Many", "Unbounded"]);
        assert_eq!(names(result.navigable_relationships()?)?, ["One", "One", "Many", "Unbounded"]);
        assert_eq!(
            result.instance_relationships()?.len(),
            5,
            "disabled definitions remain in the schema contract"
        );
        // The consumer accessor must not read constraint targets again.
        let mut constraint =
            targets(&members[1], CoreRelationshipTypeName::Constraints)?[0].clone();
        constraint.with_property_value("Maximum", "malformed")?;
        assert_eq!(result.navigable_relationships()?.len(), 4);
        Ok(())
    }

    #[test]
    fn descriptor_instances_keep_inherited_endpoint_availability() -> Result<(), HolonError> {
        let (context, mut meta_parent, meta_child) = fixture()?;
        let endpoint = resolve_core_descriptor(&context, "RelationshipType.TypeDescriptor")?;
        for (name, maximum) in [
            ("SourceType", Some(1)),
            ("TargetType", Some(1)),
            ("DisabledEndpoint", Some(0)),
            ("ManyEndpoints", None),
        ] {
            let member = navigation_member(&context, &endpoint, name, name, false, maximum)?;
            meta_parent.add_related_holons(
                CoreRelationshipTypeName::InstanceRelationships,
                vec![member],
            )?;
        }
        let effective = construct_effective_holon_descriptor(&context, meta_child.clone())?;
        assert!(effective.navigable_relationships()?.is_empty());
        assert_eq!(effective.instance_relationships()?.len(), 4);
        assert!(effective.get_instance_relationship_by_name("SourceType").is_ok());
        assert!(matches!(
            effective.get_instance_relationship_by_name("DisabledEndpoint"),
            Err(HolonError::DescriptorDeclarationNotFound { .. })
        ));
        // Availability consumes the prepared bounds, never rereads constraints.
        for relationship in effective.instance_relationships()? {
            let mut constraint =
                targets(relationship.holon(), CoreRelationshipTypeName::Constraints)?[0].clone();
            constraint.with_property_value("Maximum", "malformed after preparation")?;
        }
        let mut descriptor = new_test_holon(&context, "relationship-instance")?;
        descriptor.add_related_holons(CoreRelationshipTypeName::DescribedBy, vec![meta_child])?;
        descriptor.add_related_holons(CoreRelationshipTypeName::Extends, vec![endpoint])?;
        let descriptor: HolonReference = descriptor.into();
        let names = |entries: Vec<RelationshipDescriptor>| {
            entries
                .into_iter()
                .map(|entry| entry.base_relationship_name().map(|name| name.to_string()))
                .collect::<Result<Vec<_>, _>>()
        };
        assert_eq!(
            names(effective.available_singular_relationships(&descriptor)?)?,
            ["SourceType", "TargetType"]
        );
        assert_eq!(
            names(effective.available_plural_relationships(&descriptor)?)?,
            ["ManyEndpoints"]
        );
        assert_eq!(effective.available_relationships(&descriptor)?.len(), 3);
        Ok(())
    }

    #[test]
    fn instance_view_combines_governing_and_own_ancestry_without_licensing_own_declarations(
    ) -> Result<(), HolonError> {
        use crate::core_shared_objects::Holon;
        let (context, mut meta_parent, meta_child) = fixture()?;
        canonical(&context, "DerivedDescriptor.HolonType", "DerivedDescriptor")?;
        let mut endpoint = resolve_core_descriptor(&context, "RelationshipType.TypeDescriptor")?;
        let source_type =
            navigation_member(&context, &endpoint, "SourceType", "SourceType", false, Some(1))?;
        let type_descriptor = resolve_core_descriptor(&context, "TypeDescriptor")?;
        let extends = navigation_member(
            &context,
            &type_descriptor,
            "(TypeDescriptor)-[Extends]->(TypeDescriptor)",
            "Extends",
            false,
            Some(1),
        )?;
        meta_parent.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![source_type, extends],
        )?;
        for (name, inverse, maximum) in [
            ("OwnAncestorForward", false, Some(1)),
            ("OwnAncestorInverse", true, Some(1)),
            ("OwnAncestorDisabled", false, Some(0)),
        ] {
            let relationship =
                navigation_member(&context, &endpoint, name, name, inverse, maximum)?;
            endpoint.add_related_holons(CoreRelationshipTypeName::SourceOf, vec![relationship])?;
        }
        let HolonReference::Transient(meta_child) = meta_child else { unreachable!() };
        let meta_child: HolonReference = context.mutation().stage_new_holon(meta_child)?.into();
        let effective = construct_effective_holon_descriptor(&context, meta_child.clone())?;
        assert!(effective.declares_core_extends()?);
        assert!(effective.navigable_relationships()?.iter().all(|entry| entry
            .base_relationship_name()
            .unwrap()
            .to_string()
            != "SourceType"));
        let mut staged = context
            .mutation()
            .stage_new_holon(new_test_holon(&context, "concrete-relationship")?)?;
        staged.add_related_holons_ungoverned(
            CoreRelationshipTypeName::DescribedBy,
            vec![meta_child],
        )?;
        staged.add_related_holons_ungoverned(
            CoreRelationshipTypeName::Extends,
            vec![resolve_core_descriptor(&context, "DeclaredRelationshipType.RelationshipType")?],
        )?;
        staged.with_property_value(CorePropertyTypeName::IsDefinitional, true)?;
        let unlicensed = navigation_member(
            &context,
            &endpoint,
            "OwnDeclaration",
            "OwnDeclaration",
            false,
            Some(1),
        )?;
        staged.add_related_holons_ungoverned(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![unlicensed],
        )?;
        let source: HolonReference = staged.clone().into();
        let view = InstanceRelationshipView::from_effective(&source, &effective, None)?;
        assert!(
            matches!(
                effective.get_instance_relationship_by_name("OwnAncestorForward"),
                Err(HolonError::DescriptorDeclarationNotFound { .. })
            ),
            "a static ElementType contract is not enlarged by one member's own ancestry"
        );
        for name in ["SourceType", "Extends", "OwnAncestorForward"] {
            assert!(view.get_available_relationship_by_name(name).is_ok(), "{name}");
        }
        for name in ["OwnAncestorInverse", "OwnAncestorDisabled", "OwnDeclaration"] {
            assert!(
                matches!(
                    view.get_available_relationship_by_name(name),
                    Err(HolonError::DescriptorDeclarationNotFound { .. })
                ),
                "{name}"
            );
        }
        assert_eq!(view.available(Some(true))?.len(), 3);
        let holon = staged.get_holon_to_commit(&context)?;
        match &mut *holon.write().unwrap() {
            Holon::Staged(staged) => staged.to_committed(core_types::LocalId(vec![44; 39]))?,
            _ => unreachable!(),
        }
        assert!(view.get_available_relationship_by_name("OwnAncestorInverse").is_ok());
        assert_eq!(view.available(Some(true))?.len(), 4);
        // A same-named applicable definition is an ambiguity, never a winner.
        let conflict = navigation_member(
            &context,
            &endpoint,
            "ConflictingSourceType",
            "SourceType",
            false,
            Some(1),
        )?;
        endpoint.add_related_holons(CoreRelationshipTypeName::SourceOf, vec![conflict])?;
        let conflicted = InstanceRelationshipView::from_effective(&source, &effective, None)?;
        assert!(matches!(
            conflicted.get_available_relationship_by_name("SourceType"),
            Err(HolonError::AmbiguousRelationshipTraversal { .. })
        ));
        Ok(())
    }

    #[test]
    fn custom_extends_channel_does_not_grant_core_inheritance() -> Result<(), HolonError> {
        let (context, mut parent, target) = fixture()?;
        let type_descriptor = resolve_core_descriptor(&context, "TypeDescriptor")?;
        navigation_member(
            &context,
            &type_descriptor,
            "(TypeDescriptor)-[Extends]->(TypeDescriptor)",
            "Extends",
            false,
            Some(1),
        )?;
        let member =
            navigation_member(&context, &parent, "ApplicationExtends", "Extends", false, Some(3))?;
        parent.add_related_holons(CoreRelationshipTypeName::InstanceRelationships, vec![member])?;
        let effective = construct_effective_holon_descriptor(&context, target.clone())?;
        let mut source = new_test_holon(&context, "ordinary-application-instance")?;
        source.add_related_holons(CoreRelationshipTypeName::DescribedBy, vec![target])?;
        source
            .add_related_holons(CoreRelationshipTypeName::Extends, vec![source.clone().into()])?;
        let source: HolonReference = source.into();
        let view = InstanceRelationshipView::from_effective(&source, &effective, None)?;
        assert_eq!(view.available(Some(false))?.len(), 1);
        let selected = view.get_available_relationship_by_name("Extends")?;
        assert_eq!(selected.holon().key()?.unwrap().0, "ApplicationExtends");
        Ok(())
    }

    /// Builds a real directional definition for prepared navigation tests.
    fn navigation_member(
        context: &Arc<TransactionContext>,
        source: &HolonReference,
        key: &str,
        name: &str,
        inverse: bool,
        maximum: Option<i64>,
    ) -> Result<HolonReference, HolonError> {
        let category = if inverse {
            "InverseRelationshipType.RelationshipType"
        } else {
            "DeclaredRelationshipType.RelationshipType"
        };
        let mut member = canonical(context, key, name)?;
        member.add_related_holons(
            CoreRelationshipTypeName::Extends,
            vec![resolve_core_descriptor(context, category)?],
        )?;
        member.add_related_holons(CoreRelationshipTypeName::SourceType, vec![source.clone()])?;
        member.add_related_holons(CoreRelationshipTypeName::TargetType, vec![source.clone()])?;
        member.with_property_value(CorePropertyTypeName::IsDefinitional, true)?;
        constrain(context, &mut member, maximum)?;
        Ok(member)
    }

    #[test]
    fn declared_lookup_excludes_inverse_and_preserves_disabled_contracts() -> Result<(), HolonError>
    {
        let (context, mut parent, target) = fixture()?;
        let disabled =
            navigation_member(&context, &parent, "disabled", "Disabled", false, Some(0))?;
        let inverse = navigation_member(&context, &parent, "inverse", "Inverse", true, Some(1))?;
        parent.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![disabled.clone()],
        )?;
        parent.add_related_holons(CoreRelationshipTypeName::SourceOf, vec![inverse.clone()])?;
        let result = construct_effective_holon_descriptor(&context, target.clone())?;
        assert!(same_definition(
            result.get_declared_relationship_by_name("Disabled")?.holon(),
            &disabled
        )?);
        assert!(same_definition(result.get_relationship_by_name("Inverse")?.holon(), &inverse)?);
        for (name, declared) in [("Disabled", false), ("Inverse", true), ("Missing", true)] {
            let found = if declared {
                result.get_declared_relationship_by_name(name).map(|_| ())
            } else {
                result.get_relationship_by_name(name).map(|_| ())
            };
            assert!(matches!(found, Err(HolonError::DescriptorDeclarationNotFound { .. })));
        }
        let before = inheritance::lineage_edge_reads(&target);
        for _ in 0..3 {
            result.get_declared_relationship_by_name("Disabled")?;
            result.get_relationship_by_name("Inverse")?;
        }
        assert_eq!(inheritance::lineage_edge_reads(&target), before);
        Ok(())
    }

    #[test]
    fn prepared_navigation_reports_distinct_same_named_candidates() -> Result<(), HolonError> {
        let (context, mut parent, target) = fixture()?;
        let declared = navigation_member(&context, &parent, "declared", "Shared", false, Some(1))?;
        let inverse = navigation_member(&context, &parent, "inverse", "Shared", true, Some(1))?;
        parent.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![declared.clone()],
        )?;
        parent.add_related_holons(
            CoreRelationshipTypeName::SourceOf,
            vec![declared.clone(), inverse],
        )?;
        let result = construct_effective_holon_descriptor(&context, target)?;
        assert!(matches!(
            result.get_relationship_by_name("Shared"),
            Err(HolonError::AmbiguousRelationshipTraversal { .. })
        ));
        assert!(same_definition(
            result.get_declared_relationship_by_name("Shared")?.holon(),
            &declared
        )?);
        Ok(())
    }

    #[test]
    fn malformed_authored_inverse_is_evidence_but_never_a_mutation_declaration(
    ) -> Result<(), HolonError> {
        let (context, mut parent, target) = fixture()?;
        let inverse =
            navigation_member(&context, &parent, "misplaced-inverse", "Inverse", true, Some(1))?;
        parent
            .add_related_holons(CoreRelationshipTypeName::InstanceRelationships, vec![inverse])?;
        let result = construct_effective_holon_descriptor(&context, target)?;
        assert_eq!(
            result.instance_relationships()?.len(),
            1,
            "retain invalid evidence for validation"
        );
        assert!(result.get_relationship_by_name("Inverse").is_ok());
        assert!(matches!(
            result.get_declared_relationship_by_name("Inverse"),
            Err(HolonError::WrongDescriptorKind { .. })
        ));
        Ok(())
    }

    #[test]
    fn repeated_navigation_identity_remains_selectable_but_duplicate_declarations_fail(
    ) -> Result<(), HolonError> {
        let (context, mut parent, mut target) = fixture()?;
        let member = navigation_member(&context, &parent, "one", "One", false, Some(1))?;
        parent.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![member.clone()],
        )?;
        target.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![member.clone()],
        )?;
        let result = construct_effective_holon_descriptor(&context, target)?;
        assert_eq!(result.navigable_relationships()?.len(), 2);
        assert!(same_definition(result.get_relationship_by_name("One")?.holon(), &member)?);
        assert!(matches!(
            result.get_declared_relationship_by_name("One"),
            Err(HolonError::DuplicateInheritedDeclaration { .. })
        ));
        Ok(())
    }

    #[test]
    fn deletion_permission_is_prepared_once_and_recomputed_after_mutable_edits(
    ) -> Result<(), HolonError> {
        let (context, mut parent, mut target) = fixture()?;
        parent.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, false)?;
        target.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, true)?;
        let before = inheritance::lineage_edge_reads(&target);
        let result = construct_effective_holon_descriptor(&context, target.clone())?;
        assert!(!result.instance_deletion_allowed()?);
        parent.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, "malformed")?;
        for _ in 0..3 {
            assert!(!result.instance_deletion_allowed()?);
        }
        assert_eq!(inheritance::lineage_edge_reads(&target) - before, 1);
        let next = construct_effective_holon_descriptor(&context, target)?;
        assert!(matches!(
            next.instance_deletion_allowed(),
            Err(HolonError::UnexpectedValueType(_, _))
        ));
        assert!(
            next.instance_properties()?.is_empty(),
            "a malformed permission does not suppress unrelated products"
        );
        Ok(())
    }

    #[test]
    fn assembly_reuses_frozen_products_without_another_lineage_walk() -> Result<(), HolonError> {
        let (context, mut parent, mut target) = fixture()?;
        parent.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, false)?;
        let member =
            navigation_member(&context, &parent, "frozen-member", "Member", false, Some(1))?;
        parent.add_related_holons(CoreRelationshipTypeName::InstanceRelationships, vec![member])?;
        target.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, true)?;
        let mut source = new_test_holon(&context, "frozen-instance")?;
        source.add_related_holons(CoreRelationshipTypeName::DescribedBy, vec![target.clone()])?;
        let source: HolonReference = source.into();
        let product;
        {
            let _scope = context.begin_frozen_validation()?;
            product = EffectiveHolonDescriptor::acquire(target.clone())?;
            let before = inheritance::lineage_edge_reads(&target);
            let found =
                EffectiveHolonDescriptor::find_prepared(&target)?.expect("prepared frozen schema");
            assert!(
                EffectiveHolonDescriptor::find_in_context(&context, &target)?.is_none(),
                "saved-schema restoration must not consume a mutable frozen projection"
            );
            assert_eq!(product.holon(), found.holon());
            super::effective_relationships::relationship_declaration_for_assembly(
                &source, "Member",
            )?;
            assert_eq!(inheritance::lineage_edge_reads(&target), before);
        }
        assert!(EffectiveHolonDescriptor::find_prepared(&target)?.is_none());
        assert!(matches!(product.instance_deletion_allowed(), Err(HolonError::ObsoleteSession)));
        target.with_property_value(CorePropertyTypeName::InstanceDeletionAllowed, false)?;
        assert!(!EffectiveHolonDescriptor::acquire(target)?.instance_deletion_allowed()?);
        Ok(())
    }

    #[test]
    fn malformed_cardinality_is_a_construction_error() -> Result<(), HolonError> {
        let (context, mut parent, target) = fixture()?;
        let mut member: HolonReference = context
            .mutation()
            .stage_new_holon(new_descriptor_holon(&context, "Broken", "Broken", "")?)?
            .into();
        member.add_related_holons(CoreRelationshipTypeName::SourceType, vec![parent.clone()])?;
        parent.add_related_holons(CoreRelationshipTypeName::InstanceRelationships, vec![member])?;
        let error = construct_effective_holon_descriptor(&context, target)
            .err()
            .expect("missing bounds must fail");
        assert!(error.to_string().contains("no direct CardinalityConstraint"));
        Ok(())
    }

    fn fixture() -> Result<(Arc<TransactionContext>, HolonReference, HolonReference), HolonError> {
        let context = build_key_rule_context()?;
        let descriptor_root = canonical(&context, "TypeDescriptor", "TypeDescriptor")?;
        let mut root = new_descriptor_holon(&context, "HolonType.TypeDescriptor", "HolonType", "")?;
        root.add_related_holons(CoreRelationshipTypeName::Extends, vec![descriptor_root])?;
        let root: HolonReference = context.mutation().stage_new_holon(root)?.into();
        canonical(
            &context,
            &CoreHolonTypeName::EffectiveHolonDescriptor
                .descriptor_key(&CoreHolonTypeName::HolonType)
                .0,
            "EffectiveHolonDescriptor",
        )?;
        canonical(
            &context,
            &CoreHolonTypeName::EffectiveSchemaContribution
                .descriptor_key(&CoreHolonTypeName::HolonType)
                .0,
            "EffectiveSchemaContribution",
        )?;
        canonical(&context, "Constraint.HolonType", "Constraint")?;
        canonical(&context, "ValidationRule.HolonType", "ValidationRule")?;
        let relationship_root =
            canonical(&context, "RelationshipType.TypeDescriptor", "RelationshipType")?;
        for (key, name) in [
            ("DeclaredRelationshipType.RelationshipType", "DeclaredRelationshipType"),
            ("InverseRelationshipType.RelationshipType", "InverseRelationshipType"),
        ] {
            let mut category = new_descriptor_holon(&context, key, name, "")?;
            category.add_related_holons(
                CoreRelationshipTypeName::Extends,
                vec![relationship_root.clone()],
            )?;
            context.mutation().stage_new_holon(category)?;
        }
        for (name, _, key, _, _) in collections() {
            if matches!(
                name,
                CoreRelationshipTypeName::AffordsDance | CoreRelationshipTypeName::AffordsCommand
            ) {
                continue;
            }
            let mut source = new_descriptor_holon(&context, &key.0, &format!("{name:?}"), "")?;
            source.with_property_value(
                "AllowsDuplicates",
                matches!(name, CoreRelationshipTypeName::Constraints),
            )?;
            source.with_property_value("IsOrdered", false)?;
            source.add_related_holons(
                CoreRelationshipTypeName::Extends,
                vec![resolve_core_descriptor(
                    &context,
                    "DeclaredRelationshipType.RelationshipType",
                )?],
            )?;
            context.mutation().stage_new_holon(source)?;
        }
        let mut parent = new_test_holon(&context, "parent")?;
        parent.add_related_holons(CoreRelationshipTypeName::Extends, vec![root])?;
        parent.add_related_holons(
            CoreRelationshipTypeName::InstanceKeyRule,
            vec![resolve_core_descriptor(&context, "Canonical.NoneRule")?],
        )?;
        let parent: HolonReference = context.mutation().stage_new_holon(parent)?.into();
        let mut child = new_test_holon(&context, "child")?;
        child.add_related_holons(CoreRelationshipTypeName::Extends, vec![parent.clone()])?;
        Ok((context, parent, child.into()))
    }

    #[test]
    fn indexed_lookup_counts_only_saved_targets_without_source_diagnosis() -> Result<(), HolonError>
    {
        use crate::core_shared_objects::read_observations::DerivationProbe;
        let (context, target, _) = fixture()?;
        let saved = HolonReference::smart_from_id(
            context.space_read_handle(),
            core_types::HolonId::Local(core_types::LocalId(vec![1; 39])),
        );
        let registry = Arc::new(
            crate::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry::new(
                &context.space_manager(),
            ),
        );
        context.space_manager().attach_descriptor_registry(&registry);
        let probe = DerivationProbe::start(true);
        assert!(EffectiveHolonDescriptor::find_in_context(&context, &target)?.is_none());
        assert!(EffectiveHolonDescriptor::find_in_context(&context, &saved)?.is_none());
        let counts = probe.finish().0;
        assert_eq!(counts["registry_lookups"], 1);
        assert!(!counts.contains_key("registry_entries_examined"));
        assert!(!counts.contains_key("structural_diagnoses"));
        Ok(())
    }

    #[test]
    fn unsaved_schema_result_is_keyless_sealed_and_walks_target_lineage_once(
    ) -> Result<(), HolonError> {
        let (context, mut parent, mut target) = fixture()?;
        parent.with_property_value(CorePropertyTypeName::DefinesInstanceTypeKind, true)?;
        target.with_property_value(CorePropertyTypeName::DefinesInstanceTypeKind, false)?;
        let target_before = inheritance::lineage_edge_reads(&target);
        let parent_before = inheritance::lineage_edge_reads(&parent);
        let result = construct_effective_holon_descriptor(&context, target.clone())?;
        assert!(result.holon().key()?.is_none());
        assert_eq!(result.instance_type_kind()?.as_ref(), Some(&parent));
        // A completed result retains the chosen anchor; reading it never walks
        // the edited lineage or reclassifies a previously constructed snapshot.
        target.with_property_value(CorePropertyTypeName::DefinesInstanceTypeKind, true)?;
        assert_eq!(result.instance_type_kind()?.as_ref(), Some(&parent));
        assert!(same_definition(result.described_holon_type()?.holon(), &target)?);
        assert!(result.instance_properties()?.is_empty());
        assert!(result.instance_relationships()?.is_empty());
        assert!(result.navigable_relationships()?.is_empty());
        assert!(result.afforded_dances()?.is_empty());
        assert!(result.afforded_commands()?.is_empty());
        assert!(result.effective_constraints()?.is_empty());
        assert!(result.effective_validation_bindings()?.is_empty());
        assert!(result.effective_key_rule()?.is_keyless()?);
        let contributions = result.contributions()?;
        assert!(contributions.is_empty());
        assert_eq!(inheritance::lineage_edge_reads(&target) - target_before, 1);
        assert_eq!(inheritance::lineage_edge_reads(&parent) - parent_before, 1);
        let mut reference = result.holon().clone();
        assert!(reference.with_property_value("Corrupt", true).is_err());
        let collection = reference.related_holons("EffectiveContributions")?;
        assert!(collection.snapshot().unwrap().add_references(vec![target.clone()]).is_err());
        let second = construct_effective_holon_descriptor(&context, target)?;
        assert!(!same_definition(result.holon(), second.holon())?);
        context.dispose()?;
        assert!(result.effective_key_rule().is_err());
        Ok(())
    }

    #[test]
    fn computed_provenance_preserves_repeated_occurrences_without_holons() -> Result<(), HolonError>
    {
        let (context, mut parent, mut child) = fixture()?;
        let mut constraint = new_test_holon(&context, "constraint")?;
        constraint.with_descriptor(resolve_core_descriptor(&context, "Constraint.HolonType")?)?;
        let constraint: HolonReference = context.mutation().stage_new_holon(constraint)?.into();
        parent
            .add_related_holons(CoreRelationshipTypeName::Constraints, vec![constraint.clone()])?;
        child.add_related_holons(
            CoreRelationshipTypeName::Constraints,
            vec![constraint.clone(), constraint.clone()],
        )?;
        let computed = ComputedEffectiveSchema::resolve(&child)?;
        let occurrences = computed.contributions(CoreRelationshipTypeName::Constraints);
        assert_eq!(occurrences.len(), 3);
        for (index, occurrence) in occurrences.iter().enumerate() {
            assert!(same_definition(&occurrence.member, &constraint)?);
            assert!(same_definition(
                &occurrence.declared_on,
                if index == 0 { &parent } else { &child }
            )?);
            assert_eq!(occurrence.local_position, [0, 0, 1][index]);
        }
        let before = context.lookup().transient_count()?;
        let result = computed.materialize(&context)?;
        assert_eq!(context.lookup().transient_count()? - before, 1);
        assert_eq!(result.effective_constraints()?.len(), 3);
        assert!(
            targets(result.holon(), CoreRelationshipTypeName::EffectiveContributions)?.is_empty()
        );
        Ok(())
    }

    #[test]
    fn products_preserve_repeated_constraint_and_binding_declarations() -> Result<(), HolonError> {
        let (context, mut parent, mut child) = fixture()?;
        for (source, category) in [
            (CoreRelationshipTypeName::Constraints, "Constraint.HolonType"),
            (CoreRelationshipTypeName::ValidationBindings, "ValidationRule.HolonType"),
        ] {
            let (_, _, key, _, _) = collections()
                .into_iter()
                .find(|(name, ..)| {
                    name.clone().to_relationship_name() == source.clone().to_relationship_name()
                })
                .unwrap();
            let mut source_descriptor = resolve_core_descriptor(&context, &key.0)?;
            source_descriptor.with_property_value("AllowsDuplicates", false)?;
            let mut member = new_test_holon(&context, &format!("{source:?}-member"))?;
            member.with_descriptor(resolve_core_descriptor(&context, category)?)?;
            let member: HolonReference = context.mutation().stage_new_holon(member)?.into();
            parent.add_related_holons(source.clone(), vec![member.clone()])?;
            child.add_related_holons(source, vec![member.clone(), member])?;
        }
        let computed = ComputedEffectiveSchema::resolve(&child)?;
        let before = context.lookup().transient_count()?;
        let result = computed.materialize(&context)?;
        assert_eq!(context.lookup().transient_count()? - before, 1);
        assert_eq!(result.effective_constraints()?.len(), 3);
        assert_eq!(result.effective_validation_bindings()?.len(), 3);
        assert!(
            targets(result.holon(), CoreRelationshipTypeName::EffectiveContributions)?.is_empty()
        );
        for source in
            [CoreRelationshipTypeName::Constraints, CoreRelationshipTypeName::ValidationBindings]
        {
            let occurrences = computed.contributions(source);
            assert_eq!(occurrences.len(), 3);
            for (index, occurrence) in occurrences.iter().enumerate() {
                assert_eq!(occurrence.local_position, [0, 0, 1][index]);
                assert!(same_definition(
                    &occurrence.declared_on,
                    if index == 0 { &parent } else { &child }
                )?);
            }
        }
        Ok(())
    }

    #[test]
    fn populated_collections_match_direct_products_and_key_override_origin(
    ) -> Result<(), HolonError> {
        let (context, mut parent, mut child) = fixture()?;
        for (source_name, _, key, category, contract) in collections() {
            if matches!(source_name, CoreRelationshipTypeName::InstanceKeyRule) {
                continue;
            }
            let anchor = match resolve_core_descriptor(&context, &category.0) {
                Ok(anchor) => anchor,
                Err(HolonError::HolonNotFound(_)) => {
                    canonical(&context, &category.0, category.0.split('.').next().unwrap())?
                }
                Err(error) => return Err(error),
            };
            if matches!(
                source_name,
                CoreRelationshipTypeName::AffordsDance | CoreRelationshipTypeName::AffordsCommand
            ) {
                let mut source =
                    new_descriptor_holon(&context, &key.0, &format!("{source_name:?}"), "")?;
                source.with_property_value("AllowsDuplicates", false)?;
                source.with_property_value("IsOrdered", false)?;
                source.add_related_holons(
                    CoreRelationshipTypeName::Extends,
                    vec![resolve_core_descriptor(
                        &context,
                        "InverseRelationshipType.RelationshipType",
                    )?],
                )?;
                context.mutation().stage_new_holon(source)?;
            }
            let mut member = new_descriptor_holon(
                &context,
                &format!("{source_name:?}-member"),
                &format!("{source_name:?}Member"),
                "",
            )?;
            if contract {
                member.add_related_holons(CoreRelationshipTypeName::Extends, vec![anchor])?;
                if matches!(source_name, CoreRelationshipTypeName::InstanceRelationships) {
                    member.with_property_value(CorePropertyTypeName::IsDefinitional, true)?;
                    member.add_related_holons(
                        CoreRelationshipTypeName::SourceType,
                        vec![parent.clone()],
                    )?;
                    member.add_related_holons(
                        CoreRelationshipTypeName::TargetType,
                        vec![parent.clone()],
                    )?;
                }
            } else {
                member.with_descriptor(anchor)?;
            }
            if matches!(source_name, CoreRelationshipTypeName::InstanceRelationships) {
                let mut reference: HolonReference = member.clone().into();
                constrain(&context, &mut reference, None)?;
            }
            let member: HolonReference = context.mutation().stage_new_holon(member)?.into();
            parent.add_related_holons(source_name.clone(), vec![member.clone()])?;
        }
        child.add_related_holons(
            CoreRelationshipTypeName::InstanceKeyRule,
            vec![resolve_core_descriptor(&context, "Canonical.NoneRule")?],
        )?;
        let direct = HolonDescriptor::from_holon(child.clone());
        let computed = ComputedEffectiveSchema::resolve(&child)?;
        let result = computed.materialize(&context)?;

        let ids = |references: Vec<HolonReference>| {
            references.into_iter().map(|r| r.full_reference_id_string()).collect::<Vec<_>>()
        };
        assert_eq!(
            ids(result.instance_properties()?.into_iter().map(|p| p.holon().clone()).collect()),
            ids(direct
                .instance_properties_for_assembly()?
                .into_iter()
                .map(|p| p.holon().clone())
                .collect())
        );
        assert_eq!(
            ids(result.instance_relationships()?.into_iter().map(|r| r.holon().clone()).collect()),
            ids(direct
                .instance_relationships_for_assembly()?
                .into_iter()
                .map(|r| r.holon().clone())
                .collect())
        );
        assert_eq!(
            ids(result.afforded_dances()?.into_iter().map(|d| d.holon().clone()).collect()),
            ids(direct
                .afforded_dances_for_assembly()?
                .into_iter()
                .map(|d| d.holon().clone())
                .collect())
        );
        assert_eq!(
            ids(result.afforded_commands()?.into_iter().map(|c| c.holon().clone()).collect()),
            ids(direct.afforded_commands()?.into_iter().map(|c| c.holon().clone()).collect())
        );
        assert_eq!(
            ids(result.effective_constraints()?),
            ids(direct.effective_constraints()?.into_iter().map(|c| c.member).collect())
        );
        assert_eq!(
            ids(result.effective_validation_bindings()?),
            ids(direct.effective_validation_bindings()?.into_iter().map(|b| b.member).collect())
        );
        assert!(same_definition(
            result.effective_key_rule()?.holon(),
            direct.effective_key_rule()?.holon()
        )?);
        assert_eq!(result.navigable_relationships()?.len(), 1);
        assert!(
            targets(result.holon(), CoreRelationshipTypeName::EffectiveContributions)?.is_empty()
        );
        let key_rule = result.effective_key_rule()?.holon().clone();
        for (source, ..) in collections() {
            let occurrences = computed.contributions(source);
            assert_eq!(occurrences.len(), 1);
            let occurrence = &occurrences[0];
            assert!(same_definition(
                &occurrence.declared_on,
                if same_definition(&occurrence.member, &key_rule)? { &child } else { &parent }
            )?);
            assert_eq!(occurrence.local_position, 0);
        }
        Ok(())
    }

    #[test]
    fn staged_child_with_no_materialized_inverse_index_constructs() -> Result<(), HolonError> {
        let (context, _, child) = fixture()?;
        let HolonReference::Transient(child) = child else { unreachable!() };
        let child = context.mutation().stage_new_holon(child)?;
        let result = construct_effective_holon_descriptor(&context, child.into())?;
        assert!(result.navigable_relationships()?.is_empty());
        Ok(())
    }

    #[test]
    fn cycles_fail_but_invalid_key_rule_cardinality_remains_projectable() -> Result<(), HolonError>
    {
        let (context, _, mut child) = fixture()?;
        let mut cycle = new_test_holon(&context, "cycle")?;
        cycle.add_related_holons(CoreRelationshipTypeName::Extends, vec![cycle.clone().into()])?;
        assert!(construct_effective_holon_descriptor(&context, cycle.into()).is_err());
        child.add_related_holons(
            CoreRelationshipTypeName::InstanceKeyRule,
            vec![
                resolve_core_descriptor(&context, "Canonical.NoneRule")?,
                resolve_core_descriptor(&context, "Canonical.TypeNameRule")?,
            ],
        )?;
        let computed = ComputedEffectiveSchema::resolve(&child)?;
        assert!(matches!(
            computed.assess_effective_key_rule(),
            Err(super::super::KeyRuleResolutionError::Selection(
                super::super::KeyRuleSelectionDefect::MultipleSelections { count: 2 }
            ))
        ));
        let result = construct_effective_holon_descriptor(&context, child)?;
        assert_eq!(
            targets(result.holon(), CoreRelationshipTypeName::EffectiveInstanceKeyRule)?.len(),
            2
        );
        assert!(matches!(
            result.assess_effective_key_rule(),
            Err(super::super::KeyRuleResolutionError::Selection(
                super::super::KeyRuleSelectionDefect::MultipleSelections { count: 2 }
            ))
        ));
        let root = resolve_core_descriptor(&context, "HolonType.TypeDescriptor")?;
        let result = construct_effective_holon_descriptor(&context, root)?;
        assert!(
            targets(result.holon(), CoreRelationshipTypeName::EffectiveInstanceKeyRule)?.is_empty()
        );
        assert!(matches!(
            result.assess_effective_key_rule(),
            Err(super::super::KeyRuleResolutionError::Selection(
                super::super::KeyRuleSelectionDefect::MissingSelection
            ))
        ));
        Ok(())
    }
}
