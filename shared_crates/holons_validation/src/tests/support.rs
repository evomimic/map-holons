use holons_core::core_shared_objects::transient_holon_manager::ToHolonCloneModel;
use std::{
    any::Any,
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use crate::{DescriptorRuleProducts, ResolvedValidationBinding, ValidationCollector};
use base_types::MapString;
use core_types::{HolonError, HolonId, LocalId, RelationshipName, ValidationSubjectPath};
use holons_core::core_shared_objects::{
    space_manager::HolonSpaceManager, transactions::TransactionContext, Holon, WritableRelationship,
};
use holons_core::{
    HolonCollection, HolonReference, HolonServiceApi, ReadableHolon, RelationshipMap,
    ServiceRoutingPolicy, StagedReference, TransientReference, WritableHolon,
};
use type_names::CoreRelationshipTypeName as R;
use type_names::{CoreRelationshipTypeName, CoreValidationRuleName};

/// Reconstruct a detached fixture map through the checked owned boundary.
pub(super) fn replace_relationship(
    relationships: &mut RelationshipMap,
    name: RelationshipName,
    collection: HolonCollection,
) -> Result<(), HolonError> {
    let mut owned = relationships
        .iter()
        .into_iter()
        .map(|(name, handle)| Ok((name, handle.snapshot()?)))
        .collect::<Result<HashMap<_, _>, HolonError>>()?;
    owned.insert(name, collection);
    *relationships = RelationshipMap::from_collections(owned)?;
    Ok(())
}

pub(super) fn without_relationship(
    relationships: &holons_core::StagedRelationshipMap,
    omitted: &RelationshipName,
) -> Result<holons_core::StagedRelationshipMap, HolonError> {
    let owned = relationships
        .iter()
        .filter(|(name, _)| name != omitted)
        .map(|(name, handle)| Ok((name, handle.snapshot()?)))
        .collect::<Result<BTreeMap<_, _>, HolonError>>()?;
    holons_core::StagedRelationshipMap::from_collections(owned)
}

/// Explicit saved snapshots only; unexpected writes and unbounded reads fail tests.
#[derive(Debug, Default)]
struct FixtureStorage {
    holons: HashMap<HolonId, holons_core::core_shared_objects::holon::SavedHolon>,
    relationships: HashMap<(HolonId, RelationshipName), Vec<HolonId>>,
    reads: std::sync::atomic::AtomicUsize,
    node_reads: std::sync::atomic::AtomicUsize,
    key_lookup_keys: std::sync::Mutex<Vec<MapString>>,
    key_lookup_reads: std::sync::atomic::AtomicUsize,
    lineage_reads: std::sync::atomic::AtomicUsize,
    keyed_lineages: std::sync::Mutex<HashMap<MapString, Vec<LocalId>>>,
    lineage_read_error: std::sync::Mutex<Option<HolonError>>,
    read_errors: HashMap<HolonId, HolonError>,
    relationship_read_overrides:
        std::sync::Mutex<HashMap<(HolonId, RelationshipName), Option<HolonError>>>,
    reads_by_source: std::sync::Mutex<HashMap<(HolonId, RelationshipName), usize>>,
    reads_by_relationship: std::sync::Mutex<HashMap<RelationshipName, usize>>,
}
impl HolonServiceApi for FixtureStorage {
    /// Supplies the saved contract used by ordinary cloning. These fixture snapshots
    /// omit the runtime package; construction/transport conformance belongs to Sweettests.
    fn construct_effective_holon_descriptor_internal(
        &self,
        context: &Arc<TransactionContext>,
        target: HolonReference,
    ) -> Result<holons_core::descriptors::EffectiveHolonDescriptor, HolonError> {
        use holons_core::descriptors::{
            ComputedEffectiveSchema, Descriptor, EffectiveHolonDescriptor, PreparedRelationship,
            PreparedSchema, RelationshipDescriptor,
        };
        let schema = ComputedEffectiveSchema::resolve(&target)?;
        let declarations = schema
            .contributions(R::InstanceRelationships)
            .iter()
            .map(|entry| entry.member.clone())
            .collect::<Vec<_>>();
        let relationships = declarations
            .iter()
            .map(|member| {
                let descriptor = RelationshipDescriptor::from_holon(member.clone());
                Ok(PreparedRelationship {
                    navigation: Some(holons_core::descriptors::RelationshipNavigation::Plural),
                    identity: descriptor.holon().full_reference_id_string(),
                    name: descriptor.base_relationship_name()?,
                    policy: holons_core::RelationshipCachePolicy::Reuse,
                    updateable: true,
                    membership_fixed_at_first_commit: None,
                    target_binding: None,
                    is_definitional: None,
                })
            })
            .collect::<Result<Vec<_>, HolonError>>()?;
        let mut result = context.mutation().new_holon(None)?;
        result.add_related_holons(R::DescribedHolonType, vec![target])?;
        let mut prepared = PreparedSchema {
            relationships,
            lineage: schema
                .lineage
                .iter()
                .map(ReadableHolon::holon_id)
                .collect::<Result<_, _>>()?,
            ..Default::default()
        };
        // Preserve all assessment products and their origins when the ordinary
        // acquisition publishes this saved fixture in the Session registry.
        for (source, product) in [
            (R::InstanceProperties, R::EffectiveInstanceProperties),
            (R::InstanceRelationships, R::EffectiveInstanceRelationships),
            (R::AffordsDance, R::EffectiveAffordsDance),
            (R::AffordsCommand, R::EffectiveAffordsCommand),
            (R::ValidationBindings, R::EffectiveValidationBindings),
            (R::Constraints, R::EffectiveConstraints),
            (R::InstanceKeyRule, R::EffectiveInstanceKeyRule),
        ] {
            let entries = schema.contributions(source);
            result.add_related_holons(
                product,
                entries.iter().map(|entry| entry.member.clone()).collect(),
            )?;
            prepared.origins.push(
                entries
                    .iter()
                    .map(|entry| Ok((entry.declared_on.holon_id()?, entry.local_position)))
                    .collect::<Result<_, HolonError>>()?,
            );
        }
        result.with_property_value(
            "PreparedSchema",
            serde_json::to_string(&prepared)
                .map_err(|error| HolonError::InvalidParameter(error.to_string()))?,
        )?;
        result.mark_as_immutable()?;
        Ok(EffectiveHolonDescriptor::from_constructed_holon(result.into()))
    }

    fn construct_derived_descriptor_internal(
        &self,
        context: &Arc<TransactionContext>,
        target: HolonReference,
    ) -> Result<holons_core::descriptors::DerivedDescriptor, HolonError> {
        holons_core::descriptors::construct_derived_descriptor(context, target)
    }

    fn relationship_cache_policy(
        &self,
        _: &Arc<TransactionContext>,
        source: &HolonId,
        name: &RelationshipName,
    ) -> Result<Option<holons_core::RelationshipCachePolicy>, HolonError> {
        if self
            .relationship_read_overrides
            .lock()
            .unwrap()
            .contains_key(&(source.clone(), name.clone()))
        {
            return Ok(Some(holons_core::RelationshipCachePolicy::Fresh));
        }
        Ok(Some(holons_core::RelationshipCachePolicy::Reuse))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
    fn commit_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &[StagedReference],
    ) -> Result<TransientReference, HolonError> {
        panic!("validator must not commit")
    }
    fn delete_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &LocalId,
    ) -> Result<(), HolonError> {
        panic!("validator must not delete")
    }
    fn fetch_all_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        source: &HolonId,
    ) -> Result<RelationshipMap, HolonError> {
        let mut result = HashMap::new();
        for (id, name) in self.relationships.keys() {
            if id == source {
                let collection = self.fetch_related_holons_internal(context, source, name)?;
                result.insert(name.clone(), collection);
            }
        }
        RelationshipMap::from_collections(result)
    }
    fn fetch_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        id: &HolonId,
    ) -> Result<Holon, HolonError> {
        self.node_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(error) = self.read_errors.get(id) {
            return Err(error.clone());
        }
        Ok(Holon::Saved(self.holons.get(id).expect("unexpected storage read").clone()))
    }
    fn fetch_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        source: &HolonId,
        name: &RelationshipName,
    ) -> Result<HolonCollection, HolonError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self.reads_by_source.lock().unwrap().entry((source.clone(), name.clone())).or_default() +=
            1;
        *self.reads_by_relationship.lock().unwrap().entry(name.clone()).or_default() += 1;
        if let Some(Some(error)) =
            self.relationship_read_overrides.lock().unwrap().get(&(source.clone(), name.clone()))
        {
            return Err(error.clone());
        }
        assert!(self.holons.contains_key(source), "unexpected storage relationship read");
        let mut collection = HolonCollection::new_transient();
        if let Some(targets) = self.relationships.get(&(source.clone(), name.clone())) {
            collection.add_references(
                targets
                    .iter()
                    .map(|id| {
                        HolonReference::smart_from_id(context.space_read_handle(), id.clone())
                    })
                    .collect(),
            )?;
        }
        Ok(collection)
    }
    fn get_all_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
    ) -> Result<HolonCollection, HolonError> {
        panic!("unexpected unbounded traversal")
    }
    fn load_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: TransientReference,
    ) -> Result<TransientReference, HolonError> {
        panic!("validator must not load")
    }
    fn get_saved_lineage_roots_by_key_internal(
        &self,
        _: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<Vec<LocalId>, HolonError> {
        self.lineage_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(error) = &*self.lineage_read_error.lock().unwrap() {
            return Err(error.clone());
        }
        Ok(self.keyed_lineages.lock().unwrap().get(key).cloned().unwrap_or_default())
    }

    fn get_saved_holon_by_key_internal(
        &self,
        context: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<holons_core::SmartReference, HolonError> {
        self.key_lookup_reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.key_lookup_keys.lock().unwrap().push(key.clone());
        use type_names::ToPropertyName;
        for (id, holon) in &self.holons {
            if holon.property_map().get(&"Key".to_property_name())
                == Some(&base_types::BaseValue::StringValue(key.clone()))
            {
                return Ok(holons_core::SmartReference::new_from_id(
                    context.space_read_handle(),
                    id.clone(),
                ));
            }
        }
        Err(HolonError::HolonNotFound(key.to_string()))
    }
}

/// A small graph with real bound references and the canonical rule anchors.
pub(super) struct Fixture {
    pub context: Arc<TransactionContext>,
    pub nodes: BTreeMap<String, HolonReference>,
    saved_storage: Option<Arc<FixtureStorage>>,
    _registry: Arc<
        holons_core::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry,
    >,
}

pub(super) fn subject_rules(
) -> impl Iterator<Item = (CoreValidationRuleName, &'static str, &'static str)> {
    CoreValidationRuleName::all().filter_map(|name| {
        let registration = crate::dispatch::registration(name);
        matches!(registration.implementation, Some(crate::dispatch::RuleImplementation::Subject(_)))
            .then_some((name, registration.family.key(), registration.declaring.key()))
    })
}

/// Native representation handlers, excluding semantic rules that also constrain native kind.
pub(super) fn native_kind_rules(
) -> impl Iterator<Item = (CoreValidationRuleName, &'static str, &'static str)> {
    subject_rules().filter(|(name, _, _)| {
        matches!(
            name,
            CoreValidationRuleName::BaseValueKindMatchesString
                | CoreValidationRuleName::BaseValueKindMatchesInteger
                | CoreValidationRuleName::BaseValueKindMatchesBoolean
                | CoreValidationRuleName::BaseValueKindMatchesBytes
                | CoreValidationRuleName::BaseValueKindMatchesEnum
        )
    })
}

impl Fixture {
    /// Opens structural evidence for one unchanged assessment; share it across its consumers.
    pub fn diagnoses(&self) -> Arc<crate::assessment::structural_diagnoses::StructuralDiagnoses> {
        Arc::new(crate::assessment::structural_diagnoses::StructuralDiagnoses::new(&self.context))
    }

    /// Uses production preparation for declaration tests, including unattached constraints.
    pub fn constraint_packages(
        &self,
        diagnoses: Arc<crate::assessment::structural_diagnoses::StructuralDiagnoses>,
    ) -> Result<crate::assessment::descriptor_package::DescriptorPackages, HolonError> {
        let mut roots = Vec::new();
        for reference in self.nodes.values() {
            if diagnoses.get(reference)?.valid_lineage().is_some_and(|lineage| {
                lineage.contains_role(type_names::CoreDefinitionRole::TypeDescriptor)
            }) {
                roots.push(reference.clone());
            }
        }
        let subjects = crate::assessment::descriptor_package::DeclarationSubject::resolve_all(
            &self.nodes.values().cloned().collect::<Vec<_>>(),
        )?;
        // Commit makes every governor a root, whether or not its lineage is usable.
        roots.extend(subjects.iter().filter_map(|subject| subject.governor.clone()));
        let packages =
            crate::assessment::descriptor_package::DescriptorPackages::construct_with_observer(
                &self.context,
                &roots,
                &subjects,
                &crate::assessment::schema_view::SchemaWorkset { schemas: Vec::new() },
                diagnoses,
                &mut |_| {},
            )?;
        Ok(packages)
    }

    /// Opens an empty schema snapshot for bootstrap precondition tests.
    pub fn empty() -> Result<Self, HolonError> {
        let manager = HolonSpaceManager::new_with_managers(
            None,
            Arc::new(FixtureStorage::default()),
            None,
            ServiceRoutingPolicy::BlockExternal,
        );
        let context = manager.get_transaction_manager().open_public_transaction(manager.clone())?;
        let registry = Arc::new(holons_core::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry::new(&manager));
        manager.attach_descriptor_registry(&registry);
        Ok(Self { context, nodes: BTreeMap::new(), saved_storage: None, _registry: registry })
    }

    pub fn new() -> Result<Self, HolonError> {
        let mut fixture = Self::empty()?;
        for key in [
            "TypeDescriptor",
            "DerivedDescriptor.HolonType",
            "EffectiveHolonDescriptorRegistry.HolonType",
            "MetaTypeDescriptor.HolonType",
            "BaseValueValueType.ValueType",
            "ValueArrayValueType.ValueType",
            "Contract",
            "Title.PropertyType",
            "Key.PropertyType",
        ] {
            fixture.node(key)?;
        }
        let mut binding_roots = std::collections::HashSet::new();
        for (rule, family, target) in subject_rules() {
            fixture.node(rule.as_str())?;
            fixture.node(family)?;
            fixture.node(target)?;
            fixture.link(rule.as_str(), CoreRelationshipTypeName::DescribedBy, family)?;
            // The anchor seeding helper supplies MetaTypeDescriptor's HolonType parent.
            if binding_roots.insert(target) && target != "MetaTypeDescriptor.HolonType" {
                fixture.link(target, CoreRelationshipTypeName::Extends, "TypeDescriptor")?;
            }
            fixture.link(target, CoreRelationshipTypeName::ValidationBindings, rule.as_str())?;
        }
        // Product rules are available to tests that explicitly bind them.
        for rule in CoreValidationRuleName::all() {
            if matches!(
                crate::dispatch::registration(rule).implementation,
                Some(
                    crate::dispatch::RuleImplementation::DescriptorProduct
                        | crate::dispatch::RuleImplementation::SchemaAggregate(_)
                )
            ) {
                fixture.node(rule.as_str())?;
            }
        }
        fixture
            .nodes
            .get_mut("PropertyType.TypeDescriptor")
            .unwrap()
            .with_property_value("IsAbstractType", true)?;
        fixture.node("Schema.HolonType")?;
        fixture.link("Contract", CoreRelationshipTypeName::Extends, "HolonType.TypeDescriptor")?;
        for (key, name) in [("Title.PropertyType", "Title"), ("Key.PropertyType", "Key")] {
            fixture.nodes.get_mut(key).unwrap().with_property_value("TypeName", name)?;
            fixture.link(key, CoreRelationshipTypeName::Extends, "PropertyType.TypeDescriptor")?;
            fixture.link(key, CoreRelationshipTypeName::ValueType, "StringValueType.ValueType")?;
            fixture.link("Contract", CoreRelationshipTypeName::InstanceProperties, key)?;
        }
        fixture
            .nodes
            .get_mut("Title.PropertyType")
            .unwrap()
            .with_property_value("IsValueRequired", true)?;
        // Commit candidates carry DescribedBy; license it through the inherited
        // authored contract without relying on any materialized inverse index.
        fixture.node("DeclaredRelationshipType")?;
        fixture.node("DescribedBy.Relationship")?;
        fixture
            .nodes
            .get_mut("DescribedBy.Relationship")
            .unwrap()
            .with_property_value("TypeName", "DescribedBy")?;
        fixture.link(
            "DescribedBy.Relationship",
            CoreRelationshipTypeName::Extends,
            "DeclaredRelationshipType",
        )?;
        fixture.link(
            "HolonType.TypeDescriptor",
            CoreRelationshipTypeName::InstanceRelationships,
            "DescribedBy.Relationship",
        )?;
        fixture.complete_versioning(&[
            "TypeDescriptor",
            "HolonType.TypeDescriptor",
            "MetaTypeDescriptor.HolonType",
            "Contract",
        ])?;
        for key in ["DeclaredRelationshipType", "DescribedBy.Relationship"] {
            fixture.nodes.get_mut(key).unwrap().with_property_value(
                "MembershipFixedAtFirstCommit",
                key == "DescribedBy.Relationship",
            )?;
        }
        Ok(fixture)
    }

    pub fn node(&mut self, key: &str) -> Result<HolonReference, HolonError> {
        if let Some(node) = self.nodes.get(key) {
            return Ok(node.clone());
        }
        let mut node = self.context.mutation().new_holon(Some(MapString(key.into())))?;
        node.with_property_value("TypeName", key)?
            .with_property_value("IsAbstractType", false)?
            .with_property_value("IsValueRequired", false)?;
        if [
            "StringValueType.ValueType",
            "IntegerValueType.ValueType",
            "BooleanValueType.ValueType",
            "BytesValueType.ValueType",
            "EnumValueType.ValueType",
            "BaseValueValueType.ValueType",
            "ValueArrayValueType.ValueType",
        ]
        .contains(&key)
        {
            node.with_property_value("TypeName", key.split('.').next().unwrap())?
                .with_property_value("DefinesInstanceTypeKind", true)?;
        }
        if key.ends_with(".ValidationRule") {
            node.with_property_value("ValidationActivation", activation("Enabled"))?;
        }
        // Stage before adding describing types, keeping fixture construction separate
        // from input completion and the report-only behavior under test.
        let node: HolonReference = self.context.mutation().stage_new_holon(node)?.into();
        self.nodes.insert(key.into(), node.clone());
        Ok(node)
    }

    pub fn complete_versioning(&mut self, descriptors: &[&str]) -> Result<(), HolonError> {
        for descriptor in descriptors {
            self.node(descriptor)?.with_property_value("InstanceVersioningAllowed", true)?;
        }
        Ok(())
    }

    pub fn link(
        &mut self,
        source: &str,
        relationship: CoreRelationshipTypeName,
        target: &str,
    ) -> Result<(), HolonError> {
        let target = self.nodes[target].clone();
        self.nodes.get_mut(source).unwrap().add_related_holons(relationship, vec![target])?;
        Ok(())
    }

    /// Gives a definition a parent unless the test has already linked one.
    pub fn ensure_extends(&mut self, key: &str, parent: &str) -> Result<(), HolonError> {
        let parents = self.node(key)?.related_holons(CoreRelationshipTypeName::Extends)?;
        let has_parent = !parents.read()?.get_members().is_empty();
        if has_parent {
            return Ok(());
        }
        self.link(key, CoreRelationshipTypeName::Extends, parent)
    }

    /// Stages and describes a subject. Contract declares no Title default, so
    /// attachment leaves Title absent until the test supplies it.
    pub fn staged_subject(&self, key: &str) -> Result<StagedReference, HolonError> {
        let subject = self.context.mutation().new_holon(Some(MapString(key.into())))?;
        let mut subject = self.context.mutation().stage_new_holon(subject)?;
        subject.with_descriptor(self.nodes["Contract"].clone())?;
        Ok(subject)
    }
}

impl Fixture {
    pub fn lineage_lookup_reads(&self) -> usize {
        self.saved_storage
            .as_ref()
            .map_or(0, |storage| storage.lineage_reads.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn fail_lineage_lookup(&self, error: HolonError) {
        *self.saved_storage.as_ref().unwrap().lineage_read_error.lock().unwrap() = Some(error);
    }

    /// Assigns record-derived roots to saved fixture versions, retaining each version's
    /// key as historical association evidence for its lineage.
    pub fn saved_snapshot_with_lineages(&self, roots: &[(&str, &str)]) -> Result<Self, HolonError> {
        self.saved_snapshot_configured(&[], roots)
    }

    /// Simulates published records whose keyed Owns maintenance has not completed.
    pub fn remove_saved_key_association(&self, key: &str) {
        self.saved_storage
            .as_ref()
            .unwrap()
            .keyed_lineages
            .lock()
            .unwrap()
            .remove(&MapString(key.into()));
    }

    pub fn backend_relationship_reads(&self) -> usize {
        self.saved_storage
            .as_ref()
            .map_or(0, |storage| storage.reads.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Uses fresh reads for one saved edge, optionally injecting a backend failure.
    pub fn control_saved_relationship_reads(
        &self,
        key: &str,
        edge: CoreRelationshipTypeName,
        error: Option<HolonError>,
    ) -> Result<(), HolonError> {
        let source = self.nodes[key].holon_id()?;
        self.saved_storage
            .as_ref()
            .expect("saved fixture")
            .relationship_read_overrides
            .lock()
            .unwrap()
            .insert((source, edge.as_relationship_name()), error);
        Ok(())
    }

    /// Counts exact backend membership attempts, including failed and requested-empty reads.
    pub fn backend_reads_for_source(&self, key: &str, edge: &CoreRelationshipTypeName) -> usize {
        let source = self.nodes[key].holon_id().unwrap();
        self.saved_storage.as_ref().map_or(0, |storage| {
            *storage
                .reads_by_source
                .lock()
                .unwrap()
                .get(&(source, edge.as_relationship_name()))
                .unwrap_or(&0)
        })
    }

    /// Starts an assessment-only membership inventory without changing cache state.
    pub fn reset_backend_membership_reads(&self) {
        if let Some(storage) = &self.saved_storage {
            storage.reads_by_source.lock().unwrap().clear();
        }
    }

    /// Lists exact fixture membership attempts in stable semantic-key order.
    pub fn backend_membership_inventory(&self) -> Vec<(String, String, usize)> {
        let Some(storage) = &self.saved_storage else { return Vec::new() };
        let reads = storage.reads_by_source.lock().unwrap();
        let mut inventory = Vec::new();
        for (key, reference) in &self.nodes {
            let id = reference.holon_id().unwrap();
            for ((source, name), count) in reads.iter() {
                if source == &id {
                    inventory.push((key.clone(), name.to_string(), *count));
                }
            }
        }
        inventory.sort();
        inventory
    }

    /// Counts backend node fetch attempts, including failed reads.
    pub fn backend_node_reads(&self) -> usize {
        self.saved_storage
            .as_ref()
            .map_or(0, |storage| storage.node_reads.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Counts saved definition lookups by key, separately from lineage evidence reads.
    pub fn saved_key_lookup_reads(&self) -> usize {
        self.saved_storage.as_ref().map_or(0, |storage| {
            storage.key_lookup_reads.load(std::sync::atomic::Ordering::Relaxed)
        })
    }

    pub fn saved_key_lookup_keys(&self) -> Vec<MapString> {
        self.saved_storage
            .as_ref()
            .map_or_else(Vec::new, |storage| storage.key_lookup_keys.lock().unwrap().clone())
    }

    pub fn backend_reads_for(&self, edge: &CoreRelationshipTypeName) -> usize {
        self.backend_reads_for_name(&edge.as_relationship_name())
    }

    pub fn backend_reads_for_name(&self, name: &RelationshipName) -> usize {
        self.saved_storage.as_ref().map_or(0, |storage| {
            *storage.reads_by_relationship.lock().unwrap().get(name).unwrap_or(&0)
        })
    }

    /// Saves the fixture graph as service snapshots and opens a fresh empty Nursery.
    /// All relationship endpoints are rebound as saved references on read.
    pub fn saved_snapshot(&self) -> Result<Self, HolonError> {
        self.saved_snapshot_with_read_errors(&[])
    }

    /// Injects backend failures while preserving ordinary bound-reference traversal.
    pub fn saved_snapshot_with_read_errors(
        &self,
        failures: &[(&str, HolonError)],
    ) -> Result<Self, HolonError> {
        self.saved_snapshot_configured(failures, &[])
    }

    fn saved_snapshot_configured(
        &self,
        failures: &[(&str, HolonError)],
        roots: &[(&str, &str)],
    ) -> Result<Self, HolonError> {
        use holons_core::core_shared_objects::holon::SavedHolon;
        let ids: BTreeMap<_, _> = self
            .nodes
            .keys()
            .enumerate()
            .map(|(index, key)| (key.clone(), HolonId::Local(LocalId(vec![index as u8 + 1; 39]))))
            .collect();
        let reference_ids: HashMap<_, _> = self
            .nodes
            .iter()
            .map(|(key, reference)| (reference.clone(), ids[key].clone()))
            .collect();
        let mut storage = FixtureStorage::default();
        for (key, reference) in &self.nodes {
            let model = reference.holon_clone_model()?;
            let id = ids[key].clone();
            let root = roots
                .iter()
                .find(|(version, _)| *version == key)
                .map(|(_, root)| ids[*root].local_id().clone());
            if let Some(key) = reference.key()? {
                let lineage = root.clone().unwrap_or_else(|| id.local_id().clone());
                let entries = storage.keyed_lineages.get_mut().unwrap().entry(key).or_default();
                // Preserve individual keyed associations so preparation must deduplicate lineages.
                entries.push(lineage);
            }
            storage.holons.insert(
                id.clone(),
                SavedHolon::new(id.local_id().clone(), model.properties, root, model.version),
            );
            if let Some(relationships) = model.relationships {
                for (name, members) in relationships.iter() {
                    let targets = members
                        .read()
                        .unwrap()
                        .get_members()
                        .iter()
                        .map(|target| Ok(reference_ids[target].clone()))
                        .collect::<Result<Vec<_>, HolonError>>()?;
                    storage.relationships.insert((id.clone(), name), targets);
                }
            }
        }
        for (key, error) in failures {
            storage.read_errors.insert(ids[*key].clone(), error.clone());
        }
        let storage = Arc::new(storage);
        let manager = HolonSpaceManager::new_with_managers(
            None,
            storage.clone(),
            None,
            ServiceRoutingPolicy::BlockExternal,
        );
        let context = manager.get_transaction_manager().open_public_transaction(manager.clone())?;
        let nodes = ids
            .into_iter()
            .map(|(key, id)| (key, HolonReference::smart_from_id(context.space_read_handle(), id)))
            .collect();
        let registry = Arc::new(holons_core::core_shared_objects::descriptor_registry::EffectiveHolonDescriptorRegistry::new(&manager));
        manager.attach_descriptor_registry(&registry);
        Ok(Self { context, nodes, saved_storage: Some(storage), _registry: registry })
    }

    /// Restores an update snapshot for a saved schema definition without requiring its
    /// complete meta-contract. Tests can deliberately author malformed successors.
    pub fn stage_update_of(&self, key: &str) -> Result<StagedReference, HolonError> {
        self.stage_update_snapshot(key, |_| Ok(()), false)
    }

    pub fn stage_update_of_with(
        &self,
        key: &str,
        edit: impl FnOnce(
            &mut holons_core::core_shared_objects::holon::HolonCloneModel,
        ) -> Result<(), HolonError>,
    ) -> Result<StagedReference, HolonError> {
        self.stage_update_snapshot(key, edit, true)
    }

    pub fn stage_update_snapshot(
        &self,
        key: &str,
        edit: impl FnOnce(
            &mut holons_core::core_shared_objects::holon::HolonCloneModel,
        ) -> Result<(), HolonError>,
        changed: bool,
    ) -> Result<StagedReference, HolonError> {
        use holons_core::core_shared_objects::holon::{HolonCloneModel, StagedHolon};
        let saved = &self.nodes[key];
        let HolonReference::Smart(reference) = saved else { panic!("saved fixture required") };
        let mut model = HolonCloneModel {
            version: base_types::MapInteger(2),
            original_id: None,
            properties: reference.into_model()?.property_map,
            relationships: Some(
                self.saved_storage
                    .as_ref()
                    .unwrap()
                    .fetch_all_related_holons_internal(&self.context, &saved.holon_id()?)?,
            ),
        };
        // Match staging's constructor-owned ancestry without marking it as an authored edit.
        let mut relationships = model.relationships.as_ref().unwrap().clone_for_staged()?;
        relationships = without_relationship(
            &relationships,
            &CoreRelationshipTypeName::Predecessor.as_relationship_name(),
        )?;
        relationships.add_related_holons_with_keys(
            CoreRelationshipTypeName::Predecessor.as_relationship_name(),
            vec![(saved.clone(), None)],
        )?;
        model.relationships = Some(holons_core::RelationshipMap::from(relationships));
        edit(&mut model)?;
        let transient = self.context.mutation().new_holon(Some(MapString(key.into())))?;
        let staged = self.context.mutation().stage_new_holon(transient)?;
        let mut holon = StagedHolon::new_for_update_from_clone_model(
            model,
            saved.holon_id()?.local_id().clone(),
        )?;
        if changed {
            holon.note_property_mutation()?;
        }
        *staged.get_holon_to_commit(&self.context)?.write().unwrap() = Holon::Staged(holon);
        Ok(staged)
    }
}

/// Seeds Core anchor designations and ancestry for graph-derived kind assessment.
pub(super) fn seed_instance_type_kind_anchors(
    fixture: &mut Fixture,
) -> Result<holons_core::DescriptorKindSemantics, HolonError> {
    use type_names::CorePropertyTypeName;
    fixture.node("MetaHolonType.MetaTypeDescriptor")?;
    fixture.complete_versioning(&["MetaHolonType.MetaTypeDescriptor"])?;
    fixture.link(
        "MetaTypeDescriptor.HolonType",
        CoreRelationshipTypeName::Extends,
        "HolonType.TypeDescriptor",
    )?;
    fixture.link(
        "MetaHolonType.MetaTypeDescriptor",
        CoreRelationshipTypeName::Extends,
        "MetaTypeDescriptor.HolonType",
    )?;
    for (key, anchor) in [
        ("TypeDescriptor", false),
        ("HolonType.TypeDescriptor", true),
        ("MetaTypeDescriptor.HolonType", false),
        ("MetaHolonType.MetaTypeDescriptor", false),
        ("PropertyType.TypeDescriptor", true),
        ("Contract", false),
    ] {
        fixture
            .nodes
            .get_mut(key)
            .unwrap()
            .with_property_value(CorePropertyTypeName::DefinesInstanceTypeKind, anchor)?;
    }
    fixture
        .nodes
        .get_mut("HolonType.TypeDescriptor")
        .unwrap()
        .with_property_value(CorePropertyTypeName::IsAbstractType, true)?;
    Ok(holons_core::DescriptorKindSemantics::new(&fixture.context))
}

/// Complete the roots and member structure consumed by prospective Commit assessment.
pub(super) fn readiness_fixture() -> Result<Fixture, HolonError> {
    let mut fixture = Fixture::new()?;
    seed_instance_type_kind_anchors(&mut fixture)?;
    for key in [
        "Schema.HolonType",
        "Rule.HolonType",
        "ConstraintType.HolonType",
        "StringLengthConstraint.ConstraintType",
        "BytesLengthConstraint.ConstraintType",
        "NumericRangeConstraint.ConstraintType",
        "ItemCountConstraint.ConstraintType",
        "CardinalityConstraint.ConstraintType",
        "UniqueItemsConstraint.ConstraintType",
        "ValueType.TypeDescriptor",
        "DeclaredRelationshipType.RelationshipType",
    ] {
        fixture.node(key)?;
    }
    fixture
        .nodes
        .get_mut("DeclaredRelationshipType.RelationshipType")
        .unwrap()
        .with_property_value("TypeName", "DeclaredRelationshipType")?
        .with_property_value("MembershipFixedAtFirstCommit", false)?;
    fixture.link(
        "DeclaredRelationshipType",
        CoreRelationshipTypeName::Extends,
        "DeclaredRelationshipType.RelationshipType",
    )?;
    fixture.link(
        "DeclaredRelationshipType.RelationshipType",
        CoreRelationshipTypeName::Extends,
        "TypeDescriptor",
    )?;
    fixture.link(
        "ValueType.TypeDescriptor",
        CoreRelationshipTypeName::Extends,
        "TypeDescriptor",
    )?;
    // Native value anchors inherit from ValueType rather than directly from TypeDescriptor.
    for (_, _, key) in native_kind_rules() {
        let type_descriptor = fixture.nodes["TypeDescriptor"].clone();
        fixture
            .nodes
            .get_mut(key)
            .unwrap()
            .remove_related_holons(CoreRelationshipTypeName::Extends, vec![type_descriptor])?;
        fixture.link(key, CoreRelationshipTypeName::Extends, "ValueType.TypeDescriptor")?;
        fixture.nodes.get_mut(key).unwrap().with_property_value("IsAbstractType", true)?;
    }
    for key in [
        "Title.PropertyType",
        "Key.PropertyType",
        "DeclaredRelationshipType",
        "DescribedBy.Relationship",
    ] {
        fixture
            .nodes
            .get_mut(key)
            .unwrap()
            .with_property_value("DefinesInstanceTypeKind", false)?;
    }
    for key in [
        "PropertyType.TypeDescriptor",
        "ValueType.TypeDescriptor",
        "DeclaredRelationshipType.RelationshipType",
        "StringValueType.ValueType",
    ] {
        fixture
            .nodes
            .get_mut(key)
            .unwrap()
            .with_property_value("DefinesInstanceTypeKind", true)?
            .with_property_value("IsAbstractType", true)?;
    }
    fixture.link(
        "DescribedBy.Relationship",
        CoreRelationshipTypeName::SourceType,
        "HolonType.TypeDescriptor",
    )?;
    fixture.link(
        "DescribedBy.Relationship",
        CoreRelationshipTypeName::TargetType,
        "HolonType.TypeDescriptor",
    )?;
    for rule in CoreValidationRuleName::all() {
        let registration = crate::dispatch::registration(rule);
        if matches!(
            registration.implementation,
            Some(
                crate::dispatch::RuleImplementation::DescriptorProduct
                    | crate::dispatch::RuleImplementation::SchemaAggregate(_)
            )
        ) {
            fixture.node(rule.as_str())?;
            fixture.link(
                rule.as_str(),
                CoreRelationshipTypeName::DescribedBy,
                registration.family.key(),
            )?;
        }
    }
    Ok(fixture)
}

/// Completes descriptor conformance inputs so successor findings are isolated
/// from missing metadata declarations, describing types, or Schema ownership.
pub(super) fn core_fixture() -> Result<Fixture, HolonError> {
    let mut fixture = readiness_fixture()?;
    for (name, value_type) in [
        ("TypeName", "StringValueType.ValueType"),
        ("IsAbstractType", "BooleanValueType.ValueType"),
        ("IsValueRequired", "BooleanValueType.ValueType"),
        ("DefinesInstanceTypeKind", "BooleanValueType.ValueType"),
        ("InstanceVersioningAllowed", "BooleanValueType.ValueType"),
    ] {
        let key = format!("{name}.CoreMetadataProperty");
        fixture
            .node(&key)?
            .with_property_value("TypeName", name)?
            .with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.link(&key, CoreRelationshipTypeName::Extends, "PropertyType.TypeDescriptor")?;
        fixture.link(&key, CoreRelationshipTypeName::ValueType, value_type)?;
        fixture.link(
            "MetaTypeDescriptor.HolonType",
            CoreRelationshipTypeName::InstanceProperties,
            &key,
        )?;
    }
    fixture.link(
        "MetaTypeDescriptor.HolonType",
        CoreRelationshipTypeName::InstanceProperties,
        "Key.PropertyType",
    )?;
    for (name, target) in [
        ("Extends", "TypeDescriptor"),
        ("ComponentOf", "Schema.HolonType"),
        ("InstanceProperties", "PropertyType.TypeDescriptor"),
        ("InstanceRelationships", "DeclaredRelationshipType.RelationshipType"),
        ("ValidationBindings", "Rule.HolonType"),
        ("Predecessor", "HolonType.TypeDescriptor"),
        ("ValueType", "ValueType.TypeDescriptor"),
    ] {
        let key = format!("{name}.CoreMetadataRelationship");
        fixture
            .node(&key)?
            .with_property_value("TypeName", name)?
            .with_property_value("DefinesInstanceTypeKind", false)?
            .with_property_value("MembershipFixedAtFirstCommit", false)?;
        fixture.link(
            &key,
            CoreRelationshipTypeName::Extends,
            "DeclaredRelationshipType.RelationshipType",
        )?;
        fixture.link(&key, CoreRelationshipTypeName::SourceType, "MetaTypeDescriptor.HolonType")?;
        fixture.link(&key, CoreRelationshipTypeName::TargetType, target)?;
        fixture.link(
            "MetaTypeDescriptor.HolonType",
            CoreRelationshipTypeName::InstanceRelationships,
            &key,
        )?;
    }
    // Metadata relationships must select descriptors as their endpoints.
    for endpoint in ["Schema.HolonType", "Rule.HolonType"] {
        fixture.ensure_extends(endpoint, "HolonType.TypeDescriptor")?;
    }
    fixture.node("CoreOwner")?;
    fixture.link("CoreOwner", CoreRelationshipTypeName::DescribedBy, "Schema.HolonType")?;
    for core_definition in
        ["HolonType.TypeDescriptor", "StringValueType.ValueType", "PropertyType.TypeDescriptor"]
    {
        fixture.link(core_definition, CoreRelationshipTypeName::ComponentOf, "CoreOwner")?;
        fixture.link(
            core_definition,
            CoreRelationshipTypeName::DescribedBy,
            "MetaHolonType.MetaTypeDescriptor",
        )?;
    }
    Ok(fixture)
}

pub(super) fn described_core_fixture() -> Result<Fixture, HolonError> {
    core_fixture()?.saved_snapshot()
}

/// Supplies a usable meta-contract to isolate candidate findings from product defects.
pub(super) fn prepare_meta_contract(fixture: &mut Fixture) -> Result<(), HolonError> {
    fixture.link("HolonType.TypeDescriptor", R::DescribedBy, "MetaHolonType.MetaTypeDescriptor")?;
    fixture.link("Schema.HolonType", R::Extends, "HolonType.TypeDescriptor")?;
    for name in ["Extends", "ComponentOf", "InstanceProperties"] {
        let key = format!("Peer{name}.Relationship");
        fixture
            .node(&key)?
            .with_property_value("TypeName", name)?
            .with_property_value("DefinesInstanceTypeKind", false)?
            .with_property_value("MembershipFixedAtFirstCommit", false)?;
        fixture.link(&key, R::Extends, "DeclaredRelationshipType.RelationshipType")?;
        fixture.link(&key, R::SourceType, "HolonType.TypeDescriptor")?;
        fixture.link(&key, R::TargetType, "HolonType.TypeDescriptor")?;
        fixture.link("MetaHolonType.MetaTypeDescriptor", R::InstanceRelationships, &key)?;
    }
    for name in [
        "Key",
        "TypeName",
        "IsAbstractType",
        "IsValueRequired",
        "DefinesInstanceTypeKind",
        "InstanceVersioningAllowed",
    ] {
        let key = format!("Peer{name}.Property");
        fixture
            .node(&key)?
            .with_property_value("TypeName", name)?
            .with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.link(&key, R::Extends, "PropertyType.TypeDescriptor")?;
        fixture.link(
            &key,
            R::ValueType,
            if matches!(name, "Key" | "TypeName") {
                "StringValueType.ValueType"
            } else {
                "BooleanValueType.ValueType"
            },
        )?;
        fixture.link("MetaHolonType.MetaTypeDescriptor", R::InstanceProperties, &key)?;
    }
    Ok(())
}

/// Resolves explicit contributions as package preparation would.
pub(super) fn resolved_bindings(
    context: &Arc<TransactionContext>,
    contributions: impl IntoIterator<Item = holons_core::EffectiveRelationshipMember>,
) -> Result<Vec<crate::assessment::obligations::PreparedRuleBinding>, HolonError> {
    let mut memo = crate::assessment::obligations::ObligationMemo::default();
    contributions.into_iter().map(|entry| memo.resolve_binding(context, entry)).collect()
}

/// Emits one prepared descriptor product through a fixture binding, without dispatch.
pub(super) fn emit_descriptor_product_rule(
    fixture: &mut Fixture,
    rule: CoreValidationRuleName,
    products: &DescriptorRuleProducts,
    subject: &HolonReference,
) -> Result<Vec<core_types::CommitValidationViolation>, HolonError> {
    fixture.node(rule.as_str())?;
    let binding = ResolvedValidationBinding {
        rule: fixture.nodes[rule.as_str()].clone(),
        declaring_descriptor: holons_core::HolonDescriptor::from_holon(
            fixture.nodes["MetaTypeDescriptor.HolonType"].clone(),
        ),
    };
    let path = ValidationSubjectPath::Holon { holon_identity: subject.full_reference_id_string() };
    let mut collector = ValidationCollector::default();
    let registration = crate::dispatch::registration(rule);
    assert!(matches!(
        registration.implementation,
        Some(crate::dispatch::RuleImplementation::DescriptorProduct)
    ));
    products.emit(rule, Some(&binding), &path, &mut collector);
    Ok(collector.into_report().violations)
}

/// Authored activation token. Fixture rules and constraints are Enabled unless a test changes them.
pub(super) fn activation(token: &str) -> base_types::BaseValue {
    base_types::BaseValue::EnumValue(base_types::MapEnumValue(token.into()))
}

/// Declares `ValidationActivation` and its enum in the contract of `owner`'s instances.
pub(super) fn declare_activation(fixture: &mut Fixture, owner: &str) -> Result<(), HolonError> {
    let property = "ValidationActivation.PropertyType";
    let value_type = "ValidationActivation.MapEnumValueType";
    if !fixture.nodes.contains_key(property) {
        fixture.node(value_type)?.with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.link(value_type, R::Extends, "EnumValueType.ValueType")?;
        for token in ["Enabled", "Disabled"] {
            let variant = format!("{value_type}.{token}");
            fixture.node(&variant)?.with_property_value("TypeName", token)?;
            fixture.link(value_type, R::Variants, &variant)?;
        }
        fixture
            .node(property)?
            .with_property_value("TypeName", "ValidationActivation")?
            .with_property_value("DefinesInstanceTypeKind", false)?
            .with_property_value("IsValueRequired", true)?;
        fixture.link(property, R::Extends, "PropertyType.TypeDescriptor")?;
        fixture.link(property, R::ValueType, value_type)?;
    }
    fixture.link(owner, R::InstanceProperties, property)
}

/// Adds a concrete constraint type and configured contribution to an exact descriptor.
pub(super) fn bounded_constraint(
    fixture: &mut Fixture,
    name: &str,
    constraint_type: &str,
    descriptor: &str,
    minimum: Option<i64>,
    maximum: Option<i64>,
) -> Result<(), HolonError> {
    fixture.node("ConstraintType.HolonType")?;
    fixture.ensure_extends("ConstraintType.HolonType", "HolonType.TypeDescriptor")?;
    fixture.ensure_extends(constraint_type, "ConstraintType.HolonType")?;
    fixture.link(
        constraint_type,
        CoreRelationshipTypeName::ApplicableToDescriptorTypes,
        descriptor,
    )?;
    let mut constraint = fixture.node(name)?;
    constraint
        .with_property_value("ConstraintName", name)?
        .with_property_value("ValidationActivation", activation("Enabled"))?;
    if let Some(minimum) = minimum {
        constraint
            .with_property_value("Minimum", minimum)?
            .with_property_value("MinimumIsInclusive", true)?;
    }
    if let Some(maximum) = maximum {
        constraint
            .with_property_value("Maximum", maximum)?
            .with_property_value("MaximumIsInclusive", true)?;
    }
    fixture.link(name, CoreRelationshipTypeName::DescribedBy, constraint_type)?;
    fixture.link(descriptor, CoreRelationshipTypeName::Constraints, name)?;
    Ok(())
}

/// Models the canonical MapString attachment, including the constraint's self-governed name.
pub(super) fn length16k_fixture() -> Result<Fixture, HolonError> {
    let mut fixture = readiness_fixture()?;
    fixture
        .node("MapStringValueType.StringValueType")?
        .with_property_value("TypeName", "MapStringValueType")?
        .with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link("MapStringValueType.StringValueType", R::Extends, "StringValueType.ValueType")?;
    bounded_constraint(
        &mut fixture,
        "Length16k.StringLengthConstraint",
        "StringLengthConstraint.ConstraintType",
        "MapStringValueType.StringValueType",
        None,
        Some(16384),
    )?;
    for (name, value_type) in [
        ("ConstraintName", "MapStringValueType.StringValueType"),
        ("Maximum", "IntegerValueType.ValueType"),
        ("MaximumIsInclusive", "BooleanValueType.ValueType"),
    ] {
        let key = format!("{name}.PropertyType");
        fixture
            .node(&key)?
            .with_property_value("TypeName", name)?
            .with_property_value("DefinesInstanceTypeKind", false)?;
        fixture.link(&key, R::Extends, "PropertyType.TypeDescriptor")?;
        fixture.link(&key, R::ValueType, value_type)?;
        fixture.link("StringLengthConstraint.ConstraintType", R::InstanceProperties, &key)?;
    }
    fixture.link(
        "StringLengthConstraint.ConstraintType",
        R::InstanceProperties,
        "Key.PropertyType",
    )?;
    declare_activation(&mut fixture, "StringLengthConstraint.ConstraintType")?;
    fixture.link("Schema.HolonType", R::Extends, "HolonType.TypeDescriptor")?;
    fixture.node("CoreOwner")?;
    fixture.link("CoreOwner", R::DescribedBy, "Schema.HolonType")?;
    fixture
        .node("RuleOf.Relationship")?
        .with_property_value("TypeName", "RuleOf")?
        .with_property_value("AllowsDuplicates", false)?
        .with_property_value("IsOrdered", false)?
        .with_property_value("IsDefinitional", true)?
        .with_property_value("DefinesInstanceTypeKind", false)?;
    fixture.link("RuleOf.Relationship", R::Extends, "DeclaredRelationshipType")?;
    fixture.link("RuleOf.Relationship", R::SourceType, "ConstraintType.HolonType")?;
    fixture.link("RuleOf.Relationship", R::TargetType, "Schema.HolonType")?;
    fixture.link(
        "StringLengthConstraint.ConstraintType",
        R::InstanceRelationships,
        "RuleOf.Relationship",
    )?;
    fixture.link("Length16k.StringLengthConstraint", R::RuleOf, "CoreOwner")?;
    let constraint = fixture.nodes.get_mut("Length16k.StringLengthConstraint").unwrap();
    constraint.with_property_value("ConstraintName", "Length16k")?;
    // Undo node()'s descriptor-style defaults, which are not part of this constraint's contract.
    for name in ["TypeName", "IsAbstractType", "IsValueRequired"] {
        constraint.remove_property_value(name)?;
    }
    Ok(fixture)
}
