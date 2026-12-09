use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::{fmt, sync::Arc};

use hdk::prelude::*;
use holons_core::core_shared_objects::{ReadableHolonState, SavedHolon};
use holons_core::reference_layer::{ReadableHolon, TransientReference};
use holons_core::RelationshipMap;
use holons_guest_integrity::type_conversions::try_action_hash_from_local_id;
use holons_guest_integrity::{
    LOCAL_HOLON_SPACE_DESCRIPTION, LOCAL_HOLON_SPACE_NAME, LOCAL_HOLON_SPACE_PATH,
};

use crate::get_holon_by_path;
use crate::guest_shared_objects::commit_functions;
use crate::persistence_layer::{
    delete_holon_node, expand_all_from_source, expand_from_source, expand_from_source_by_key,
    get_holon, has_visible_holon_delete, index_local_holon_space, persist_holon,
    saved_holon_from_stored,
};
use base_types::{BaseValue, MapString};
use core_types::{CanonicalKey, HolonError, HolonId, HolonWriteRequest, KeyMatch, SmartLink};
use holons_core::{
    core_shared_objects::{transactions::TransactionContext, Holon, HolonCollection},
    reference_layer::{HolonReference, HolonServiceApi, SmartReference, WritableHolon},
    StagedReference,
};
use holons_integrity::LinkTypes;
use holons_loader::HolonLoaderController;
use integrity_core_types::{
    LineageIntegrityReason, LocalId, PropertyMap, PropertyName, RelationshipName,
};
use type_names::{CorePropertyTypeName, CoreRelationshipTypeName};

const CORE_SCHEMA_SPACE_KEY: &str = "MAP.CoreSchemaSpace";

pub struct GuestHolonService;

impl GuestHolonService {
    pub fn new() -> Self {
        GuestHolonService
    }

    fn create_local_space_holon(
        &self,
        context: &Arc<TransactionContext>,
    ) -> Result<SavedHolon, HolonError> {
        // Define the name and description for the local space holon
        let name: MapString = MapString(LOCAL_HOLON_SPACE_NAME.to_string());
        let description: MapString = MapString(LOCAL_HOLON_SPACE_DESCRIPTION.to_string());

        // Create new (empty) TransientHolon
        let mut space_holon_reference = context.mutation().new_holon(Some(name.clone()))?;
        space_holon_reference
            .with_property_value(
                PropertyName(MapString("name".to_string())),
                name.clone().into_base_value(),
            )?
            .with_property_value(
                PropertyName(MapString("description".to_string())),
                description.into_base_value(),
            )?;
        // Try to create the holon node in the DHT. The space holon begins its own lineage.
        let stored = persist_holon(HolonWriteRequest::PublishRoot {
            holon_node: space_holon_reference.into_model()?,
        })?;
        let saved_holon = saved_holon_from_stored(stored);

        // Retrieve the local ID for the holon
        let local_id = saved_holon.get_local_id()?;

        // Log the creation of the LocalHolonSpace
        info!("Created LocalHolonSpace with id {:#?}", local_id);

        // Anchor the persisted lineage root under the canonical LocalHolonSpace path.
        index_local_holon_space(&local_id)?;

        // Return the created holon
        Ok(saved_holon)
    }

    /// "Guard" function that confirms the HolonId is a LocalId and, if not, returns an
    /// InvalidParameter error.
    fn ensure_id_is_local(id: &HolonId) -> Result<LocalId, HolonError> {
        match id {
            HolonId::Local(local_id) => Ok(local_id.clone()),
            HolonId::External(_) => {
                Err(HolonError::InvalidParameter("Expected LocalId, found ExternalId.".to_string()))
            }
        }
    }

    /// Ensures that a Local Space Holon exists in the DHT. If not, it creates one.
    ///
    /// This function attempts to fetch the SpaceHolon from persistent storage.
    /// If previously saved, return a HolonReference to it.
    /// Otherwise, create (and persist) it and return a HolonReference to it.
    ///
    /// # Returns
    ///
    /// * `Ok(HolonReference::Smart)` – The Local Space Holon reference if successful.
    /// * `Err(HolonError)` – If any errors occur during retrieval or creation.
    pub fn ensure_local_holon_space(
        &self,
        context: &Arc<TransactionContext>,
    ) -> Result<HolonReference, HolonError> {
        let space_holon_result =
            get_holon_by_path(LOCAL_HOLON_SPACE_PATH.to_string(), LinkTypes::LocalHolonSpace)?;

        let holon = match space_holon_result {
            Some(holon) => holon,
            None => {
                info!("Local Space Holon not found in storage, creating a new one.");
                self.create_local_space_holon(context)?
            }
        };

        let local_id = holon.get_local_id()?;

        let handle = context.space_read_handle();

        Ok(HolonReference::Smart(SmartReference::new_from_id(handle, HolonId::Local(local_id))))
    }

