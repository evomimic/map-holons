use super::*;
use crate::controller::tests::context;
use core_types::{HolonId, LocalId};
use holons_core::core_shared_objects::transient_holon_manager::ToHolonCloneModel;
use holons_core::core_shared_objects::{
    holon::{SavedHolon, StagedHolon, StagedState},
    space_manager::HolonSpaceManager,
    Holon, ServiceRoutingPolicy,
};
use holons_core::reference_layer::HolonServiceApi;
use std::any::Any;
use std::collections::HashMap;

/// Supplies one described saved source so promotion exercises the real nursery path.
#[derive(Debug)]
struct SavedSourceService {
    holons: HashMap<HolonId, SavedHolon>,
    relationships: HashMap<(HolonId, RelationshipName), Vec<HolonId>>,
}

impl HolonServiceApi for SavedSourceService {
    fn as_any(&self) -> &dyn Any {
        self
    }

    /// Saved promotion acquires its authored contract through ordinary EHD lookup.
    /// These storage fixtures omit the Descriptor Runtime package; project their
    /// contract at the mock service boundary, retaining saved declaring origins.
    fn construct_effective_holon_descriptor_internal(
        &self,
        context: &Arc<TransactionContext>,
        target: HolonReference,
    ) -> Result<holons_core::descriptors::EffectiveHolonDescriptor, HolonError> {
        use holons_core::descriptors::{
            ComputedEffectiveSchema, Descriptor, EffectiveHolonDescriptor, PreparedRelationship,
            PreparedSchema, RelationshipDescriptor,
        };
        use CoreRelationshipTypeName as R;

        let schema = ComputedEffectiveSchema::resolve(&target)?;
        let mut prepared = PreparedSchema {
            lineage: schema
                .lineage
                .iter()
                .map(ReadableHolon::holon_id)
                .collect::<Result<_, _>>()?,
            ..Default::default()
        };
        for occurrence in schema.contributions(R::InstanceRelationships) {
            let descriptor = RelationshipDescriptor::from_holon(occurrence.member.clone());
            prepared.relationships.push(PreparedRelationship {
                navigation: Some(holons_core::descriptors::RelationshipNavigation::Plural),
                identity: descriptor.holon().full_reference_id_string(),
                name: descriptor.base_relationship_name()?,
                policy: holons_core::RelationshipCachePolicy::Fresh,
                updateable: true,
                membership_fixed_at_first_commit: None,
                target_binding: None,
                is_definitional: None,
            });
        }
        let mut result = context.mutation().new_holon(None)?;
        result.add_related_holons(R::DescribedHolonType, vec![target])?;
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

    fn relationship_cache_policy(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
        _: &RelationshipName,
    ) -> Result<Option<holons_core::RelationshipCachePolicy>, HolonError> {
        Ok(Some(holons_core::RelationshipCachePolicy::Fresh))
    }

    fn fetch_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        id: &HolonId,
    ) -> Result<Holon, HolonError> {
        self.holons
            .get(id)
            .cloned()
            .map(Holon::Saved)
            .ok_or_else(|| HolonError::HolonNotFound(id.to_string()))
    }

    fn fetch_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        source: &HolonId,
        name: &RelationshipName,
    ) -> Result<HolonCollection, HolonError> {
        let mut collection = HolonCollection::new_existing();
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

    fn fetch_all_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        source: &HolonId,
    ) -> Result<RelationshipMap, HolonError> {
        let mut relationships = HashMap::new();
        for (id, name) in self.relationships.keys() {
            if id == source {
                let collection = self.fetch_related_holons_internal(context, source, name)?;
                relationships.insert(name.clone(), collection);
            }
        }
        RelationshipMap::from_collections(relationships)
    }

    fn commit_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &[StagedReference],
    ) -> Result<TransientReference, HolonError> {
        panic!("unexpected commit")
    }

    fn delete_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &LocalId,
    ) -> Result<(), HolonError> {
        panic!("unexpected delete")
    }

    fn get_all_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
    ) -> Result<HolonCollection, HolonError> {
        panic!("unexpected storage enumeration")
    }

    fn load_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: TransientReference,
    ) -> Result<TransientReference, HolonError> {
        panic!("unexpected load")
    }
}

