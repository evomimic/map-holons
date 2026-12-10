use base_types::{BaseValue, MapInteger, MapString};
use core_types::{HolonError, HolonId, LocalId, PropertyMap, PropertyName, RelationshipName};
use holons_core::core_shared_objects::{
    holon::{Holon, SavedHolon},
    space_manager::HolonSpaceManager,
    transactions::TransactionContext,
};
use holons_core::{
    HolonCollection, HolonReference, HolonServiceApi, ReadableHolon, RelationshipCachePolicy,
    RelationshipMap, ServiceRoutingPolicy, SmartReference, StagedReference, TransientReference,
};
use map_commands_contract::{HolonAction, HolonCommand, MapResult, ReadableHolonAction};
use std::{any::Any, collections::HashMap, sync::Arc};

/// Persisted fixture graph, reached exclusively through real bound references.
#[derive(Debug, Default)]
struct Graph {
    edges: HashMap<(u8, String), Vec<u8>>,
    properties: HashMap<u8, PropertyMap>,
    overlap: Option<Arc<ReadOverlap>>,
    reads: Arc<std::sync::atomic::AtomicUsize>,
}
impl Graph {
    fn edge(&mut self, source: u8, name: &str, targets: &[u8]) {
        self.edges.insert((source, name.into()), targets.into());
    }
    fn property(&mut self, id: u8, name: &str, value: BaseValue) {
        self.properties.entry(id).or_default().insert(PropertyName(name.into()), value);
    }
    fn reference(context: &Arc<TransactionContext>, id: u8) -> HolonReference {
        HolonReference::smart_with_key(
            context.space_read_handle(),
            HolonId::Local(LocalId(vec![id])),
            MapString(format!("node-{id}")),
        )
    }
    fn context(self) -> Arc<TransactionContext> {
        let space = HolonSpaceManager::new_with_managers(
            None,
            Arc::new(self),
            None,
            ServiceRoutingPolicy::BlockExternal,
        );
        space.get_transaction_manager().open_public_transaction(space.clone()).unwrap()
    }
}
impl HolonServiceApi for Graph {
    fn construct_derived_descriptor_internal(
        &self,
        context: &Arc<TransactionContext>,
        target: HolonReference,
    ) -> Result<holons_core::descriptors::DerivedDescriptor, HolonError> {
        holons_core::descriptors::construct_derived_descriptor(context, target)
    }

    fn construct_effective_holon_descriptor_internal(
        &self,
        context: &Arc<TransactionContext>,
        target: HolonReference,
    ) -> Result<holons_core::EffectiveHolonDescriptor, HolonError> {
        crate::prepared_descriptor_fixture::construct(context, target)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
    fn relationship_cache_policy(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
        _: &RelationshipName,
    ) -> Result<Option<RelationshipCachePolicy>, HolonError> {
        Ok(Some(RelationshipCachePolicy::Fresh))
    }
    fn get_saved_holon_by_key_internal(
        &self,
        context: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<SmartReference, HolonError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let id = match key.0.as_str() {
            "StringValueType.ValueType" => 30,
            "IntegerValueType.ValueType" => 31,
            "BooleanValueType.ValueType" => 32,
            "BytesValueType.ValueType" => 33,
            "EnumValueType.ValueType" => 34,
            "BaseValueValueType.ValueType" => 35,
            "ValueArrayValueType.ValueType" => 36,
            "KeyRuleType.HolonType" => 4,
            "NoneRule.KeyRuleType" => 37,
            "TypeNameRule.KeyRuleType" => 3,
            "RelationshipPairRule.KeyRuleType" => 3,
            "FormatRule.KeyRuleType" => 7,
            "DerivedDescriptor.HolonType" => 38,
            _ => return Err(HolonError::InvalidParameter(format!("Unknown fixture key {key}"))),
        };
        match Self::reference(context, id) {
            HolonReference::Smart(reference) => Ok(reference),
            _ => unreachable!(),
        }
    }
    fn fetch_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        id: &HolonId,
    ) -> Result<Holon, HolonError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut properties = self.properties.get(&id.local_id().0[0]).cloned().unwrap_or_default();
        properties.entry(PropertyName("Key".into())).or_insert_with(|| {
            BaseValue::StringValue(MapString(format!("node-{}", id.local_id().0[0])))
        });
        properties
            .entry(PropertyName("TypeName".into()))
            .or_insert(BaseValue::StringValue("Fixture".into()));
        Ok(Holon::Saved(SavedHolon::new(id.local_id().clone(), properties, None, MapInteger(1))))
    }
    fn fetch_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        id: &HolonId,
        name: &RelationshipName,
    ) -> Result<HolonCollection, HolonError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(overlap) = &self.overlap {
            overlap.arrive(name);
        }
        let mut result = HolonCollection::new_transient();
        result.add_references(
            self.edges
                .get(&(id.local_id().0[0], name.to_string()))
                .into_iter()
                .flatten()
                .map(|id| Self::reference(context, *id))
                .collect(),
        )?;
        Ok(result)
    }
    fn commit_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &[StagedReference],
    ) -> Result<TransientReference, HolonError> {
        panic!("read-only fixture")
    }
    fn delete_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &LocalId,
    ) -> Result<(), HolonError> {
        panic!("read-only fixture")
    }
    fn fetch_all_related_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
    ) -> Result<RelationshipMap, HolonError> {
        panic!("unexpected bulk read")
    }
    fn get_all_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
    ) -> Result<HolonCollection, HolonError> {
        panic!("unexpected scan")
    }
    fn load_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: TransientReference,
    ) -> Result<TransientReference, HolonError> {
        panic!("unexpected load")
    }
}
async fn read(
    context: &Arc<TransactionContext>,
    id: u8,
    action: ReadableHolonAction,
) -> Result<MapResult, HolonError> {
    let target = Graph::reference(context, id);
    let target = if matches!(
        action,
        ReadableHolonAction::GetHasInstanceKey | ReadableHolonAction::GetInstanceProperties
    ) {
        crate::prepared_descriptor_fixture::construct(context, target)?.holon().clone()
    } else {
        target
    };
    crate::holon_command_handler::handle_holon_command(HolonCommand {
        context: context.clone(),
        target,
        action: HolonAction::Read(action),
    })
    .await
}