    fn mint_smart_reference(
        &self,
        context: &Arc<TransactionContext>,
        holon_id: HolonId,
        smart_property_values: Option<PropertyMap>,
    ) -> Result<HolonReference, HolonError> {
        let handle = context.space_read_handle();

        let smart = match smart_property_values {
            Some(props) => SmartReference::new_with_properties(handle, holon_id, props),
            None => SmartReference::new_from_id(handle, holon_id),
        };

        Ok(HolonReference::Smart(smart))
    }

    /// Returns whether an exact persisted version still has a visible successor.
    fn has_visible_successor(&self, local_id: &LocalId) -> Result<bool, HolonError> {
        let successors = expand_from_source(
            local_id,
            &CoreRelationshipTypeName::Successor.as_relationship_name(),
        )?;
        for successor in successors {
            let HolonId::Local(successor_id) = successor.target_id else {
                return Err(HolonError::InvalidHolonReference(
                    "Successor SmartLink target must be local".to_string(),
                ));
            };
            if get_holon(&successor_id)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Mints the runtime reference for one decoded SmartLink, paired with its optional key.
    ///
    /// Reads the canonical Tag v1 fields directly. Tag v1 encodes "keyless" as the empty
    /// canonical key and "no cached target properties" as an empty property map; both
    /// surface as `None` here.
    fn reference_from_smartlink(
        &self,
        context: &Arc<TransactionContext>,
        smartlink: &SmartLink,
    ) -> Result<(Option<MapString>, HolonReference), HolonError> {
        let _read_cost =
            crate::read_cost::Scope::enter(crate::read_cost::Component::ReferenceBinding);
        let (key, smart_property_values) = smartlink_reference_properties(smartlink);

        let reference =
            self.mint_smart_reference(context, smartlink.target_id.clone(), smart_property_values)?;

        Ok((key, reference))
    }

    /// Ownership and its keyed discovery index belong to the Space lineage.
    /// Browsing a Space successor reads the actual persisted root bucket.
    fn ownership_source(
        context: &Arc<TransactionContext>,
        source: &HolonId,
    ) -> Result<LocalId, HolonError> {
        Self::ensure_id_is_local(source)?;
        let root = SmartReference::new_from_id(context.space_read_handle(), source.clone())
            .lineage_root_id()?;
        Self::ensure_id_is_local(&root)
    }

    fn get_lineage_roots_by_key(
        &self,
        context: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<Vec<LocalId>, HolonError> {
        let Some(space) = context.get_space_holon()? else {
            if context.is_bootstrap_provisioning() {
                return Ok(Vec::new());
            }
            return Err(HolonError::InvalidState(
                "saved-holon lookup requires a persisted HolonSpace".into(),
            ));
        };
        let space_id = Self::ownership_source(context, &space.holon_id()?)?;
        let owns = CoreRelationshipTypeName::Owns.as_relationship_name();
        let canonical_key = CanonicalKey::new(key.0.clone())?;
        let links = expand_from_source_by_key(&space_id, &owns, KeyMatch::Exact(canonical_key))?;

        let mut roots = HashSet::new();
        for link in links {
            let HolonId::Local(target) = link.target_id else {
                return Err(HolonError::InvalidHolonReference(
                    "keyed Owns SmartLink target must be local".to_string(),
                ));
            };
            roots.insert(target);
        }

        let mut roots: Vec<_> = roots.into_iter().collect();
        roots.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(roots)
    }

    fn get_lineage_heads(
        &self,
        context: &Arc<TransactionContext>,
        key: &MapString,
        lineage_root: &LocalId,
        start: &LocalId,
    ) -> Result<Vec<LocalId>, HolonError> {
        fn traverse(
            holon_service: &GuestHolonService,
            context: &Arc<TransactionContext>,
            key: &MapString,
            lineage_root: &LocalId,
            current: LocalId,
            visited: &mut HashSet<LocalId>,
            active_path: &mut HashSet<LocalId>,
            heads: &mut Vec<LocalId>,
        ) -> Result<(), HolonError> {
            if !active_path.insert(current.clone()) {
                return Err(HolonError::LineageIntegrityError {
                    key: key.clone(),
                    lineage_root: lineage_root.clone(),
                    reason: LineageIntegrityReason::CycleDetected,
                });
            }

            let successors = holon_service.expand_smartlinks_from_source_internal(
                context,
                &current,
                &CoreRelationshipTypeName::Successor.as_relationship_name(),
            )?;
            if successors.is_empty() {
                heads.push(current.clone());
            } else {
                for successor in successors {
                    let HolonId::Local(target) = successor.target_id else {
                        return Err(HolonError::LineageIntegrityError {
                            key: key.clone(),
                            lineage_root: lineage_root.clone(),
                            reason: LineageIntegrityReason::MalformedSuccessorLink {
                                detail: "Successor SmartLink target must be local".to_string(),
                            },
                        });
                    };
                    if active_path.contains(&target) {
                        return Err(HolonError::LineageIntegrityError {
                            key: key.clone(),
                            lineage_root: lineage_root.clone(),
                            reason: LineageIntegrityReason::CycleDetected,
                        });
                    }
                    if visited.contains(&target) {
                        continue;
                    }
                    let stored =
                        get_holon(&target)?.ok_or_else(|| HolonError::LineageIntegrityError {
                            key: key.clone(),
                            lineage_root: lineage_root.clone(),
                            reason: LineageIntegrityReason::InvalidSuccessorTarget {
                                target: target.clone(),
                            },
                        })?;
                    if stored.version_metadata.lineage_root().as_local_id() != lineage_root {
                        return Err(HolonError::LineageIntegrityError {
                            key: key.clone(),
                            lineage_root: lineage_root.clone(),
                            reason: LineageIntegrityReason::InvalidSuccessorTarget { target },
                        });
                    }
                    traverse(
                        holon_service,
                        context,
                        key,
                        lineage_root,
                        target.clone(),
                        visited,
                        active_path,
                        heads,
                    )?;
                }
            }

            active_path.remove(&current);
            visited.insert(current);
            Ok(())
        }

        let mut visited = HashSet::new();
        let mut active_path = HashSet::new();
        let mut heads = Vec::new();
        traverse(
            self,
            context,
            key,
            lineage_root,
            start.clone(),
            &mut visited,
            &mut active_path,
            &mut heads,
        )?;
        Ok(heads)
    }

    fn get_lineage_heads_by_key(
        &self,
        context: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<Vec<LocalId>, HolonError> {
        let lineage_roots = self.get_lineage_roots_by_key(context, key)?;
        let mut heads = HashSet::new();

        for lineage_root in lineage_roots {
            for head in self.get_lineage_heads(context, key, &lineage_root, &lineage_root)? {
                if has_visible_holon_delete(&head)? == Some(true) {
                    continue;
                }
                let stored =
                    get_holon(&head)?.ok_or_else(|| HolonError::HolonNotFound(head.to_string()))?;
                if saved_holon_from_stored(stored).key() == Some(key.clone()) {
                    heads.insert(head);
                }
            }
        }

        let mut heads: Vec<_> = heads.into_iter().collect();
        heads.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(heads)
    }
}

/// Produces the key and cached target properties for a SmartReference materialized from a
/// decoded SmartLink.
///
/// The canonical key is structurally authoritative SmartLink data. Carry it as the cached `Key`
/// property so the materialized SmartReference can answer `key()` without hydrating its target.
/// A keyless SmartLink keeps an absent `Key` property.
fn smartlink_reference_properties(
    smartlink: &SmartLink,
) -> (Option<MapString>, Option<PropertyMap>) {
    let key = (!smartlink.canonical_key.as_str().is_empty())
        .then(|| MapString(smartlink.canonical_key.as_str().to_string()));

    let mut smart_property_values = smartlink.target_property_values.clone();
    if let Some(key) = &key {
        let key_property_name = CorePropertyTypeName::Key.as_property_name();
        smart_property_values.insert(key_property_name, BaseValue::StringValue(key.clone()));
    }

    let smart_property_values =
        (!smart_property_values.is_empty()).then_some(smart_property_values);

    (key, smart_property_values)
}

/// Additional keyed Owns links are discovery metadata, not duplicate logical members.
fn is_membership_link(link: &SmartLink) -> bool {
    link.relationship_name != CoreRelationshipTypeName::Owns.as_relationship_name()
        || link.occurrence_id
            != Some(commit_functions::owns_key_index_occurrence_id(&MapString(
                link.canonical_key.as_str().to_owned(),
            )))
}

impl HolonServiceApi for GuestHolonService {
    fn relationship_cache_time_millis(&self) -> Option<u64> {
        sys_time().ok().map(|t| (t.as_micros().max(0) as u64) / 1000)
    }

    fn lineage_affiliation_internal(
        &self,
        _context: &Arc<TransactionContext>,
        root: &HolonId,
    ) -> Result<holons_core::EuAffiliation, HolonError> {
        use holons_core::lineage_resolution::LineageEvidence;
        let HolonId::Local(root) = root else {
            return Err(HolonError::NotImplemented("External lineage affiliation".into()));
        };
        super::lineage_evidence::NativeLineageEvidence.validate_root(
            &core_types::LineageId(root.clone()),
            holons_core::RelationshipReadHint::SchemaDefault,
        )?;
        // The supported schema has no EU affiliation association. This is an
        // explicit unaffiliated-only scope, not a missing-field inference.
        Ok(holons_core::EuAffiliation::Unaffiliated)
    }

    fn calculate_latest_settled_internal(
        &self,
        _context: &Arc<TransactionContext>,
        root: &core_types::LineageId,
        freshness: holons_core::RelationshipReadHint,
    ) -> Result<Option<LocalId>, HolonError> {
        holons_core::lineage_resolution::calculate_latest_settled(
            &super::lineage_evidence::NativeLineageEvidence,
            root,
            freshness,
        )
    }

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
    ) -> Result<holons_core::descriptors::EffectiveHolonDescriptor, HolonError> {
        let profile = cfg!(feature = "descriptor-performance-profiling");
        let before = if profile {
            crate::persistence_layer::smartlink::relationship_read_metrics()
        } else {
            (0, 0, 0)
        };
        let count_before =
            if profile { context.lookup().transient_count().unwrap_or_default() } else { 0 };
        let started = if profile { sys_time().ok() } else { None };
        #[cfg(not(feature = "descriptor-performance-profiling"))]
        let construction_finished = None;
        #[cfg(feature = "descriptor-performance-profiling")]
        let construction_finished;
        #[cfg(not(feature = "descriptor-performance-profiling"))]
        let result =
            holons_core::descriptors::construct_effective_holon_descriptor(context, target);
        #[cfg(feature = "descriptor-performance-profiling")]
        let result = {
            let mut previous_time = started;
            let mut previous_metrics = before;
            let mut details = Vec::new();
            let result = holons_core::descriptors::effective_holon_descriptor::profile_effective_holon_descriptor_construction(
                context, target,
                |phase, collection| {
                    let now = sys_time().ok();
                    let metrics = crate::persistence_layer::smartlink::relationship_read_metrics();
                    let elapsed = previous_time.zip(now).map(|(before, after)| after.as_micros().saturating_sub(before.as_micros())).unwrap_or_default();
                    details.push((phase.to_owned(), collection.to_owned(), elapsed, metrics.0 - previous_metrics.0, metrics.1 - previous_metrics.1, metrics.2 - previous_metrics.2));
                    previous_time = now;
                    previous_metrics = metrics;
                },
            );
            construction_finished = sys_time().ok();
            // Emit after timing to avoid charging log transport to individual phases.
            for (phase, collection, elapsed, calls, queries, links) in details {
                warn!("[effective-descriptor-detail] phase={} collection={} elapsed_us={} link_host_calls={} link_queries={} returned_links={}", phase, collection, elapsed, calls, queries, links);
            }
            result
        };
        if let Some(started) = started {
            let elapsed = construction_finished
                .or_else(|| sys_time().ok())
                .map(|now| now.as_micros().saturating_sub(started.as_micros()))
                .unwrap_or_default();
            let after = crate::persistence_layer::smartlink::relationship_read_metrics();
            warn!("[effective-descriptor-profile] phase=core elapsed_us={} allocations={} link_host_calls={} link_queries={} returned_links={} success={}",
                elapsed, context.lookup().transient_count().unwrap_or(count_before) - count_before,
                after.0 - before.0, after.1 - before.1, after.2 - before.2, result.is_ok());
        }
        result
    }

    fn relationship_cache_policy(
        &self,
        _context: &Arc<TransactionContext>,
        _source_holon_id: &HolonId,
        _relationship_name: &RelationshipName,
    ) -> Result<Option<holons_core::RelationshipCachePolicy>, HolonError> {
        // Each guest request owns a fresh cache. Reuse within that request
        // must not load descriptor graphs merely to decide retention.
        Ok(Some(holons_core::RelationshipCachePolicy::Reuse))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn commit_internal(
        &self,
        context: &Arc<TransactionContext>,
        staged_references: &[StagedReference],
    ) -> Result<TransientReference, HolonError> {
        // Commit the staged holons provided by TransactionContext.
        let commit_response = commit_functions::commit(context, &staged_references)?;

        if context.is_bootstrap_provisioning() {
            self.complete_core_schema_bootstrap(context, staged_references, &commit_response)?;
        }
        // Stage-clear policy is owned by TransactionContext.
        Ok(commit_response)
    }

    fn delete_holon_internal(
        &self,
        _context: &Arc<TransactionContext>,
        local_id: &LocalId,
    ) -> Result<(), HolonError> {
        // Exact storage reads remain historical, including a version with a visible Delete.
        let stored = get_holon(local_id)?
            .ok_or_else(|| HolonError::HolonNotFound(format!("at id: {:?}", local_id.0)))?;

        if self.has_visible_successor(local_id)? {
            return Err(HolonError::InvalidState(
                "cannot delete a non-head holon version with visible successors".to_string(),
            ));
        }
        _context.lineage_registry().invalidate(&stored.version_metadata.lineage_root())?;
        if has_visible_holon_delete(local_id)? == Some(true) {
            // The requested state has already been achieved. Do not create a second native
            // Delete action for a retry, but report success so DeleteHolon remains idempotent.
            return Ok(());
        }

        delete_holon_node(try_action_hash_from_local_id(local_id)?).map(|_| ())
    }

    fn fetch_all_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        source_id: &HolonId,
    ) -> Result<RelationshipMap, HolonError> {
        if !source_id.is_local() {
            return Err(HolonError::InvalidHolonReference("Source id must be Local".to_string()));
        }

        let mut relationship_map: HashMap<RelationshipName, HolonCollection> = HashMap::new();

        let mut reference_map: HashMap<RelationshipName, Vec<(Option<MapString>, HolonReference)>> =
            HashMap::new();

        let mut smartlinks = expand_all_from_source(source_id.local_id())?;
        let root = Self::ownership_source(context, source_id)?;
        if &root != source_id.local_id() {
            let owns = CoreRelationshipTypeName::Owns.as_relationship_name();
            smartlinks.retain(|link| link.relationship_name != owns);
            smartlinks.extend(expand_from_source(&root, &owns)?);
        }

        for smartlink in smartlinks.into_iter().filter(is_membership_link) {
            let (canonical_key, reference) = self.reference_from_smartlink(context, &smartlink)?;

            // The following:
            // 1) adds an entry for relationship name if not already present (via `entry` API)
            // 2) adds a value for the entry if not already present (`.or_insert_with`)
            // 3) retains the tag's canonical key beside the reference to avoid hydrating the target

            reference_map
                .entry(smartlink.relationship_name)
                .or_insert_with(Vec::new)
                .push((canonical_key, reference));
        }

        for (map_name, holon_references) in reference_map {
            let mut collection = HolonCollection::new_existing();
            for (canonical_key, reference) in holon_references {
                collection.add_reference_with_key(canonical_key.as_ref(), &reference)?;
            }
            relationship_map.insert(map_name, collection);
        }

        RelationshipMap::from_collections(relationship_map)
    }

    /// Hydrates exact saved IDs while isolating storage/decode failures per identity.
    fn fetch_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        ids: &[HolonId],
    ) -> Result<Vec<holons_core::core_shared_objects::cache_population::SavedHolonFetch>, HolonError>
    {
        let mut seen = std::collections::HashSet::new();
        Ok(ids
            .iter()
            .filter(|id| seen.insert((*id).clone()))
            .map(|id| holons_core::core_shared_objects::cache_population::SavedHolonFetch {
                id: id.clone(),
                result: self.fetch_holon_internal(context, id),
            })
            .collect())
    }

    /// gets the exact HolonNode version named by the supplied id from the local persistent store,
    /// then "inflates" it into a Holon and returns it
    ///
    /// This is a version-addressed read: it returns the version that was asked for, not the head
    /// of that version's lineage.
    fn fetch_holon_internal(
        &self,
        _context: &Arc<TransactionContext>,
        holon_id: &HolonId,
    ) -> Result<Holon, HolonError> {
        let local_id = Self::ensure_id_is_local(holon_id)?;
        match get_holon(&local_id)? {
            Some(stored) => Ok(Holon::Saved(saved_holon_from_stored(stored))),
            // No holon_node fetched for the specified holon_id
            None => Err(HolonError::HolonNotFound(local_id.to_string())),
        }
    }

    fn fetch_related_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        source_id: &HolonId,
        relationship_name: &RelationshipName,
    ) -> Result<HolonCollection, HolonError> {
        let _read_cost =
            crate::read_cost::Scope::enter(crate::read_cost::Component::MembershipService);
        let local_id =
            if relationship_name == &CoreRelationshipTypeName::Owns.as_relationship_name() {
                Self::ownership_source(context, source_id)?
            } else {
                Self::ensure_id_is_local(source_id)?
            };

        let mut collection = HolonCollection::new_existing();

        // fetch the smartlinks for this relationship (if any)
        let smartlinks = expand_from_source(&local_id, relationship_name)?;

        for smartlink in smartlinks.into_iter().filter(is_membership_link) {
            let (canonical_key, holon_reference) =
                self.reference_from_smartlink(context, &smartlink)?;
            collection.add_reference_with_key(canonical_key.as_ref(), &holon_reference)?;
        }
        Ok(collection)
    }

    fn fetch_relationship_set_internal(
        &self,
        context: &Arc<TransactionContext>,
        source: &HolonId,
        names: &[RelationshipName],
    ) -> Result<Vec<(RelationshipName, HolonCollection)>, HolonError> {
        let _read_cost =
            crate::read_cost::Scope::enter(crate::read_cost::Component::MembershipService);
        let local = Self::ensure_id_is_local(source)?;
        let mut buckets =
            crate::persistence_layer::smartlink::expand_relationship_set(&local, names)?;
        if names.iter().any(|name| name == &CoreRelationshipTypeName::Owns.as_relationship_name()) {
            let root = Self::ownership_source(context, source)?;
            if root != local {
                for (name, bucket) in names.iter().zip(&mut buckets) {
                    if name == &CoreRelationshipTypeName::Owns.as_relationship_name() {
                        *bucket = expand_from_source(&root, name)?;
                    }
                }
            }
        }
        names
            .iter()
            .zip(buckets)
            .map(|(name, links)| {
                let mut collection = HolonCollection::new_existing();
                for link in links.into_iter().filter(is_membership_link) {
                    let (key, reference) = self.reference_from_smartlink(context, &link)?;
                    collection.add_reference_with_key(key.as_ref(), &reference)?;
                }
                Ok((name.clone(), collection))
            })
            .collect()
    }

    fn get_all_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
    ) -> Result<HolonCollection, HolonError> {
        let mut collection = HolonCollection::new_existing();
        let space = context.get_space_holon()?.ok_or_else(|| {
            HolonError::InvalidState("whole-space lookup requires a persisted HolonSpace".into())
        })?;
        let space_id = Self::ownership_source(context, &space.holon_id()?)?;
        let owns = CoreRelationshipTypeName::Owns.as_relationship_name();
        let mut lineage_roots = HashSet::new();
        for link in expand_from_source(&space_id, &owns)? {
            let HolonId::Local(target_id) = link.target_id else {
                return Err(HolonError::InvalidHolonReference(
                    "Owns SmartLink target must be local".to_string(),
                ));
            };
            if target_id != space_id {
                lineage_roots.insert(target_id);
            }
        }

        let traversal_key = MapString("<GetAllHolons>".to_string());
        let mut holon_ids = Vec::new();
        for lineage_root in lineage_roots {
            let structural_heads =
                self.get_lineage_heads(context, &traversal_key, &lineage_root, &lineage_root)?;
            let has_active_head = structural_heads
                .into_iter()
                .map(|head| has_visible_holon_delete(&head))
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .any(|deleted| deleted == Some(false));
            if has_active_head {
                holon_ids.push(lineage_root);
            }
        }
        holon_ids.sort_by(|left, right| left.0.cmp(&right.0));
        let mut holon_references = Vec::new();
        for id in holon_ids {
            holon_references.push(self.mint_smart_reference(context, HolonId::Local(id), None)?);
        }
        collection.add_references(holon_references)?;

        Ok(collection)
    }