#[test]
fn saved_write_source_without_a_staged_match_is_promoted_and_reused() {
    let id = HolonId::Local(LocalId(vec![201]));
    let mut properties = PropertyMap::new();
    properties.insert(CorePropertyTypeName::Key.as_property_name(), "saved-source".to_base_value());
    properties.insert("Title".to_property_name(), "Authored title".to_base_value());
    let source = SavedHolon::new(id.local_id().clone(), properties.clone(), None, MapInteger(1));
    let mut descriptor_properties = PropertyMap::new();
    descriptor_properties
        .insert(CorePropertyTypeName::Key.as_property_name(), "SavedSourceType".to_base_value());
    descriptor_properties.insert(
        CorePropertyTypeName::TypeName.as_property_name(),
        "SavedSourceType".to_base_value(),
    );
    let descriptor =
        SavedHolon::new(LocalId(vec![202]), descriptor_properties, None, MapInteger(1));
    let space = HolonSpaceManager::new_with_managers(
        None,
        Arc::new(SavedSourceService {
            holons: HashMap::from([
                (id.clone(), source),
                (HolonId::Local(LocalId(vec![202])), descriptor),
            ]),
            relationships: HashMap::from([(
                (id.clone(), CoreRelationshipTypeName::DescribedBy.as_relationship_name()),
                vec![HolonId::Local(LocalId(vec![202]))],
            )]),
        }),
        None,
        ServiceRoutingPolicy::BlockExternal,
    );
    let context = space.get_transaction_manager().open_public_transaction(space.clone()).unwrap();
    let saved = HolonReference::smart_with_key(
        context.space_read_handle(),
        id.clone(),
        "saved-source".into(),
    );
    assert!(matches!(
        context.lookup().get_staged_holons_by_base_key(&"saved-source".into()),
        Err(HolonError::HolonNotFound(_))
    ));

    let promoted = LoaderRefResolver::resolve_staged_write_source(&context, &saved).unwrap();
    assert!(promoted.is_in_state(&context, StagedState::ForUpdate).unwrap());
    assert_eq!(promoted.into_model().unwrap().property_map, properties);
    assert_eq!(saved.into_model().unwrap().property_map, properties);
    let reused = LoaderRefResolver::resolve_staged_write_source(&context, &saved).unwrap();
    assert_eq!(reused, promoted);
    assert_eq!(
        context.lookup().get_staged_holons_by_base_key(&"saved-source".into()).unwrap().len(),
        1
    );
}

struct SavedRelationshipFixture {
    context: Arc<TransactionContext>,
    source: HolonReference,
    descriptor: HolonReference,
    existing_target: HolonReference,
}

