use crate::core_shared_objects::holon::SavedHolon;
use crate::core_shared_objects::space_manager::HolonSpaceManager;
use crate::core_shared_objects::transactions::TransactionContext;
use crate::core_shared_objects::{Holon, HolonCollection, RelationshipMap, ServiceRoutingPolicy};
use crate::descriptors::{
    ComputedEffectiveSchema, Descriptor, EffectiveHolonDescriptor, PreparedRelationship,
    PreparedSchema,
};
use crate::reference_layer::{
    HolonReference, HolonServiceApi, ReadableHolon, StagedReference, TransientReference,
    WritableHolon,
};
use base_types::MapString;
use core_types::{HolonError, HolonId, LocalId, RelationshipName};
use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;
use type_names::{CoreHolonTypeName, CorePropertyTypeName, CoreRelationshipTypeName};

// Minimal fail-fast holon service for descriptor unit tests.
//
// Descriptor runtime tests stay entirely in-memory. Explicit saved snapshots
// support reference-layer reads; other service operations fail rather than
// accidentally crossing into production storage.
#[derive(Debug, Default)]
struct TestHolonService {
    read_errors: HashMap<HolonId, HolonError>,
    strict_relationship_sources: std::collections::HashSet<HolonId>,
    saved_holons: HashMap<HolonId, SavedHolon>,
    saved_relationships: std::sync::RwLock<HashMap<(HolonId, RelationshipName), Vec<HolonId>>>,
}

fn unreachable_in_descriptor_tests<T>() -> Result<T, HolonError> {
    Err(HolonError::NotImplemented("TestHolonService".to_string()))
}

impl HolonServiceApi for TestHolonService {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn construct_effective_holon_descriptor_internal(
        &self,
        context: &Arc<TransactionContext>,
        target: HolonReference,
    ) -> Result<crate::descriptors::EffectiveHolonDescriptor, HolonError> {
        construct_prepared_fixture(context, target)
    }

    fn construct_derived_descriptor_internal(
        &self,
        context: &Arc<TransactionContext>,
        target: HolonReference,
    ) -> Result<crate::descriptors::DerivedDescriptor, HolonError> {
        crate::descriptors::construct_derived_descriptor(context, target)
    }

    fn commit_internal(
        &self,
        _context: &Arc<TransactionContext>,
        _staged_references: &[StagedReference],
    ) -> Result<TransientReference, HolonError> {
        unreachable_in_descriptor_tests()
    }

    fn delete_holon_internal(
        &self,
        _context: &Arc<TransactionContext>,
        _local_id: &LocalId,
    ) -> Result<(), HolonError> {
        unreachable_in_descriptor_tests()
    }