    fn expand_smartlinks_from_source_internal(
        &self,
        _context: &Arc<TransactionContext>,
        source_id: &LocalId,
        relationship_name: &RelationshipName,
    ) -> Result<Vec<SmartLink>, HolonError> {
        expand_from_source(source_id, relationship_name)
    }

    fn expand_smartlinks_from_source_by_key_internal(
        &self,
        _context: &Arc<TransactionContext>,
        source_id: &LocalId,
        relationship_name: &RelationshipName,
        key_match: KeyMatch,
    ) -> Result<Vec<SmartLink>, HolonError> {
        expand_from_source_by_key(source_id, relationship_name, key_match)
    }

    fn get_saved_lineage_roots_by_key_internal(
        &self,
        context: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<Vec<LocalId>, HolonError> {
        self.get_lineage_roots_by_key(context, key)
    }

    fn get_saved_holon_by_key_internal(
        &self,
        context: &Arc<TransactionContext>,
        key: &MapString,
    ) -> Result<SmartReference, HolonError> {
        let heads = self.get_lineage_heads_by_key(context, key)?;
        if heads.is_empty() {
            return Err(HolonError::HolonNotFound(key.to_string()));
        }
        let [head] = heads.as_slice() else {
            let mut lineage_roots = heads
                .iter()
                .map(|head| {
                    get_holon(head)
                        .and_then(|stored| {
                            stored.ok_or_else(|| HolonError::HolonNotFound(head.to_string()))
                        })
                        .map(|stored| stored.version_metadata.lineage_root().into_local_id())
                })
                .collect::<Result<HashSet<_>, _>>()?
                .into_iter()
                .collect::<Vec<_>>();
            lineage_roots.sort_by(|left, right| left.0.cmp(&right.0));
            return Err(HolonError::MultipleLineageHeads {
                key: key.clone(),
                lineage_roots,
                head_ids: heads,
            });
        };

        Ok(SmartReference::new_from_id(context.space_read_handle(), HolonId::Local(head.clone())))
    }

    /// Execute a Holon import from a `HolonLoadSet`.
    /// Delegates to the `HolonLoaderController` and returns a transient `HolonLoadResponse`.
    fn load_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        set: TransientReference,
    ) -> Result<TransientReference, HolonError> {
        // Construct controller and delegate to load_set()
        let mut controller = HolonLoaderController::new();
        controller.load_set(context, set)
    }