impl SavedRelationshipFixture {
    fn new(name: &str, is_definitional: Option<bool>) -> Self {
        let id = |byte| HolonId::Local(LocalId(vec![byte]));
        let mut holons = HashMap::new();
        for (byte, key, type_name) in [
            (201, "saved-source", "SavedSource"),
            (202, "SavedSourceType", "SavedSourceType"),
            (203, "DescribedBy.RelationshipType", "DescribedBy"),
            (204, "DeclaredRelationshipType.RelationshipType", "DeclaredRelationshipType"),
            (205, "AuthoredEdge.RelationshipType", name),
            (206, "saved-target", "SavedTarget"),
        ] {
            let mut properties = PropertyMap::new();
            properties.insert(CorePropertyTypeName::Key.as_property_name(), key.to_base_value());
            properties.insert(
                CorePropertyTypeName::TypeName.as_property_name(),
                type_name.to_base_value(),
            );
            if byte == 203 || byte == 205 {
                if let Some(flag) = if byte == 203 { Some(true) } else { is_definitional } {
                    properties.insert(
                        CorePropertyTypeName::IsDefinitional.as_property_name(),
                        flag.to_base_value(),
                    );
                }
            }
            holons.insert(
                id(byte),
                SavedHolon::new(LocalId(vec![byte]), properties, None, MapInteger(1)),
            );
        }
        let relationships = HashMap::from([
            ((id(201), "DescribedBy".to_relationship_name()), vec![id(202)]),
            ((id(201), name.to_relationship_name()), vec![id(206)]),
            ((id(202), "InstanceRelationships".to_relationship_name()), vec![id(203), id(205)]),
            ((id(203), "Extends".to_relationship_name()), vec![id(204)]),
            ((id(205), "Extends".to_relationship_name()), vec![id(204)]),
        ]);
        let space = HolonSpaceManager::new_with_managers(
            None,
            Arc::new(SavedSourceService { holons, relationships }),
            None,
            ServiceRoutingPolicy::BlockExternal,
        );
        let context =
            space.get_transaction_manager().open_public_transaction(space.clone()).unwrap();
        let source = HolonReference::smart_with_key(
            context.space_read_handle(),
            id(201),
            "saved-source".into(),
        );
        let descriptor = HolonReference::smart_with_key(
            context.space_read_handle(),
            id(202),
            "SavedSourceType".into(),
        );
        let existing_target = HolonReference::smart_with_key(
            context.space_read_handle(),
            id(206),
            "saved-target".into(),
        );
        Self { context, source, descriptor, existing_target }
    }
}

#[test]
fn saved_relationship_imports_preserve_replays_and_account_for_additions() {
    for (name, is_definitional) in
        [("InstanceProperties", Some(true)), ("AuthoredBy", Some(false)), ("Unresolved", None)]
    {
        let f = SavedRelationshipFixture::new(name, is_definitional);
        let source = LoaderRefResolver::resolve_staged_write_source(&f.context, &f.source).unwrap();
        let properties = f.source.into_model().unwrap().property_map;
        assert_eq!(
            LoaderRefResolver::write_bootstrap_relationship(
                source.clone(),
                &"DescribedBy".to_relationship_name(),
                vec![f.descriptor.clone()],
            )
            .unwrap(),
            0,
            "reattaching the saved descriptor creates no edge"
        );
        assert_eq!(
            LoaderRefResolver::write_assembled_relationship(
                source.clone(),
                &name.to_relationship_name(),
                vec![f.existing_target.clone(), f.existing_target.clone()],
            )
            .unwrap(),
            0,
            "cloned saved targets must not be appended again"
        );
        assert!(source.is_in_state(&f.context, StagedState::ForUpdate).unwrap());

        let added = node(&f.context, "added-target");
        for expected_count in [1, 0] {
            assert_eq!(
                LoaderRefResolver::write_assembled_relationship(
                    source.clone(),
                    &name.to_relationship_name(),
                    vec![f.existing_target.clone(), added.clone().into(), added.clone().into()],
                )
                .unwrap(),
                expected_count
            );
            if expected_count > 0 {
                assert_eq!(source.staged_state().unwrap(), StagedState::ForUpdate);
                source.account_for_assembled_relationship_change(name).unwrap();
            }
            let state = if is_definitional == Some(false) {
                StagedState::ForUpdateGraphOnly
            } else {
                StagedState::ForUpdateNewVersion
            };
            assert!(source.is_in_state(&f.context, state).unwrap());
            assert_eq!(source.related_holons(name).unwrap().read().unwrap().get_members().len(), 2);
            assert_eq!(source.into_model().unwrap().property_map, properties);
        }
        assert_eq!(f.source.into_model().unwrap().property_map, properties);
        assert_eq!(f.source.related_holons(name).unwrap().read().unwrap().get_members().len(), 1);
    }
}