#[tokio::test]
async fn retrieves_described_declared_and_inverse_collections_through_bound_references() {
    for count in [0, 1, 3] {
        for inverse in [false, true] {
            let mut graph = Graph::default();
            graph.edge(1, "DescribedBy", &[2]);
            graph.edge(4, "DescribedBy", &[3]);
            graph.edge(2, if inverse { "SourceOf" } else { "InstanceRelationships" }, &[5]);
            graph.edge(5, "Extends", &[6]);
            graph.edge(5, "TargetType", &[3]);
            graph.edge(5, "SourceType", &[2]);
            graph.property(5, "TypeName", BaseValue::StringValue("Children".into()));
            graph.property(
                6,
                "TypeName",
                BaseValue::StringValue(
                    if inverse { "InverseRelationshipType" } else { "DeclaredRelationshipType" }
                        .into(),
                ),
            );
            graph.edge(1, "Children", &vec![4; count]);
            let context = graph.context();
            let result = read(
                &context,
                1,
                ReadableHolonAction::GetDescribedRelatedHolons {
                    name: RelationshipName("Children".into()),
                },
            )
            .await
            .unwrap();
            let MapResult::DescribedCollection(collection) = result else {
                panic!("Expected described collection")
            };
            assert_eq!(collection.members.get_members().len(), count);
            assert_eq!(collection.element_type.holon_id().unwrap().local_id().0[0], 3);
            assert!(read(
                &context,
                1,
                ReadableHolonAction::GetDescribedRelatedHolons {
                    name: RelationshipName("Missing".into())
                }
            )
            .await
            .is_err());
        }
    }
}

#[tokio::test]
async fn reads_actual_default_values_with_different_scalar_types() {
    let mut graph = Graph::default();
    // Both rows share a broad DefaultValue definition but declare different ValueTypes.
    graph.edge(1, "DescribedBy", &[3]);
    graph.edge(2, "DescribedBy", &[3]);
    graph.edge(3, "InstanceProperties", &[4]);
    graph.property(4, "TypeName", BaseValue::StringValue("DefaultValue".into()));
    graph.edge(4, "ValueType", &[35]);
    // Persisted value descriptors carry completed local flags and an explicit anchor lineage.
    graph.property(35, "DefinesInstanceTypeKind", BaseValue::BooleanValue(false.into()));
    graph.property(35, "TypeName", BaseValue::StringValue("BaseValueValueType".into()));
    // Native layout follows the canonical anchor key, independently of its display name.
    // Node 38 is reserved for the fixture's DerivedDescriptor carrier type.
    graph.edge(35, "Extends", &[39]);
    graph.property(39, "Key", BaseValue::StringValue("ValueType.TypeDescriptor".into()));
    graph.property(39, "DefinesInstanceTypeKind", BaseValue::BooleanValue(true.into()));
    graph.property(39, "IsAbstractType", BaseValue::BooleanValue(true.into()));
    graph.property(39, "TypeName", BaseValue::StringValue("Broad value anchor label".into()));
    graph.edge(1, "ValueType", &[30]);
    graph.edge(2, "ValueType", &[31]);
    graph.property(1, "DefaultValue", BaseValue::StringValue("text".into()));
    graph.property(2, "DefaultValue", BaseValue::IntegerValue(7.into()));
    let context = graph.context();
    for id in [1, 2] {
        assert!(matches!(
            read(
                &context,
                id,
                ReadableHolonAction::GetPropertyValue { name: PropertyName("DefaultValue".into()) }
            )
            .await
            .unwrap(),
            MapResult::Value(_)
        ));
    }
    assert!(
        matches!(read(&context, 4, ReadableHolonAction::GetPropertyValueKind).await.unwrap(), MapResult::Value(BaseValue::StringValue(kind)) if kind.0 == "AnyBaseValue")
    );
}