    fn resolve_composition_internal(
        &self,
        context: &Arc<TransactionContext>,
        request: holons_core::dahn::composition::CompositionRequest,
    ) -> Result<HolonReference, HolonError> {
        holons_core::dahn::composition::resolve(context, request)?.into_projection(context)
    }

    fn load_theme_internal(
        &self,
        context: &Arc<TransactionContext>,
        theme: &HolonReference,
    ) -> Result<HolonReference, HolonError> {
        let _started = crate::performance::timestamp_micros();
        let loaded = holons_core::dances::loaded_theme::resolve_theme(theme.clone())?;
        let _resolved = crate::performance::timestamp_micros();
        #[cfg(any(
            feature = "commit-performance-profiling",
            feature = "descriptor-performance-profiling"
        ))]
        let bindings = loaded.data.bindings.len();
        let body = loaded.into_projection(context)?;
        let _finished = crate::performance::timestamp_micros();
        // Bounded diagnostics contain counts/timings, never token values or reference payloads.
        #[cfg(any(
            feature = "commit-performance-profiling",
            feature = "descriptor-performance-profiling"
        ))]
        tracing::info!(
            bindings,
            resolve_us = _started.zip(_resolved).map(|(a, b)| b.saturating_sub(a)),
            projection_us = _resolved.zip(_finished).map(|(a, b)| b.saturating_sub(a)),
            "LoadTheme guest projection"
        );
        Ok(body)
    }

    fn invoke_load_holons_internal(
        &self,
        context: &Arc<TransactionContext>,
        invocation: holons_core::dances::DanceInvocation,
    ) -> Result<holons_core::dances::DanceResponseReference, HolonError> {
        let HolonReference::Transient(request) = invocation.require_request()? else {
            return Err(HolonError::InvalidParameter("HolonLoadSet must be transient".into()));
        };
        let response = self.load_holons_internal(context, request)?;
        holons_core::dances::DanceResponseReference::new(response.into())
    }

    fn discover_local_holon_space_internal(
        &self,
        context: &Arc<TransactionContext>,
    ) -> Result<Option<HolonReference>, HolonError> {
        Ok(crate::persistence_layer::discover_local_holon_space_id()?.map(|id| {
            HolonReference::smart_from_id(context.space_read_handle(), HolonId::Local(id))
        }))
    }

    fn ensure_local_holon_space_internal(
        &self,
        context: &Arc<TransactionContext>,
    ) -> Result<HolonReference, HolonError> {
        self.ensure_local_holon_space(context)
    }
}