#[test]
fn saved_descriptor_replacement_is_version_producing() {
    let f = SavedRelationshipFixture::new("AuthoredBy", Some(false));
    let source = LoaderRefResolver::resolve_staged_write_source(&f.context, &f.source).unwrap();
    let replacement = node(&f.context, "ReplacementType");
    assert_eq!(
        LoaderRefResolver::write_bootstrap_relationship(
            source.clone(),
            &"DescribedBy".to_relationship_name(),
            vec![replacement.clone().into()],
        )
        .unwrap(),
        1
    );
    assert!(source.is_in_state(&f.context, StagedState::ForUpdateNewVersion).unwrap());
    assert_eq!(HolonReference::from(&source).get_descriptor().unwrap(), Some(replacement.into()));
    assert_eq!(f.source.get_descriptor().unwrap(), Some(f.descriptor));
}

fn node(context: &Arc<TransactionContext>, key: &str) -> StagedReference {
    let mut transient = context.mutation().new_holon(Some(key.into())).unwrap();
    transient.with_property_value(CorePropertyTypeName::TypeName, key).unwrap();
    transient.with_property_value(CorePropertyTypeName::IsAbstractType, false).unwrap();
    context.mutation().stage_new_holon(transient).unwrap()
}

fn edge(source: &mut StagedReference, name: &str, target: &StagedReference) {
    source.add_related_holons_ungoverned(name, vec![target.into()]).unwrap();
}

struct Fixture {
    context: Arc<TransactionContext>,
    book: StagedReference,
    person: StagedReference,
    book_type: StagedReference,
    declared: StagedReference,
}

impl Fixture {
    fn new() -> Self {
        let context = context();
        let mut book_type = node(&context, "BookType");
        let person_type = node(&context, "PersonType");
        let declared_root = node(&context, "DeclaredRelationshipType");
        let inverse_root = node(&context, "InverseRelationshipType");
        let mut declared = node(&context, "AuthoredBy");
        let mut inverse = node(&context, "AuthorOf");
        for (descriptor, root, source, target) in [
            (&mut declared, &declared_root, &book_type, &person_type),
            (&mut inverse, &inverse_root, &person_type, &book_type),
        ] {
            edge(descriptor, "Extends", root);
            edge(descriptor, "SourceType", source);
            edge(descriptor, "TargetType", target);
            descriptor.with_property_value(CorePropertyTypeName::IsDefinitional, false).unwrap();
            descriptor.with_property_value(CorePropertyTypeName::IsOrdered, false).unwrap();
            descriptor.with_property_value(CorePropertyTypeName::AllowsDuplicates, false).unwrap();
        }
        edge(&mut declared, "HasInverse", &inverse);
        edge(&mut book_type, "InstanceRelationships", &declared);
        let mut book = node(&context, "book");
        let mut person = node(&context, "person");
        edge(&mut book, "DescribedBy", &book_type);
        edge(&mut person, "DescribedBy", &person_type);
        Self { context, book, person, book_type, declared }
    }

    fn reference(
        &self,
        source: &StagedReference,
        name: &str,
        target: &StagedReference,
    ) -> TransientReference {
        let mut reference =
            self.context.mutation().new_holon(Some("relationship-reference".into())).unwrap();
        reference.with_property_value(CorePropertyTypeName::RelationshipName, name).unwrap();
        for (role, endpoint) in [
            (CoreRelationshipTypeName::ReferenceSource, source),
            (CoreRelationshipTypeName::ReferenceTarget, target),
        ] {
            let mut wrapper =
                self.context.mutation().new_holon(Some("endpoint-reference".into())).unwrap();
            wrapper
                .with_property_value(
                    CorePropertyTypeName::HolonKey,
                    endpoint.key().unwrap().unwrap(),
                )
                .unwrap();
            reference.add_related_holons(role, vec![wrapper.into()]).unwrap();
        }
        reference
    }
}