#[tokio::test]
async fn reads_actual_values_without_validation_and_preserves_absence() {
    let mut graph = Graph::default();
    graph.edge(1, "DescribedBy", &[3]);
    graph.edge(2, "DescribedBy", &[3]);
    graph.edge(3, "InstanceProperties", &[4]);
    graph.property(4, "TypeName", BaseValue::StringValue("Name".into()));
    graph.edge(4, "ValueType", &[30]);
    graph.property(1, "Name", BaseValue::IntegerValue(7.into()));
    let context = graph.context();
    assert!(matches!(
        read(
            &context,
            1,
            ReadableHolonAction::GetPropertyValue { name: PropertyName("Name".into()) }
        )
        .await
        .unwrap(),
        MapResult::Value(BaseValue::IntegerValue(_))
    ));
    assert!(matches!(
        read(
            &context,
            2,
            ReadableHolonAction::GetPropertyValue { name: PropertyName("Name".into()) }
        )
        .await
        .unwrap(),
        MapResult::None
    ));
    assert!(
        matches!(read(&context, 3, ReadableHolonAction::GetInstanceProperties).await.unwrap(), MapResult::Collection(properties) if properties.get_members().len() == 1)
    );
}

#[tokio::test]
async fn reads_ordering_policy_and_rejects_missing_or_invalid_flags() {
    let mut graph = Graph::default();
    graph.property(1, "IsOrdered", BaseValue::BooleanValue(true.into()));
    graph.property(2, "IsOrdered", BaseValue::BooleanValue(false.into()));
    graph.property(3, "IsOrdered", BaseValue::StringValue("true".into()));
    let context = graph.context();
    for (id, expected) in [(1, true), (2, false)] {
        assert!(matches!(
            read(&context, id, ReadableHolonAction::GetRelationshipIsOrdered).await.unwrap(),
            MapResult::Value(BaseValue::BooleanValue(value)) if value.0 == expected
        ));
    }
    for id in [3, 4] {
        assert!(read(&context, id, ReadableHolonAction::GetRelationshipIsOrdered).await.is_err());
    }
}

#[tokio::test]
async fn resolves_inherited_instance_key_policy_in_rust() {
    let mut graph = Graph::default();
    graph.edge(1, "Extends", &[2]);
    graph.edge(2, "InstanceKeyRule", &[39]);
    graph.edge(39, "DescribedBy", &[3]);
    graph.edge(3, "Extends", &[4]);
    graph.property(3, "TypeName", BaseValue::StringValue("TypeNameRule".into()));
    graph.property(3, "IsAbstractType", BaseValue::BooleanValue(false.into()));
    graph.property(4, "TypeName", BaseValue::StringValue("KeyRuleType".into()));
    graph.edge(5, "InstanceKeyRule", &[40]);
    graph.edge(40, "DescribedBy", &[37]);
    graph.edge(37, "Extends", &[4]);
    graph.property(37, "TypeName", BaseValue::StringValue("NoneRule".into()));
    graph.property(37, "IsAbstractType", BaseValue::BooleanValue(false.into()));
    let context = graph.context();
    for (id, expected) in [(1, true), (5, false)] {
        assert!(matches!(
            read(&context, id, ReadableHolonAction::GetHasInstanceKey).await.unwrap(),
            MapResult::Value(BaseValue::BooleanValue(value)) if value.0 == expected
        ));
    }
    assert!(read(&context, 7, ReadableHolonAction::GetHasInstanceKey).await.is_err());
}

#[tokio::test]
async fn reads_key_presence_for_configured_key_rule_instances() {
    let mut graph = Graph::default();
    graph.property(4, "TypeName", BaseValue::StringValue("KeyRuleType".into()));
    graph.property(37, "TypeName", BaseValue::StringValue("NoneRule".into()));
    graph.property(37, "IsAbstractType", BaseValue::BooleanValue(false.into()));
    graph.edge(37, "Extends", &[4]);
    for (owner, instance, strategy, owner_name, rule_name) in [
        (1, 2, 3, "ThemeTokenAssignment", "RelationshipPairRule"),
        (5, 6, 7, "HolonSpace", "FormatRule"),
        (8, 9, 7, "DanceImplementation", "FormatRule"),
    ] {
        graph.property(owner, "TypeName", BaseValue::StringValue(owner_name.into()));
        graph.edge(owner, "InstanceKeyRule", &[instance]);
        graph.edge(instance, "DescribedBy", &[strategy]);
        graph.property(strategy, "TypeName", BaseValue::StringValue(rule_name.into()));
        graph.property(strategy, "IsAbstractType", BaseValue::BooleanValue(false.into()));
        graph.edge(strategy, "Extends", &[4]);
    }
    let context = graph.context();
    for id in [1, 5, 8] {
        assert!(matches!(
            read(&context, id, ReadableHolonAction::GetHasInstanceKey).await.unwrap(),
            MapResult::Value(BaseValue::BooleanValue(value)) if value.0
        ));
    }
}