impl GuestHolonService {
    /// Completes the one exceptional infrastructure action permitted to the
    /// bootstrap transaction after normal two-pass Commit has succeeded.
    fn complete_core_schema_bootstrap(
        &self,
        context: &Arc<TransactionContext>,
        staged_references: &[StagedReference],
        commit_response: &TransientReference,
    ) -> Result<(), HolonError> {
        let status =
            match commit_response.property_value(CorePropertyTypeName::CommitRequestStatus)? {
                Some(BaseValue::StringValue(value)) => value.0,
                Some(other) => {
                    return Err(HolonError::CommitFailure(format!(
                        "Core Schema bootstrap commit returned a non-string status: {other:?}"
                    )));
                }
                None => String::new(),
            };
        if status != "Complete" {
            let message = if status == "Rejected" {
                let mut findings = Vec::new();
                for staged in staged_references {
                    let key = staged
                        .key()?
                        .map(|key| key.0)
                        .unwrap_or_else(|| staged.reference_id_string());
                    for finding in staged.validation_findings()? {
                        let dependency = matches!(
                            finding.kind,
                            core_types::CommitValidationViolationKind::UnresolvedLocalDependency
                        );
                        findings.push((
                            dependency,
                            format!("{key}: {:?}: {}", finding.kind, finding.message),
                        ));
                    }
                }
                let count = findings.len();
                findings.sort();
                let details = findings
                    .into_iter()
                    .take(20)
                    .map(|(_, text)| text)
                    .collect::<Vec<_>>()
                    .join("; ");
                format!("Core Schema bootstrap commit was rejected by semantic validation ({count} staged findings): {details}")
            } else {
                format!("Core Schema bootstrap commit did not complete (status: {status})")
            };
            return Err(HolonError::CommitFailure(message));
        }

        let space = staged_references
            .iter()
            .find(|reference| {
                reference.key().ok().flatten().is_some_and(|key| key.0 == CORE_SCHEMA_SPACE_KEY)
            })
            .ok_or_else(|| {
                HolonError::CommitFailure(
                    "Core Schema bootstrap did not stage MAP.CoreSchemaSpace".to_string(),
                )
            })?;
        let space_id = space.holon_id()?.local_id().clone();

        index_local_holon_space(&space_id)?;
        context.set_space_holon_id(HolonId::Local(space_id))?;
        Ok(())
    }
}