#[test]
fn declared_relationship_is_accepted_and_resolved_once() {
    let f = Fixture::new();
    let result = LoaderRefResolver::resolve_relationships(
        &f.context,
        vec![f.reference(&f.book, "AuthoredBy", &f.person)],
    )
    .unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.links_created, 1);
    assert_eq!(result.metrics.assembly.endpoint_resolution_calls, 1);
}

#[test]
fn assembly_preserves_unlicensed_names_without_inverting_them() {
    // Assembly preserves authored input for validation against the completed
    // graph; it must not infer or synthesize a forward edge from an inverse name.
    for name in ["AuthorOf", "Unknown"] {
        let f = Fixture::new();
        let result = LoaderRefResolver::resolve_relationships(
            &f.context,
            vec![f.reference(&f.person, name, &f.book), f.reference(&f.person, name, &f.book)],
        )
        .unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.links_created, 1, "replayed authored edges are deduplicated");
        assert_eq!(
            f.person.related_holons(name).unwrap().read().unwrap().get_members(),
            &vec![HolonReference::from(&f.book)]
        );
        assert!(f
            .book
            .related_holons("AuthoredBy")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .is_empty());
        assert_eq!(result.metrics.assembly.endpoint_resolution_calls, 2);
    }
}

#[test]
fn assembly_allows_declarations_before_or_after_their_use() {
    for declaration_first in [false, true] {
        let mut f = Fixture::new();
        f.book_type
            .remove_related_holons("InstanceRelationships", vec![(&f.declared).into()])
            .unwrap();
        let mut references = vec![
            f.reference(&f.book, "AuthoredBy", &f.person),
            f.reference(&f.book_type, "InstanceRelationships", &f.declared),
        ];
        if declaration_first {
            references.reverse();
        }
        let result = LoaderRefResolver::resolve_relationships(&f.context, references).unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.links_created, 2);
        assert_eq!(
            f.book.related_holons("AuthoredBy").unwrap().read().unwrap().get_members(),
            &vec![HolonReference::from(&f.person)]
        );
        // Assembly must remain usable before the Descriptor Runtime schema exists.
        holons_core::descriptors::ComputedEffectiveSchema::resolve(&(&f.book_type).into())
            .unwrap()
            .get_relationship_by_name("AuthoredBy")
            .unwrap();
        assert_eq!(result.metrics.assembly.endpoint_resolution_calls, 2);
    }
}

#[test]
fn endpoint_failure_is_counted_without_declaredness_lookup() {
    let f = Fixture::new();
    let mut broken = f.context.mutation().new_holon(Some("broken-reference".into())).unwrap();
    broken.with_property_value(CorePropertyTypeName::RelationshipName, "AuthoredBy").unwrap();
    let result = LoaderRefResolver::resolve_relationships(&f.context, vec![broken]).unwrap();
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.metrics.assembly.endpoint_resolution_calls, 1);
}

#[test]
fn bootstrap_subpasses_count_their_own_endpoint_work() {
    let f = Fixture::new();
    let untyped = node(&f.context, "untyped");
    let base = node(&f.context, "BaseType");
    // Input order is immaterial: partitioning, not queue position, assigns work
    // to the two bootstrap phases. Neither reference enters ordinary assembly.
    let result = LoaderRefResolver::resolve_relationships(
        &f.context,
        vec![
            f.reference(&f.book_type, "Extends", &base),
            f.reference(&untyped, "DescribedBy", &f.book_type),
        ],
    )
    .unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.metrics.described_by.endpoint_resolution_calls, 1);
    assert_eq!(result.metrics.extends.endpoint_resolution_calls, 1);
    assert_eq!(result.metrics.assembly.endpoint_resolution_calls, 0);
    assert_eq!(result.metrics.described_by.elapsed_micros, 0, "no HDK clock in unit tests");
}