#[tokio::test]
async fn prepared_keylessness_performs_no_backend_reads() {
    for (strategy_id, name, expected) in [(37, "NoneRule", false), (3, "TypeNameRule", true)] {
        let mut graph = Graph::default();
        graph.edge(1, "InstanceKeyRule", &[2]);
        graph.edge(2, "DescribedBy", &[strategy_id]);
        graph.edge(strategy_id, "Extends", &[4]);
        graph.property(strategy_id, "TypeName", BaseValue::StringValue(name.into()));
        graph.property(strategy_id, "IsAbstractType", BaseValue::BooleanValue(false.into()));
        let reads = graph.reads.clone();
        let context = graph.context();
        let prepared =
            crate::prepared_descriptor_fixture::construct(&context, Graph::reference(&context, 1))
                .unwrap();
        let before = reads.load(std::sync::atomic::Ordering::SeqCst);
        let value = crate::holon_command_handler::handle_holon_command(HolonCommand {
            context: context.clone(),
            target: prepared.holon().clone(),
            action: HolonAction::Read(ReadableHolonAction::GetHasInstanceKey),
        })
        .await
        .unwrap();
        assert!(
            matches!(value, MapResult::Value(BaseValue::BooleanValue(value)) if value.0 == expected)
        );
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), before);
    }
}

/// Forces two real command-handler reads to overlap on one bound transaction.
/// Timeouts turn accidental serialization into a failure instead of a hung test.
#[derive(Debug, Default)]
struct ReadOverlap {
    state: std::sync::Mutex<(bool, bool)>,
    changed: std::sync::Condvar,
}
impl ReadOverlap {
    fn arrive(&self, name: &RelationshipName) {
        let mut state = self.state.lock().unwrap();
        if name.to_string() == "Slow" {
            state.0 = true;
            self.changed.notify_all();
            let (state, timeout) = self
                .changed
                .wait_timeout_while(state, std::time::Duration::from_secs(5), |state| !state.1)
                .unwrap();
            assert!(
                !timeout.timed_out() && state.1,
                "second read must finish while first is pending"
            );
        }
    }
}

#[test]
fn concurrent_membership_commands_share_context_without_serializing_or_mutating_it() {
    let overlap = Arc::new(ReadOverlap::default());
    let mut graph = Graph { overlap: Some(overlap.clone()), ..Graph::default() };
    graph.edge(1, "Slow", &[2]);
    graph.edge(1, "Fast", &[3, 4]);
    let context = graph.context();
    let staged_before = context.lookup().staged_count().unwrap();
    let transient_before = context.lookup().transient_count().unwrap();
    let execute = |name: &str| {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let result = runtime
            .block_on(read(
                &context,
                1,
                ReadableHolonAction::GetRelatedHolons {
                    name: RelationshipName(name.into()),
                    hint: holons_core::RelationshipReadHint::RequireFresh,
                },
            ))
            .unwrap();
        let MapResult::Collection(collection) = result else {
            panic!("expected membership");
        };
        collection
            .get_members()
            .iter()
            .map(|member| member.holon_id().unwrap().local_id().0[0])
            .collect::<Vec<_>>()
    };
    std::thread::scope(|scope| {
        let slow = scope.spawn(|| execute("Slow"));
        let (state, timeout) = overlap
            .changed
            .wait_timeout_while(
                overlap.state.lock().unwrap(),
                std::time::Duration::from_secs(5),
                |state| !state.0,
            )
            .unwrap();
        assert!(!timeout.timed_out() && state.0, "first read must reach the service");
        drop(state);
        let fast = scope.spawn(|| {
            let members = execute("Fast");
            overlap.state.lock().unwrap().1 = true;
            overlap.changed.notify_all();
            members
        });
        assert_eq!(fast.join().unwrap(), vec![3, 4]);
        assert_eq!(slow.join().unwrap(), vec![2]);
    });
    assert_eq!(context.lookup().staged_count().unwrap(), staged_before);
    assert_eq!(context.lookup().transient_count().unwrap(), transient_before);
    assert_eq!(execute("Fast"), vec![3, 4]);
}