impl fmt::Debug for GuestHolonService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestHolonService").finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{CanonicalKey, SmartLinkId, HOLOCHAIN_ACTION_HASH_BYTES};

    fn local_id(seed: u8) -> LocalId {
        LocalId(vec![seed; HOLOCHAIN_ACTION_HASH_BYTES])
    }

    fn smartlink(canonical_key: &str, target_property_values: PropertyMap) -> SmartLink {
        SmartLink {
            smartlink_id: SmartLinkId(local_id(1)),
            source_id: local_id(2),
            target_id: HolonId::Local(local_id(3)),
            relationship_name: RelationshipName(MapString("Related".to_string())),
            canonical_key: CanonicalKey::new(canonical_key).expect("test canonical key is valid"),
            occurrence_id: None,
            relationship_property_values: PropertyMap::new(),
            target_property_values,
        }
    }

    #[test]
    fn owns_key_aliases_remain_discovery_metadata_without_duplicating_membership() {
        let mut link = smartlink("renamed", PropertyMap::new());
        link.relationship_name = CoreRelationshipTypeName::Owns.as_relationship_name();
        assert!(is_membership_link(&link));
        link.occurrence_id =
            Some(commit_functions::owns_key_index_occurrence_id(&"renamed".into()));
        assert!(!is_membership_link(&link));
        link.relationship_name = RelationshipName(MapString("Related".into()));
        assert!(is_membership_link(&link));
    }

    #[test]
    fn smartlink_reference_properties_adds_canonical_key_to_cached_properties() {
        let (key, properties) =
            smartlink_reference_properties(&smartlink("book-1", PropertyMap::new()));

        assert_eq!(key, Some(MapString("book-1".to_string())));
        assert_eq!(
            properties
                .expect("keyed SmartLink should produce cached properties")
                .get(&CorePropertyTypeName::Key.as_property_name()),
            Some(&BaseValue::StringValue(MapString("book-1".to_string())))
        );
    }

    #[test]
    fn smartlink_reference_properties_preserves_cached_target_properties() {
        let title_property = PropertyName(MapString("Title".to_string()));
        let mut target_properties = PropertyMap::new();
        target_properties.insert(
            title_property.clone(),
            BaseValue::StringValue(MapString("The Book".to_string())),
        );

        let (_, properties) =
            smartlink_reference_properties(&smartlink("book-1", target_properties));
        let properties = properties.expect("keyed SmartLink should produce cached properties");

        assert_eq!(
            properties.get(&title_property),
            Some(&BaseValue::StringValue(MapString("The Book".to_string())))
        );
        assert_eq!(
            properties.get(&CorePropertyTypeName::Key.as_property_name()),
            Some(&BaseValue::StringValue(MapString("book-1".to_string())))
        );
    }

    #[test]
    fn smartlink_reference_properties_keeps_keyless_smartlinks_keyless() {
        let (key, properties) = smartlink_reference_properties(&smartlink("", PropertyMap::new()));

        assert_eq!(key, None);
        assert_eq!(properties, None);
    }
}

#[cfg(test)]
mod lineage_evidence_tests {
    use super::*;
    use holons_core::core_shared_objects::space_manager::HolonSpaceManager;
    use holons_core::ServiceRoutingPolicy;

    #[test]
    fn saved_key_evidence_allows_absent_space_only_during_bootstrap() -> Result<(), HolonError> {
        let service = Arc::new(GuestHolonService::new());
        let space = HolonSpaceManager::new_with_managers(
            None,
            service.clone(),
            None,
            ServiceRoutingPolicy::BlockExternal,
        );
        let context = space.get_transaction_manager().open_public_transaction(space.clone())?;
        let key = MapString("unclaimed".into());
        assert!(matches!(
            context.lookup().get_saved_lineage_roots_by_key(&key),
            Err(HolonError::InvalidState(_))
        ));
        context.enable_bootstrap_provisioning();
        assert!(context.lookup().get_saved_lineage_roots_by_key(&key)?.is_empty());
        // Version-selecting lookup retains its independent not-found contract.
        assert!(matches!(
            context.lookup().get_saved_holon_by_key(&key),
            Err(HolonError::HolonNotFound(_))
        ));
        Ok(())
    }
}