/// Accounting must see declarations authored later in the same assembly pass.
#[test]
fn promoted_source_accounts_against_later_declarations() {
    for (name, is_definitional) in [("AuthoredBy", false), ("AuthoredBy", true), ("Extends", true)]
    {
        let saved = SavedRelationshipFixture::new(name, Some(is_definitional));
        let source =
            LoaderRefResolver::resolve_staged_write_source(&saved.context, &saved.source).unwrap();
        let contract = node(&saved.context, "ImportedContract");
        let mut declaration = node(&saved.context, name);
        let root = node(&saved.context, "DeclaredRelationshipType");
        edge(&mut declaration, "Extends", &root);
        declaration
            .with_property_value(CorePropertyTypeName::IsDefinitional, is_definitional)
            .unwrap();
        let target = node(&saved.context, "new-target");
        // Model the promoted source with an imported descriptor binding, independently
        // of descriptor replacement accounting, which has its own regression test.
        let mut model = source.holon_clone_model().unwrap();
        let mut descriptors = HolonCollection::new_existing();
        descriptors.add_references(vec![(&contract).into()]).unwrap();
        let mut relationships: HashMap<_, _> = model
            .relationships
            .as_ref()
            .unwrap()
            .iter()
            .into_iter()
            .map(|(name, handle)| (name, handle.snapshot().unwrap()))
            .collect();
        relationships.insert("DescribedBy".to_relationship_name(), descriptors);
        model.relationships = Some(RelationshipMap::from_collections(relationships).unwrap());
        *source.get_holon_to_commit(&saved.context).unwrap().write().unwrap() = Holon::Staged(
            StagedHolon::new_for_update_from_clone_model(
                model,
                saved.source.holon_id().unwrap().local_id().clone(),
            )
            .unwrap(),
        );
        let fixture = Fixture {
            context: saved.context.clone(),
            book: source.clone(),
            person: target.clone(),
            book_type: contract.clone(),
            declared: declaration.clone(),
        };
        let use_reference = fixture.reference(&source, name, &target);
        let declaration_reference =
            fixture.reference(&contract, "InstanceRelationships", &declaration);
        let result = LoaderRefResolver::resolve_relationships(
            &saved.context,
            vec![use_reference, declaration_reference],
        )
        .unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(result.links_created, 2);
        assert_eq!(
            source.staged_state().unwrap(),
            if is_definitional {
                StagedState::ForUpdateNewVersion
            } else {
                StagedState::ForUpdateGraphOnly
            }
        );
        // Replayed edges produce no additional accounting or version promotion.
        let replay = LoaderRefResolver::resolve_relationships(
            &saved.context,
            vec![fixture.reference(&source, name, &target)],
        )
        .unwrap();
        assert!(replay.errors.is_empty());
        assert_eq!(replay.links_created, 0);
    }
}

#[test]
fn promoted_source_undeclared_addition_preserves_lifecycle() {
    let saved = SavedRelationshipFixture::new("AuthoredBy", Some(false));
    let source =
        LoaderRefResolver::resolve_staged_write_source(&saved.context, &saved.source).unwrap();
    let target = node(&saved.context, "new-target");
    let fixture = Fixture {
        context: saved.context.clone(),
        book: source.clone(),
        person: target.clone(),
        book_type: node(&saved.context, "unused-contract"),
        declared: node(&saved.context, "unused-declaration"),
    };
    let result = LoaderRefResolver::resolve_relationships(
        &saved.context,
        vec![fixture.reference(&source, "UnknownRelationship", &target)],
    )
    .unwrap();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.links_created, 1);
    assert_eq!(source.staged_state().unwrap(), StagedState::ForUpdate);
    assert_eq!(
        source.related_holons("UnknownRelationship").unwrap().read().unwrap().get_members(),
        &vec![HolonReference::from(target)]
    );
}