    fn fetch_all_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        source_id: &HolonId,
    ) -> Result<RelationshipMap, HolonError> {
        if !self.saved_holons.contains_key(source_id) {
            return unreachable_in_descriptor_tests();
        }
        let mut result = RelationshipMap::new_empty();
        for (source, name) in self.saved_relationships.read().unwrap().clone().keys() {
            if source == source_id {
                let collection = self.fetch_related_holons_internal(context, source_id, name)?;
                result.insert(name.clone(), Arc::new(std::sync::RwLock::new(collection)));
            }
        }
        Ok(result)
    }

    fn fetch_holon_internal(
        &self,
        _context: &Arc<TransactionContext>,
        id: &HolonId,
    ) -> Result<Holon, HolonError> {
        if let Some(error) = self.read_errors.get(id) {
            return Err(error.clone());
        }
        self.saved_holons
            .get(id)
            .cloned()
            .map(Holon::Saved)
            .ok_or_else(|| HolonError::HolonNotFound(format!("test saved holon: {id:?}")))
    }

    fn fetch_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        source_id: &HolonId,
        relationship_name: &RelationshipName,
    ) -> Result<HolonCollection, HolonError> {
        if !self.saved_holons.contains_key(source_id) {
            return Err(HolonError::HolonNotFound(format!("test saved holon: {source_id:?}")));
        }
        // Resolve application relationships through production descriptor navigation.
        // DescribedBy is needed to obtain that contract in the first place.
        if self.strict_relationship_sources.contains(source_id)
            && *relationship_name != CoreRelationshipTypeName::DescribedBy.as_relationship_name()
        {
            HolonReference::smart_from_id(context.space_read_handle(), source_id.clone())
                .effective_descriptor()?
                .get_relationship_by_name(relationship_name)?;
        }
        let mut collection = HolonCollection::new_transient();
        if let Some(targets) = self
            .saved_relationships
            .read()
            .unwrap()
            .get(&(source_id.clone(), relationship_name.clone()))
        {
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
        _context: &Arc<TransactionContext>,
    ) -> Result<HolonCollection, HolonError> {
        unreachable_in_descriptor_tests()
    }

    fn get_saved_holon_by_key_internal(
        &self,
        context: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<crate::SmartReference, HolonError> {
        use type_names::ToPropertyName;
        let property_name = CorePropertyTypeName::Key.to_property_name();
        let matches: Vec<_> = self
            .saved_holons
            .iter()
            .filter(|(_, holon)| {
                holon.property_map().get(&property_name)
                    == Some(&base_types::BaseValue::StringValue(key.clone()))
            })
            .collect();
        match matches.as_slice() {
            [(id, _)] => {
                Ok(crate::SmartReference::new_from_id(context.space_read_handle(), (*id).clone()))
            }
            [] => Err(HolonError::HolonNotFound(key.to_string())),
            _ => Err(HolonError::DuplicateError("saved fixture key".into(), key.to_string())),
        }
    }

    fn load_holons_internal(
        &self,
        _context: &Arc<TransactionContext>,
        _bundle: TransientReference,
    ) -> Result<TransientReference, HolonError> {
        unreachable_in_descriptor_tests()
    }
}

/// Builds a fresh in-memory transaction context for descriptor tests.
///
/// This mirrors the transaction-context test harness so descriptor tests can
/// stage transient and staged holons without involving host or guest services.
pub(crate) fn build_context() -> Arc<TransactionContext> {
    build_context_with_saved_holons(Vec::new(), HashMap::new())
}

/// Stages canonical key-rule identities for descriptor classification tests.
pub(crate) fn build_key_rule_context() -> Result<Arc<TransactionContext>, HolonError> {
    let context = build_context();
    let mut root = new_descriptor_holon(&context, "KeyRuleType.HolonType", "KeyRuleType", "Holon")?;
    root.with_property_value(CorePropertyTypeName::IsAbstractType, true)?;
    let root = context.mutation().stage_new_holon(root)?;
    for name in [
        "NoneRule",
        "TypeNameRule",
        "SchemaNameRule",
        "EnumVariantRule",
        "RelationshipRule",
        "ExtendedTypeRule",
        "DescribedTypeRule",
        "ConstraintInstanceRule",
        "FormatRule",
        "RelationshipPairRule",
    ] {
        let mut strategy =
            new_descriptor_holon(&context, &format!("{name}.KeyRuleType"), name, "Holon")?;
        strategy
            .add_related_holons(CoreRelationshipTypeName::Extends, vec![root.clone().into()])?;
        let strategy = context.mutation().stage_new_holon(strategy)?;
        let mut instance = new_test_holon(&context, &format!("Canonical.{name}"))?;
        instance.with_property_value("TypeName", "Canonical")?;
        instance.with_descriptor(strategy.into())?;
        context.mutation().stage_new_holon(instance)?;
    }
    Ok(context)
}

/// Projects generated import documents into the in-memory descriptor service as
/// saved holons, with `DescribedBy` from each record's `type` and every authored
/// relationship whose targets are among the loaded records. The snapshots also
/// supply the descriptor defaults the loader normally materializes.
pub(crate) fn build_context_from_generated_imports(imports: &[&str]) -> Arc<TransactionContext> {
    use base_types::{BaseValue, MapBoolean, MapInteger};
    use core_types::{PropertyMap, PropertyName};
    use serde_json::Value;
    use type_names::ToRelationshipName;

    let mut records = Vec::new();
    for source in imports {
        let doc: Value = serde_json::from_str(source).unwrap();
        records.extend(
            doc["holons"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|record| {
                    // The descriptor test service supplies these two carrier types.
                    !matches!(
                        record["key"].as_str(),
                        Some(
                            "EffectiveHolonDescriptorRegistry.HolonType"
                                | "DerivedDescriptor.HolonType"
                        )
                    )
                })
                .cloned(),
        );
    }
    let ids: HashMap<_, _> = records
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let mut bytes = vec![0; 39];
            bytes[..4].copy_from_slice(&(index as u32).to_le_bytes());
            (record["key"].as_str().unwrap(), HolonId::Local(LocalId(bytes)))
        })
        .collect();
    let mut saved = Vec::new();
    let mut relationships = HashMap::new();
    for record in &records {
        let key = record["key"].as_str().unwrap();
        let id = &ids[key];
        let mut props = PropertyMap::from([(
            CorePropertyTypeName::Key.as_property_name(),
            BaseValue::StringValue(key.into()),
        )]);
        if let Some(properties) = record["properties"].as_object() {
            for (name, value) in properties {
                let value = match value {
                    Value::String(text) => BaseValue::StringValue(text.as_str().into()),
                    Value::Bool(flag) => BaseValue::BooleanValue(MapBoolean(*flag)),
                    Value::Number(number) => {
                        BaseValue::IntegerValue(MapInteger(number.as_i64().unwrap()))
                    }
                    Value::Object(_) => serde_json::from_value(value.clone()).unwrap(),
                    _ => continue,
                };
                props.insert(PropertyName(name.as_str().into()), value);
            }
        }
        // Supply the defaults that the loader normally materializes before composition.
        if key.starts_with('(') {
            props
                .entry(CorePropertyTypeName::IsDefinitional.as_property_name())
                .or_insert_with(|| BaseValue::BooleanValue(MapBoolean(false)));
            props.entry(CorePropertyTypeName::TargetBinding.as_property_name()).or_insert_with(
                || BaseValue::EnumValue(base_types::MapEnumValue("Version".into())),
            );
        }
        for field in
            [CorePropertyTypeName::IsAbstractType, CorePropertyTypeName::DefinesInstanceTypeKind]
        {
            props
                .entry(field.as_property_name())
                .or_insert_with(|| BaseValue::BooleanValue(MapBoolean(false)));
        }
        saved.push(SavedHolon::new(id.local_id().clone(), props, None, MapInteger(1)));
        if let Some(describing_key) = record["type"].as_str() {
            if let Some(describing_id) = ids.get(describing_key) {
                relationships.insert(
                    (id.clone(), CoreRelationshipTypeName::DescribedBy.as_relationship_name()),
                    vec![describing_id.clone()],
                );
            }
        }
        if let Some(edges) = record["relationships"].as_array() {
            for edge in edges {
                let name = edge["name"].as_str().unwrap().to_relationship_name();
                let targets: Vec<_> = edge["target"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|target| ids.get(target["$ref"].as_str()?).cloned())
                    .collect();
                if !targets.is_empty() {
                    relationships.insert((id.clone(), name), targets);
                }
            }
        }
    }
    build_context_with_saved_holons(saved, relationships)
}

/// Supplies persisted snapshots through the service boundary for smart-reference tests.
/// Production storage and reference-layer cache behavior remain outside this fixture.
pub(crate) fn build_context_with_saved_holons(
    holons: Vec<SavedHolon>,
    relationships: HashMap<(HolonId, RelationshipName), Vec<HolonId>>,
) -> Arc<TransactionContext> {
    build_context_with_read_errors(holons, relationships, HashMap::new())
}

/// Injects backend content failures without changing descriptor traversal semantics.
pub(crate) fn build_context_with_read_errors(
    holons: Vec<SavedHolon>,
    relationships: HashMap<(HolonId, RelationshipName), Vec<HolonId>>,
    read_errors: HashMap<HolonId, HolonError>,
) -> Arc<TransactionContext> {
    build_context_with_relationship_contracts(
        holons,
        relationships,
        read_errors,
        Default::default(),
    )
}

/// Uses production declaration lookup for selected saved source instances.
/// Descriptor metadata stays minimal, while query subjects distinguish a missing
/// declaration from a declared relationship with no members.
pub(crate) fn build_context_with_relationship_contracts(
    holons: Vec<SavedHolon>,
    relationships: HashMap<(HolonId, RelationshipName), Vec<HolonId>>,
    read_errors: HashMap<HolonId, HolonError>,
    strict_relationship_sources: std::collections::HashSet<HolonId>,
) -> Arc<TransactionContext> {
    let mut saved_holons: HashMap<HolonId, SavedHolon> = holons
        .into_iter()
        .map(|holon| (HolonId::Local(holon.get_local_id().unwrap()), holon))
        .collect();
    // The derived runtime result has an ordinary saved describing type, just as
    // in the loaded Descriptor Runtime package. No source members are mocked.
    use type_names::ToPropertyName;
    let result_type_id = LocalId::from_bytes(vec![253; 39]);
    let result_type = SavedHolon::new(
        result_type_id.clone(),
        core_types::PropertyMap::from([
            (
                "Key".to_property_name(),
                base_types::BaseValue::StringValue(MapString("DerivedDescriptor.HolonType".into())),
            ),
            (
                "TypeName".to_property_name(),
                base_types::BaseValue::StringValue(MapString("DerivedDescriptor".into())),
            ),
        ]),
        None,
        base_types::MapInteger(1),
    );
    saved_holons.entry(HolonId::Local(result_type_id)).or_insert(result_type);
    let registry_type_id = LocalId::from_bytes(vec![252; 39]);
    saved_holons.entry(HolonId::Local(registry_type_id.clone())).or_insert_with(|| {
        SavedHolon::new(
            registry_type_id,
            core_types::PropertyMap::from([
                (
                    "Key".to_property_name(),
                    base_types::BaseValue::StringValue(MapString(
                        "EffectiveHolonDescriptorRegistry.HolonType".into(),
                    )),
                ),
                (
                    "TypeName".to_property_name(),
                    base_types::BaseValue::StringValue(MapString(
                        "EffectiveHolonDescriptorRegistry".into(),
                    )),
                ),
            ]),
            None,
            base_types::MapInteger(1),
        )
    });
    let holon_service: Arc<dyn HolonServiceApi> = Arc::new(TestHolonService {
        saved_holons,
        saved_relationships: std::sync::RwLock::new(relationships),
        read_errors,
        strict_relationship_sources,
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
        .expect("default transaction should open")
}

/// Creates a transient holon with a deterministic test key.
///
/// Descriptor tests use keyed transients because the underlying runtime rejects
/// keyless transient creation in normal mutation flows.
pub(crate) fn new_test_holon(
    context: &Arc<TransactionContext>,
    key: &str,
) -> Result<TransientReference, HolonError> {
    context.mutation().new_holon(Some(MapString(key.to_string())))
}

/// Returns the canonical schema name for a core holon type.
pub(crate) fn core_holon_type_name(core_holon_type_name: CoreHolonTypeName) -> String {
    core_holon_type_name.as_holon_name().to_string()
}

/// Creates a transient descriptor holon with the shared local header properties.
pub(crate) fn new_descriptor_holon(
    context: &Arc<TransactionContext>,
    key: &str,
    type_name: &str,
    _descriptor_family: &str,
) -> Result<TransientReference, HolonError> {
    let mut descriptor = new_test_holon(context, key)?;
    descriptor
        .with_property_value(CorePropertyTypeName::TypeName, type_name)?
        .with_property_value(CorePropertyTypeName::IsAbstractType, false)?;
    Ok(descriptor)
}

/// Creates a holon-type descriptor with the shared descriptor header.
pub(crate) fn new_holon_type_descriptor(
    context: &Arc<TransactionContext>,
    key: &str,
    type_name: &str,
) -> Result<TransientReference, HolonError> {
    let mut descriptor = new_descriptor_holon(context, key, type_name, "Holon")?;
    descriptor.with_property_value(CorePropertyTypeName::InstanceVersioningAllowed, true)?;
    Ok(descriptor)
}

/// Creates a property descriptor with structural fields and its value type edge.
pub(crate) fn new_property_descriptor_holon(
    context: &Arc<TransactionContext>,
    key: &str,
    type_name: &str,
    is_required: bool,
    value_type: HolonReference,
) -> Result<TransientReference, HolonError> {
    let mut descriptor = new_descriptor_holon(context, key, type_name, "Property")?;
    descriptor.with_property_value(CorePropertyTypeName::IsValueRequired, is_required)?;
    descriptor.add_related_holons(CoreRelationshipTypeName::ValueType, vec![value_type])?;
    Ok(descriptor)
}

/// Creates a relationship descriptor with structural fields and source/target edges.
pub(crate) fn new_relationship_descriptor_holon(
    context: &Arc<TransactionContext>,
    key: &str,
    type_name: &str,
    source_type: HolonReference,
    target_type: HolonReference,
) -> Result<TransientReference, HolonError> {
    let mut descriptor = new_descriptor_holon(context, key, type_name, "Relationship")?;
    descriptor
        .with_property_value(CorePropertyTypeName::IsDefinitional, false)?
        .with_property_value(CorePropertyTypeName::IsOrdered, false)?
        .with_property_value(CorePropertyTypeName::AllowsDuplicates, false)?
        .with_property_value(CorePropertyTypeName::MembershipFixedAtFirstCommit, false)?
        .with_property_value(
            CorePropertyTypeName::TargetBinding,
            base_types::MapEnumValue(MapString("Version".into())),
        )?;
    descriptor.add_related_holons(CoreRelationshipTypeName::SourceType, vec![source_type])?;
    descriptor.add_related_holons(CoreRelationshipTypeName::TargetType, vec![target_type])?;
    Ok(descriptor)
}

/// Creates the minimal declared-relationship classifier used by Schema 2
/// fixtures. Individual declaration descriptors extend this holon so the
/// runtime can classify their direction without name-based shortcuts.
pub(crate) fn new_declared_relationship_type_descriptor(
    context: &Arc<TransactionContext>,
    key: &str,
) -> Result<TransientReference, HolonError> {
    new_descriptor_holon(
        context,
        key,
        &core_holon_type_name(CoreHolonTypeName::DeclaredRelationshipType),
        "Relationship",
    )
}

/// Creates a declared relationship descriptor with its Schema 2 classifier.
pub(crate) fn new_declared_relationship_descriptor_holon(
    context: &Arc<TransactionContext>,
    key: &str,
    type_name: &str,
    source_type: HolonReference,
    target_type: HolonReference,
) -> Result<TransientReference, HolonError> {
    let mut descriptor =
        new_relationship_descriptor_holon(context, key, type_name, source_type, target_type)?;
    let mut root = new_declared_relationship_type_descriptor(
        context,
        type_names::CoreDefinitionRole::DeclaredRelationshipType.key(),
    )?;
    root.with_property_value(CorePropertyTypeName::MembershipFixedAtFirstCommit, false)?;
    let declared_type = context.mutation().stage_new_holon(root)?;
    descriptor.add_related_holons(CoreRelationshipTypeName::Extends, vec![declared_type.into()])?;
    Ok(descriptor)
}

/// Authors a direct describing edge, including self-description in meta-type fixtures.
pub(crate) fn describe(
    holon: &mut TransientReference,
    descriptor: &HolonReference,
) -> Result<(), HolonError> {
    holon.add_related_holons(CoreRelationshipTypeName::DescribedBy, vec![descriptor.clone()])?;
    Ok(())
}

/// Builds a local kind designation and optional lineage without inferring a category from names.
pub(crate) fn new_kind_descriptor(
    context: &Arc<TransactionContext>,
    key: &str,
    parent: Option<&HolonReference>,
    anchor: bool,
) -> Result<TransientReference, HolonError> {
    let canonical = match key {
        "StringValueType"
        | "IntegerValueType"
        | "BooleanValueType"
        | "BytesValueType"
        | "EnumValueType"
        | "BaseValueValueType"
        | "ValueArrayValueType" => format!("{key}.ValueType"),
        "MapEnumValueType" => "MapEnumValueType.EnumValueType".into(),
        "MapValueArrayType" => "MapValueArrayType.ValueArrayValueType".into(),
        "ValueType" => "ValueType.TypeDescriptor".into(),
        _ => key.into(),
    };
    let mut holon = new_descriptor_holon(context, &canonical, key, "")?;
    holon.with_property_value(CorePropertyTypeName::DefinesInstanceTypeKind, anchor)?;
    if let Some(parent) = parent {
        holon.add_related_holons(CoreRelationshipTypeName::Extends, vec![parent.clone()])?;
    }
    Ok(holon)
}

/// Builds a typed Schema instance; membership remains authored on its owners.
pub(crate) fn new_schema_holon(
    context: &Arc<TransactionContext>,
    key: &str,
    schema_type: &HolonReference,
) -> Result<TransientReference, HolonError> {
    let mut holon = new_test_holon(context, key)?;
    describe(&mut holon, schema_type)?;
    Ok(holon)
}

/// Authors either ownership namespace without manufacturing inverse occurrences.
pub(crate) fn own(
    holon: &mut TransientReference,
    owner: &HolonReference,
    kind: super::SchemaOwnershipKind,
) -> Result<(), HolonError> {
    let relationship = match kind {
        super::SchemaOwnershipKind::Component => CoreRelationshipTypeName::ComponentOf,
        super::SchemaOwnershipKind::Rule => CoreRelationshipTypeName::RuleOf,
    };
    holon.add_related_holons(relationship, vec![owner.clone()])?;
    Ok(())
}

/// Builds a configured constraint through its direct describing contract.
pub(crate) fn new_constraint_holon(
    context: &Arc<TransactionContext>,
    key: &str,
    constraint_type: &HolonReference,
    owner: &HolonReference,
) -> Result<TransientReference, HolonError> {
    let mut holon = new_test_holon(context, key)?;
    describe(&mut holon, constraint_type)?;
    own(&mut holon, owner, super::SchemaOwnershipKind::Rule)?;
    Ok(holon)
}

/// Restores an explicit update snapshot, allowing malformed semantic content in kernel tests.
/// The normal staging path requires a complete describing contract before cloning saved state.
pub(crate) fn stage_update_snapshot(
    context: &Arc<TransactionContext>,
    source: LocalId,
    input: TransientReference,
) -> Result<StagedReference, HolonError> {
    use crate::core_shared_objects::holon::StagedHolon;
    let model = input.raw_holon_clone_model()?;
    let staged = context.mutation().stage_new_holon(input)?;
    *staged.get_holon_to_commit(context)?.write().unwrap() =
        Holon::Staged(StagedHolon::new_for_update_from_clone_model(model, source)?);
    Ok(staged)
}

/// Marks an intentionally partial update fixture as a successor without exercising authoring.
pub(crate) fn mark_as_successor_fixture(
    context: &Arc<TransactionContext>,
    reference: &StagedReference,
) -> Result<(), HolonError> {
    let rc = reference.get_holon_to_commit(context)?;
    let mut holon = rc.write().unwrap();
    let Holon::Staged(staged) = &mut *holon else { panic!("staged update fixture") };
    staged.note_property_mutation()
}

/// Operator metadata for [`stage_operator`].
pub(crate) struct OperatorFixture<'a> {
    /// Descriptor TypeName; the descriptor is keyed `<type_name>.OperatorType`.
    pub(crate) type_name: &'a str,
    /// Stored `OperatorCategory` variant.
    pub(crate) category: &'a str,
    /// Stored `CaseMatching` variant, declared only when present.
    pub(crate) case_matching: Option<&'a str>,
    /// Fixed operand ValueType; `None` declares a `SameAsSubject` operand.
    pub(crate) operand_type: Option<&'a HolonReference>,
    /// Ancestor operator descriptor, for extension operators.
    pub(crate) extends: Option<&'a HolonReference>,
}

/// Stages a binary operator descriptor with the metadata operator resolution reads:
/// `Arity` 2, its category, an optional case-matching policy, and one staged
/// operand specification. Staged holons cannot reference transient ones, so the
/// specification and any operand ValueType must already be staged or saved.
pub(crate) fn stage_operator(
    context: &Arc<TransactionContext>,
    fixture: OperatorFixture<'_>,
) -> Result<HolonReference, HolonError> {
    use base_types::{MapEnumValue, MapInteger};

    let rule = if fixture.operand_type.is_some() { "FixedValueType" } else { "SameAsSubject" };
    let mut specification =
        new_test_holon(context, &format!("{}Operand.OperandSpecification", fixture.type_name))?;
    specification
        .with_property_value(CorePropertyTypeName::OperandRole, "Operand")?
        .with_property_value(CorePropertyTypeName::DisplayName, "Operand")?
        .with_property_value(
            CorePropertyTypeName::OperandValueTypeRule,
            MapEnumValue(MapString(rule.to_string())),
        )?;
    if let Some(operand_type) = fixture.operand_type {
        specification.add_related_holons(
            CoreRelationshipTypeName::OperandValueType,
            vec![operand_type.clone()],
        )?;
    }
    let specification: HolonReference = context.mutation().stage_new_holon(specification)?.into();

    let mut operator = new_descriptor_holon(
        context,
        &format!("{}.OperatorType", fixture.type_name),
        fixture.type_name,
        "Operator",
    )?;
    operator.with_property_value(CorePropertyTypeName::Arity, MapInteger(2))?.with_property_value(
        CorePropertyTypeName::OperatorCategory,
        MapEnumValue(MapString(fixture.category.to_string())),
    )?;
    if let Some(case_matching) = fixture.case_matching {
        operator.with_property_value(
            CorePropertyTypeName::CaseMatching,
            MapEnumValue(MapString(case_matching.to_string())),
        )?;
    }
    operator
        .add_related_holons(CoreRelationshipTypeName::OperandSpecifications, vec![specification])?;
    if let Some(parent) = fixture.extends {
        operator.add_related_holons(CoreRelationshipTypeName::Extends, vec![parent.clone()])?;
    }
    Ok(context.mutation().stage_new_holon(operator)?.into())
}

/// Returns the canonical core operator descriptor, staging it on first use.
///
/// Equals and the ordering operators take a `SameAsSubject` operand. The
/// matching operators (Contains, StartsWith, EndsWith) take a fixed
/// `substring_type` operand and declare `UnicodeDefaultCaseFold`.
pub(crate) fn core_operator(
    context: &Arc<TransactionContext>,
    operator: type_names::CoreOperatorTypeName,
    substring_type: Option<&HolonReference>,
) -> Result<HolonReference, HolonError> {
    use type_names::CoreOperatorTypeName::*;

    let type_name = operator.as_operator_name().0;
    let key = MapString(format!("{type_name}.OperatorType"));
    match context.lookup().get_staged_holon_by_base_key(&key) {
        Ok(existing) => return Ok(existing.into()),
        Err(HolonError::HolonNotFound(_)) => {}
        Err(error) => return Err(error),
    }
    let (category, case_matching, operand_type) = match operator {
        EqualsOperator => ("Equality", None, None),
        LessThanOperator
        | GreaterThanOperator
        | LessThanOrEqualOperator
        | GreaterThanOrEqualOperator => ("Ordering", None, None),
        ContainsOperator | StartsWithOperator | EndsWithOperator => {
            ("Matching", Some("UnicodeDefaultCaseFold"), substring_type)
        }
    };
    stage_operator(
        context,
        OperatorFixture {
            type_name: &type_name.0,
            category,
            case_matching,
            operand_type,
            extends: None,
        },
    )
}

pub(crate) fn construct_prepared_fixture(
    context: &Arc<TransactionContext>,
    target: HolonReference,
) -> Result<EffectiveHolonDescriptor, HolonError> {
    construct_prepared_fixture_with_policy(context, target, |_| {
        Ok(crate::RelationshipCachePolicy::Fresh)
    })
}

/// Projects fixture metadata using the same policy authority as its membership provider.
pub(crate) fn construct_prepared_fixture_with_policy(
    context: &Arc<TransactionContext>,
    target: HolonReference,
    policy: impl Fn(
        &crate::descriptors::RelationshipDescriptor,
    ) -> Result<crate::RelationshipCachePolicy, HolonError>,
) -> Result<EffectiveHolonDescriptor, HolonError> {
    let schema = ComputedEffectiveSchema::resolve(&target)?;
    let mut result = context.mutation().new_holon(None)?;
    result.add_related_holons(CoreRelationshipTypeName::DescribedHolonType, vec![target])?;
    for (source, product) in [
        (
            CoreRelationshipTypeName::InstanceProperties,
            CoreRelationshipTypeName::EffectiveInstanceProperties,
        ),
        (
            CoreRelationshipTypeName::InstanceRelationships,
            CoreRelationshipTypeName::EffectiveInstanceRelationships,
        ),
        (CoreRelationshipTypeName::AffordsDance, CoreRelationshipTypeName::EffectiveAffordsDance),
        (
            CoreRelationshipTypeName::AffordsCommand,
            CoreRelationshipTypeName::EffectiveAffordsCommand,
        ),
        (
            CoreRelationshipTypeName::ValidationBindings,
            CoreRelationshipTypeName::EffectiveValidationBindings,
        ),
        (CoreRelationshipTypeName::Constraints, CoreRelationshipTypeName::EffectiveConstraints),
        (
            CoreRelationshipTypeName::InstanceKeyRule,
            CoreRelationshipTypeName::EffectiveInstanceKeyRule,
        ),
    ] {
        result.add_related_holons(
            product,
            schema.contributions(source).iter().map(|entry| entry.member.clone()).collect(),
        )?;
    }
    // Small unit fixtures predate the full SourceOf/SourceType index. Project
    // their declared and inverse contracts at the mocked service boundary.
    let mut navigation = schema
        .instance_relationships()
        .into_iter()
        .map(|member| crate::descriptors::QualifiedRelationship {
            descriptor: crate::descriptors::RelationshipDescriptor::from_holon(
                member.holon().clone(),
            ),
            descriptor_direction: crate::descriptors::RelationshipDirection::Declared,
        })
        .collect::<Vec<_>>();
    match super::effective_relationships::effective_inverse_relationships(
        &super::HolonDescriptor::from_holon(schema.target.clone()),
    ) {
        Ok(inverses) => navigation.extend(inverses.into_iter().map(|member| {
            crate::descriptors::QualifiedRelationship {
                descriptor: crate::descriptors::RelationshipDescriptor::from_holon(
                    member.holon().clone(),
                ),
                descriptor_direction: crate::descriptors::RelationshipDirection::Inverse,
            }
        })),
        Err(HolonError::UnsupportedStagedTraversal { .. }) => {}
        Err(error) => return Err(error),
    }
    result.add_related_holons(
        CoreRelationshipTypeName::PluralNavigableRelationships,
        navigation.iter().map(|entry| entry.descriptor.holon().clone()).collect(),
    )?;
    let relationships = navigation
        .iter()
        .map(|entry| {
            Ok(PreparedRelationship {
                navigation: Some(crate::descriptors::RelationshipNavigation::Plural),
                identity: entry.descriptor.holon().full_reference_id_string(),
                name: entry.descriptor.base_relationship_name()?,
                policy: policy(&entry.descriptor)?,
                updateable: entry.descriptor_direction
                    == crate::descriptors::RelationshipDirection::Declared,
                membership_fixed_at_first_commit: None,
                target_binding: None,
                is_definitional: None,
            })
        })
        .collect::<Result<_, HolonError>>()?;
    let prepared = PreparedSchema {
        relationships,
        instance_deletion_allowed: Some(
            super::prepared_schema::prepare_instance_deletion_permission(&schema.lineage)?,
        ),
        instance_versioning_allowed: Some(
            super::prepared_schema::prepare_instance_versioning_permission(&schema.lineage)?,
        ),
        ..Default::default()
    };
    result.with_property_value(
        CorePropertyTypeName::PreparedSchema,
        base_types::MapString(serde_json::to_string(&prepared).unwrap()),
    )?;
    result.mark_as_immutable()?;
    Ok(EffectiveHolonDescriptor::from_constructed_holon(result.into()))
}

/// Changes the fake persistence provider, independently of reference/cache state.
/// Used to distinguish session stability from genuinely refreshed derivation inputs.
pub(crate) fn replace_saved_relationship(
    context: &Arc<TransactionContext>,
    source: HolonId,
    name: RelationshipName,
    targets: Vec<HolonId>,
) {
    context
        .get_holon_service()
        .as_any()
        .downcast_ref::<TestHolonService>()
        .unwrap()
        .saved_relationships
        .write()
        .unwrap()
        .insert((source, name), targets);
}
