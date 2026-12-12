//! Storage-layer SmartLink persistence API (Storage SL1 Part 2, Issue #594; occurrence
//! semantics activated by Storage SL3).
//!
//! Descriptor-unaware read/write/delete over `LinkTypes::SmartLink`. Callers supply
//! fully-prepared inputs; this layer computes no canonical keys and selects no
//! target-property cache candidates. Descriptor-unawareness here is structural, not a
//! convention: no descriptor type is reachable from this module, so whether a relationship
//! may carry duplicates is necessarily decided upstream — see `DuplicatePolicy` in
//! `holons_core::reference_layer`, which is where `AllowsDuplicates` is actually enforced.
//!
//! A supplied `occurrence_id` is honored as part of insertion identity and round-tripped
//! verbatim. Generating one, defaulting it, and pairing it across the declared and inverse
//! directions all stay above storage.
//! It reuses the Tag v1 codec (`core_types::smartlink`) for all encode/decode/prefix work.

use core_types::{
    decode_smartlink, encode_smartlink_tag, smartlink_exact_key_prefix, smartlink_key_prefix,
    smartlink_relationship_prefix, CanonicalKey, DeleteSmartLinkOutcome, HolonError, HolonId,
    KeyMatch, PreparedSmartLink, PutSmartLinkOutcome, SmartLink, SmartLinkId,
};
use hdk::prelude::*;
use holons_guest_integrity::type_conversions::*;
use holons_integrity::LinkTypes;
use integrity_core_types::{LocalId, RelationshipName};
use pvl_validation::validate_smartlink_envelope;
use std::collections::{hash_map::Entry, HashMap, HashSet};

thread_local! {
    static READ_METRICS: std::cell::Cell<(u64, u64, u64)> = const { std::cell::Cell::new((0, 0, 0)) };
}

/// Request-thread counters: host calls, logical link queries, and returned links.
/// Read only by controlled guest profiling; no links/content are retained here.
pub(crate) fn relationship_read_metrics() -> (u64, u64, u64) {
    READ_METRICS.with(std::cell::Cell::get)
}

fn record_reads(queries: usize, links: usize) {
    READ_METRICS.with(|metrics| {
        let (calls, prior_queries, prior_links) = metrics.get();
        metrics.set((calls + 1, prior_queries + queries as u64, prior_links + links as u64));
    });
}

/// Exact version IDs published in the current Commit attempt.
pub(crate) trait PublishedVersions {
    fn contains(&self, id: &LocalId) -> bool;
}

/// Commit-local cache for SmartLink identity checks.
///
/// A write or membership check can skip expansion if either its source or its persisted local
/// target is an exact ID published by this commit attempt. Identity includes both endpoints, and
/// publication and link writes happen in one zome call, so only this attempt can have written a
/// matching link. A new successor leaves its existing lineage root unchanged, so the cache checks
/// the physical target ID selected by the binding.
///
/// A skipped expansion also skips decode errors from unrelated malformed rows in the bucket.
/// Required expansions remain fail-closed. The cache is discarded when this commit returns.
pub(crate) struct SmartLinkWriteContext<'a> {
    published_versions: &'a dyn PublishedVersions,
    buckets: HashMap<SmartLinkBucketKey, SmartLinkBucket>,
}

#[derive(PartialEq, Eq, Hash)]
struct SmartLinkBucketKey {
    source_id: LocalId,
    relationship_name: RelationshipName,
}

impl SmartLinkBucketKey {
    fn new(source: &LocalId, name: &RelationshipName) -> Self {
        Self { source_id: source.clone(), relationship_name: name.clone() }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct SmartLinkIdentity {
    source_id: LocalId,
    target_id: HolonId,
    relationship_name: RelationshipName,
    occurrence_id: Option<core_types::OccurrenceId>,
}

impl SmartLinkIdentity {
    fn from_prepared(prepared: &PreparedSmartLink) -> Self {
        Self {
            source_id: prepared.source_id.clone(),
            target_id: prepared.target_id.clone(),
            relationship_name: prepared.relationship_name.clone(),
            occurrence_id: prepared.occurrence_id,
        }
    }

    fn from_smartlink(smartlink: &SmartLink) -> Self {
        Self {
            source_id: smartlink.source_id.clone(),
            target_id: smartlink.target_id.clone(),
            relationship_name: smartlink.relationship_name.clone(),
            occurrence_id: smartlink.occurrence_id,
        }
    }
}

/// The fields relevant to identity conflict decisions. Optional target-property cache values are
/// deliberately omitted because they do not participate in idempotency.
struct CachedSmartLink {
    smartlink_id: SmartLinkId,
    canonical_key: CanonicalKey,
    relationship_property_values: integrity_core_types::PropertyMap,
}

impl CachedSmartLink {
    fn from_smartlink(smartlink: SmartLink) -> Self {
        Self {
            smartlink_id: smartlink.smartlink_id,
            canonical_key: smartlink.canonical_key,
            relationship_property_values: smartlink.relationship_property_values,
        }
    }

    fn from_inserted(prepared: &PreparedSmartLink, smartlink_id: SmartLinkId) -> Self {
        Self {
            smartlink_id,
            canonical_key: prepared.canonical_key.clone(),
            relationship_property_values: prepared.relationship_property_values.clone(),
        }
    }

    fn outcome_for(&self, prepared: &PreparedSmartLink) -> PutSmartLinkOutcome {
        if self.canonical_key == prepared.canonical_key
            && self.relationship_property_values == prepared.relationship_property_values
        {
            PutSmartLinkOutcome::AlreadyPresent(self.smartlink_id.clone())
        } else {
            PutSmartLinkOutcome::Conflict(self.smartlink_id.clone())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BucketState {
    WriteOnly,
    Loaded,
    Invalidated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BucketAccess {
    Expanded { identity_count: usize },
    SkippedFirstExpansion,
    Reused,
}

struct SmartLinkBucket {
    state: BucketState,
    identities: HashMap<SmartLinkIdentity, CachedSmartLink>,
    keyed_targets: HashSet<(HolonId, CanonicalKey)>,
}

impl SmartLinkBucket {
    fn empty(state: BucketState) -> Self {
        Self { state, identities: HashMap::new(), keyed_targets: HashSet::new() }
    }

    fn from_expansion(smartlinks: Vec<SmartLink>) -> Self {
        let mut bucket = Self::empty(BucketState::Loaded);
        for smartlink in smartlinks {
            bucket.insert(
                SmartLinkIdentity::from_smartlink(&smartlink),
                CachedSmartLink::from_smartlink(smartlink),
            );
        }
        bucket
    }

    fn insert(&mut self, identity: SmartLinkIdentity, candidate: CachedSmartLink) {
        // Historical keys can appear on rows that lose the lowest-ID identity comparison.
        self.keyed_targets.insert((identity.target_id.clone(), candidate.canonical_key.clone()));
        match self.identities.get(&identity) {
            Some(existing) if existing.smartlink_id.0 .0 <= candidate.smartlink_id.0 .0 => {}
            _ => {
                self.identities.insert(identity, candidate);
            }
        }
    }
}

impl<'a> SmartLinkWriteContext<'a> {
    pub(crate) fn new(published_versions: &'a dyn PublishedVersions) -> Self {
        Self { published_versions, buckets: HashMap::new() }
    }

    /// Discards a bucket changed by deletion before subsequent insertion checks.
    pub(crate) fn invalidate(&mut self, source: &LocalId, name: &RelationshipName) {
        self.buckets.insert(
            SmartLinkBucketKey::new(source, name),
            SmartLinkBucket::empty(BucketState::Invalidated),
        );
    }

    /// Checks membership independent of the link's key or relationship properties.
    pub(crate) fn contains_occurrence_free_member(
        &mut self,
        source: &LocalId,
        name: &RelationshipName,
        target: &HolonId,
        expand: impl FnOnce() -> Result<Vec<SmartLink>, HolonError>,
    ) -> Result<(bool, BucketAccess), HolonError> {
        let (bucket, access) = self.bucket_for_write(source, name, target, expand)?;
        let identity = SmartLinkIdentity {
            source_id: source.clone(),
            target_id: target.clone(),
            relationship_name: name.clone(),
            occurrence_id: None,
        };
        Ok((bucket.identities.contains_key(&identity), access))
    }

    /// Reports key presence when the bucket can answer without a storage lookup.
    pub(crate) fn known_link_with_key(
        &self,
        source: &LocalId,
        name: &RelationshipName,
        target: &HolonId,
        key: &CanonicalKey,
    ) -> Option<bool> {
        match self.buckets.get(&SmartLinkBucketKey::new(source, name)) {
            Some(bucket)
                if bucket.state == BucketState::Loaded
                    || (bucket.state == BucketState::WriteOnly
                        && self.has_new_endpoint(source, target)) =>
            {
                Some(bucket.keyed_targets.contains(&(target.clone(), key.clone())))
            }
            None if self.has_new_endpoint(source, target) => Some(false),
            _ => None,
        }
    }

    fn has_new_endpoint(&self, source: &LocalId, target: &HolonId) -> bool {
        self.published_versions.contains(source)
            || matches!(target, HolonId::Local(id) if self.published_versions.contains(id))
    }

    fn bucket_for_write(
        &mut self,
        source: &LocalId,
        name: &RelationshipName,
        target: &HolonId,
        expand: impl FnOnce() -> Result<Vec<SmartLink>, HolonError>,
    ) -> Result<(&mut SmartLinkBucket, BucketAccess), HolonError> {
        let has_new_endpoint = self.has_new_endpoint(source, target);

        match self.buckets.entry(SmartLinkBucketKey::new(source, name)) {
            Entry::Occupied(entry)
                if entry.get().state == BucketState::Loaded
                    || (entry.get().state == BucketState::WriteOnly && has_new_endpoint) =>
            {
                Ok((entry.into_mut(), BucketAccess::Reused))
            }
            Entry::Vacant(entry) if has_new_endpoint => Ok((
                entry.insert(SmartLinkBucket::empty(BucketState::WriteOnly)),
                BucketAccess::SkippedFirstExpansion,
            )),
            entry => {
                // Expand before changing the cached state so errors leave invalidation intact.
                let mut loaded = SmartLinkBucket::from_expansion(expand()?);
                let access = BucketAccess::Expanded { identity_count: loaded.identities.len() };
                let bucket = match entry {
                    Entry::Occupied(mut entry) => {
                        let previous = entry.get_mut();
                        // Only a write-only bucket can contribute rows here, one per identity.
                        for (identity, link) in previous.identities.drain() {
                            loaded.insert(identity, link);
                        }
                        *previous = loaded;
                        entry.into_mut()
                    }
                    Entry::Vacant(entry) => entry.insert(loaded),
                };
                Ok((bucket, access))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Read: expansion
// ---------------------------------------------------------------------------

/// Returns every live SmartLink from `source_id`, across all relationships.
///
/// Results are unordered, unhydrated, and each preserves its physical `SmartLinkId`.
/// If any matching live link is malformed, the whole expansion fails with
/// `HolonError::InvalidWireFormat` naming the offending `SmartLinkId`.
pub fn expand_all_from_source(source_id: &LocalId) -> Result<Vec<SmartLink>, HolonError> {
    let base = try_action_hash_from_local_id(source_id)?;
    let query =
        LinkQuery::try_new(base, LinkTypes::SmartLink).map_err(holon_error_from_wasm_error)?;
    decode_query(source_id, query)
}

/// Returns live SmartLinks from `source_id` filtered to a single relationship.
pub fn expand_from_source(
    source_id: &LocalId,
    relationship_name: &RelationshipName,
) -> Result<Vec<SmartLink>, HolonError> {
    let prefix = LinkTag(smartlink_relationship_prefix(relationship_name).map_err(tag_error)?);
    let base = try_action_hash_from_local_id(source_id)?;
    let query = LinkQuery::try_new(base, LinkTypes::SmartLink)
        .map_err(holon_error_from_wasm_error)?
        .tag_prefix(prefix);
    decode_query(source_id, query)
}

/// Consolidates explicit multi-relationship demand when a cardinality probe shows a
/// small source bucket. Sparse/high-fanout sources retain exact-prefix reads. A count
/// is an optimization hint, never evidence of completeness or a synchronized snapshot.
pub fn expand_relationship_set(
    source_id: &LocalId,
    names: &[RelationshipName],
) -> Result<Vec<Vec<SmartLink>>, HolonError> {
    expand_relationship_set_with_strategy(source_id, names, RelationshipRetrievalStrategy::Adaptive)
}

/// Storage retrieval choices shared with the isolated performance probe.
#[allow(dead_code)]
#[derive(Clone, Copy)]
pub(crate) enum RelationshipRetrievalStrategy {
    Adaptive,
    BatchedPrefixes,
    Consolidated,
    SeparatePrefixes,
}

pub(crate) fn expand_relationship_set_with_strategy(
    source_id: &LocalId,
    names: &[RelationshipName],
    strategy: RelationshipRetrievalStrategy,
) -> Result<Vec<Vec<SmartLink>>, HolonError> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    if matches!(strategy, RelationshipRetrievalStrategy::SeparatePrefixes) {
        return names.iter().map(|name| expand_from_source(source_id, name)).collect();
    }
    let base = try_action_hash_from_local_id(source_id)?;
    let prefixes = names
        .iter()
        .map(|name| smartlink_relationship_prefix(name).map_err(tag_error))
        .collect::<Result<Vec<_>, _>>()?;
    if matches!(strategy, RelationshipRetrievalStrategy::Consolidated) {
        let query = LinkQuery::try_new(base.clone(), LinkTypes::SmartLink)
            .map_err(holon_error_from_wasm_error)?;
        let links = {
            let _cost = crate::read_cost::Scope::enter(crate::read_cost::Component::LinkSingleScan);
            get_links(query, GetStrategy::default()).map_err(holon_error_from_wasm_error)?
        };
        record_reads(1, links.len());
        return partition_requested_links(source_id, &prefixes, links);
    }
    if matches!(strategy, RelationshipRetrievalStrategy::Adaptive) && names.len() >= 4 {
        let query = LinkQuery::try_new(base.clone(), LinkTypes::SmartLink)
            .map_err(holon_error_from_wasm_error)?;
        record_reads(1, 0);
        // A failed optional probe falls back to the requested narrow reads, so unrelated
        // source state cannot introduce a new failure into the caller's requested set.
        let source_count = {
            let _cost = crate::read_cost::Scope::enter(crate::read_cost::Component::LinkCountProbe);
            count_links(query.clone()).ok()
        };
        if use_consolidated_read(names.len(), source_count) {
            let links = {
                let _cost =
                    crate::read_cost::Scope::enter(crate::read_cost::Component::LinkSingleScan);
                get_links(query, GetStrategy::default()).map_err(holon_error_from_wasm_error)?
            };
            record_reads(1, links.len());
            return partition_requested_links(source_id, &prefixes, links);
        }
    }
    let inputs = names
        .iter()
        .map(|name| {
            let prefix = smartlink_relationship_prefix(name).map_err(tag_error)?;
            let query = LinkQuery::try_new(base.clone(), LinkTypes::SmartLink)
                .map_err(holon_error_from_wasm_error)?
                .tag_prefix(LinkTag(prefix));
            Ok(GetLinksInput::from_query(query, GetStrategy::default()))
        })
        .collect::<Result<Vec<_>, HolonError>>()?;
    let results = {
        let _cost = crate::read_cost::Scope::enter(crate::read_cost::Component::LinkBatchedPrefix);
        hdk::hdk::HDK.with(|h| h.borrow().get_links(inputs)).map_err(holon_error_from_wasm_error)?
    };
    record_reads(names.len(), results.iter().map(Vec::len).sum());
    if results.len() != names.len() {
        return Err(HolonError::InvalidState("Incomplete batched SmartLink response".into()));
    }
    let _decode_cost = crate::read_cost::Scope::enter(crate::read_cost::Component::LinkDecode);
    results
        .into_iter()
        .map(|links| {
            links.into_iter().map(|link| decode_link_to_smartlink(source_id, link)).collect()
        })
        .collect()
}

/// Avoid broad retrieval for sparse demand, large source buckets, or failed probes.
fn use_consolidated_read(requested: usize, source_count: Option<usize>) -> bool {
    requested >= 4 && source_count.is_some_and(|count| count <= 128)
}

/// Prefix filtering precedes full decoding: even a malformed unrelated target/tag
/// must have the same invisibility it has under an exact-prefix backend query.
fn partition_requested_links(
    source_id: &LocalId,
    prefixes: &[Vec<u8>],
    links: Vec<Link>,
) -> Result<Vec<Vec<SmartLink>>, HolonError> {
    let _decode_cost = crate::read_cost::Scope::enter(crate::read_cost::Component::LinkDecode);
    let mut buckets = vec![Vec::new(); prefixes.len()];
    for link in links {
        let matching: Vec<_> = prefixes
            .iter()
            .enumerate()
            .filter_map(|(index, prefix)| link.tag.0.starts_with(prefix).then_some(index))
            .collect();
        if matching.is_empty() {
            continue;
        }
        let decoded = decode_link_to_smartlink(source_id, link)?;
        for index in matching {
            buckets[index].push(decoded.clone());
        }
    }
    Ok(buckets)
}

/// Returns live SmartLinks from `source_id` for a relationship, filtered by canonical
/// key: exact match, or a non-empty starts-with prefix.
///
/// `StartsWith("")` is rejected with `HolonError::InvalidParameter` — an empty prefix
/// would match every key and is never a meaningful key query.
pub fn expand_from_source_by_key(
    source_id: &LocalId,
    relationship_name: &RelationshipName,
    key_match: KeyMatch,
) -> Result<Vec<SmartLink>, HolonError> {
    let prefix_bytes = match &key_match {
        KeyMatch::Exact(key) => {
            smartlink_exact_key_prefix(relationship_name, key).map_err(tag_error)?
        }
        KeyMatch::StartsWith(prefix) => {
            if prefix.as_str().is_empty() {
                return Err(HolonError::InvalidParameter(
                    "expand_from_source_by_key: StartsWith(\"\") is not a valid key prefix"
                        .to_string(),
                ));
            }
            smartlink_key_prefix(relationship_name, prefix).map_err(tag_error)?
        }
    };
    let base = try_action_hash_from_local_id(source_id)?;
    let query = LinkQuery::try_new(base, LinkTypes::SmartLink)
        .map_err(holon_error_from_wasm_error)?
        .tag_prefix(LinkTag(prefix_bytes));
    decode_query(source_id, query)
}

// ---------------------------------------------------------------------------
// Write: idempotent insert with conflict detection
// ---------------------------------------------------------------------------

/// Idempotently persists `prepared`, detecting semantic conflicts.
///
/// Intrinsically invalid input is rejected by PVL preflight before any DHT read, so the
/// outcomes below apply only to input that already passed validation. Preflight therefore
/// outranks lookup failures, malformed stored candidates, `AlreadyPresent`, and `Conflict`.
///
/// Insertion identity is `source + target + relationship + occurrence`. The decision
/// compares decoded candidate fields (never raw tag bytes):
/// - no live link shares the identity            -> create link, `Inserted`
/// - identity + canonical key + rel props match  -> `AlreadyPresent` (target cache ignored)
/// - identity matches but key or rel props differ -> `Conflict` (no write)
///
/// Never creates a second live link with an identity that already exists.
pub fn put_smartlink(prepared: PreparedSmartLink) -> Result<PutSmartLinkOutcome, HolonError> {
    // Deliberately ahead of identity resolution; see the precedence note above.
    let validated_tag = prepare_validated_smartlink_tag(&prepared)?;

    // Candidates are filtered by relationship only — key is not part of identity, so
    // filtering by key would hide conflicts on a differing key.
    let candidates = expand_from_source(&prepared.source_id, &prepared.relationship_name)?;

    // Among identity matches, choose the lowest SmartLinkId for replay-stable behavior
    // independent of DHT query ordering.
    let identity_match = candidates
        .iter()
        .filter(|c| c.same_identity(&prepared))
        .min_by(|a, b| a.smartlink_id.0 .0.cmp(&b.smartlink_id.0 .0));

    if let Some(existing) = identity_match {
        if existing.is_already_present(&prepared) {
            return Ok(PutSmartLinkOutcome::AlreadyPresent(existing.smartlink_id.clone()));
        }
        return Ok(PutSmartLinkOutcome::Conflict(existing.smartlink_id.clone()));
    }

    Ok(PutSmartLinkOutcome::Inserted(create_prepared_smartlink(&prepared, validated_tag)?))
}

/// Commit-only variant of [`put_smartlink`] that checks identities through the write context.
///
/// The public storage API retains its complete standalone read/check/create behavior. Commit
/// orchestration owns this bounded optimization context and supplies it only while persisting its
/// relationship plan.
pub(crate) fn put_smartlink_cached(
    context: &mut SmartLinkWriteContext<'_>,
    prepared: PreparedSmartLink,
) -> Result<CachedPutSmartLinkOutcome, HolonError> {
    put_smartlink_cached_with(
        context,
        &prepared,
        || expand_from_source(&prepared.source_id, &prepared.relationship_name),
        create_prepared_smartlink,
    )
}

fn put_smartlink_cached_with(
    context: &mut SmartLinkWriteContext<'_>,
    prepared: &PreparedSmartLink,
    expand: impl FnOnce() -> Result<Vec<SmartLink>, HolonError>,
    create: impl FnOnce(&PreparedSmartLink, Vec<u8>) -> Result<SmartLinkId, HolonError>,
) -> Result<CachedPutSmartLinkOutcome, HolonError> {
    // Preserve standalone preflight precedence even when a matching identity is already cached.
    let validated_tag = prepare_validated_smartlink_tag(prepared)?;
    let identity = SmartLinkIdentity::from_prepared(prepared);
    let expansion_started_at = crate::performance::timestamp_micros();
    let (bucket, bucket_access) = context.bucket_for_write(
        &prepared.source_id,
        &prepared.relationship_name,
        &prepared.target_id,
        expand,
    )?;
    let expansion_micros = matches!(bucket_access, BucketAccess::Expanded { .. }).then(|| {
        expansion_started_at
            .and_then(|started_at| {
                crate::performance::timestamp_micros()
                    .map(|completed_at| completed_at.saturating_sub(started_at))
            })
            .unwrap_or_default()
    });
    if let Some(existing) = bucket.identities.get(&identity) {
        return Ok(CachedPutSmartLinkOutcome {
            outcome: existing.outcome_for(prepared),
            bucket_access,
            expansion_micros,
            action_create_micros: None,
        });
    }

    let action_create_started_at = crate::performance::timestamp_micros();
    let smartlink_id = create(prepared, validated_tag)?;
    bucket.insert(identity, CachedSmartLink::from_inserted(prepared, smartlink_id.clone()));
    let action_create_micros = action_create_started_at.and_then(|started_at| {
        crate::performance::timestamp_micros()
            .map(|completed_at| completed_at.saturating_sub(started_at))
    });
    Ok(CachedPutSmartLinkOutcome {
        outcome: PutSmartLinkOutcome::Inserted(smartlink_id),
        bucket_access,
        expansion_micros,
        action_create_micros,
    })
}

/// Per-call timing and cache information for commit's bounded SmartLink write context.
///
/// This remains crate-private because the public storage API deliberately exposes only its
/// semantic insertion outcome. Commit uses it to attribute bootstrap work without changing
/// storage behavior or publishing a second write surface.
pub(crate) struct CachedPutSmartLinkOutcome {
    pub(crate) outcome: PutSmartLinkOutcome,
    pub(crate) bucket_access: BucketAccess,
    pub(crate) expansion_micros: Option<i64>,
    pub(crate) action_create_micros: Option<i64>,
}

// ---------------------------------------------------------------------------
// Delete: exact, idempotent
// ---------------------------------------------------------------------------

/// Deletes exactly the physical link named by `smartlink_id`, idempotently.
///
/// HDK `delete_link` is not self-reporting (a repeat delete just commits another
/// `DeleteLink`), and a `CreateLink` action's record details do **not** track its
/// `DeleteLink`s. Liveness is therefore established by reading the create-link
/// action to recover its base, then checking whether the link still appears among
/// that base's live links (`get_links` excludes deleted links). Deleting one id
/// never affects sibling live links.
pub fn delete_smartlink(smartlink_id: &SmartLinkId) -> Result<DeleteSmartLinkOutcome, HolonError> {
    let create_hash = try_action_hash_from_local_id(&smartlink_id.0)?;

    // Recover the base address from the create-link action (needed to test liveness).
    let Some(record) =
        get(create_hash.clone(), GetOptions::default()).map_err(holon_error_from_wasm_error)?
    else {
        return Ok(DeleteSmartLinkOutcome::AlreadyAbsent);
    };
    let base_address = match &record.action().data {
        ActionData::CreateLink(create_link) => create_link.base_address.clone(),
        _ => {
            return Err(HolonError::InvalidParameter(format!(
                "SmartLinkId {:?} does not reference a create-link action",
                smartlink_id
            )));
        }
    };

    // A link is live iff it still appears in its base's live links.
    let query = LinkQuery::try_new(base_address, LinkTypes::SmartLink)
        .map_err(holon_error_from_wasm_error)?;
    let links = {
        let _cost = crate::read_cost::Scope::enter(crate::read_cost::Component::LinkPrefix);
        get_links(query, GetStrategy::default()).map_err(holon_error_from_wasm_error)?
    };
    record_reads(1, links.len());
    let live = links.iter().any(|link| link.create_link_hash == create_hash);
    if !live {
        return Ok(DeleteSmartLinkOutcome::AlreadyAbsent);
    }

    delete_link(create_hash, GetOptions::default()).map_err(holon_error_from_wasm_error)?;
    Ok(DeleteSmartLinkOutcome::Deleted)
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

/// Encodes and validates the exact Tag v1 bytes intended for `create_link`.
///
/// Coordinator preflight applies the shared pure PVL rules to canonical typed input. Integrity
/// still validates arbitrary peer bytes and Holochain operation facts, so passing this check does
/// not guarantee conductor acceptance. Unlike typed entry authoring, `create_link` accepts the
/// already encoded tag; returning the validated bytes ensures there is no re-encoding seam where
/// the submitted representation could drift.
///
/// Codec-only writer failures remain storage errors because they have no peer-visible PVL
/// equivalent. PVL validation begins only after the canonical storage encoder succeeds.
fn prepare_validated_smartlink_tag(prepared: &PreparedSmartLink) -> Result<Vec<u8>, HolonError> {
    let encoded = encode_smartlink_tag(&prepared.to_tag_input()).map_err(tag_error)?;

    validate_smartlink_envelope(&prepared.source_id, prepared.target_id.local_id(), &encoded)
        .map_err(HolonError::PvlViolation)?;

    Ok(encoded)
}

fn create_prepared_smartlink(
    prepared: &PreparedSmartLink,
    validated_tag: Vec<u8>,
) -> Result<SmartLinkId, HolonError> {
    let source_hash = try_action_hash_from_local_id(&prepared.source_id)?;
    let target_hash = try_action_hash_from_local_id(prepared.target_id.local_id())?;
    crate::commit_audit::smartlink_create();
    let create_hash =
        create_link(source_hash, target_hash, LinkTypes::SmartLink, LinkTag(validated_tag))
            .map_err(holon_error_from_wasm_error)?;
    Ok(SmartLinkId(local_id_from_action_hash(create_hash)))
}

/// Runs a prepared `LinkQuery` and decodes every live match into a `SmartLink`.
fn decode_query(source_id: &LocalId, query: LinkQuery) -> Result<Vec<SmartLink>, HolonError> {
    let links = query_links(query)?;
    decode_links(source_id, links)
}

fn query_links(query: LinkQuery) -> Result<Vec<Link>, HolonError> {
    let _cost = crate::read_cost::Scope::enter(crate::read_cost::Component::LinkPrefix);
    let links = get_links(query, GetStrategy::default()).map_err(holon_error_from_wasm_error)?;
    record_reads(1, links.len());
    Ok(links)
}

/// A mixed-author bucket cannot be assessed atomically by this source chain.
pub(crate) fn local_removal_bucket(
    source_id: &LocalId,
    name: &RelationshipName,
    author: &AgentPubKey,
) -> Result<Option<Vec<SmartLink>>, HolonError> {
    let prefix = LinkTag(smartlink_relationship_prefix(name).map_err(tag_error)?);
    let base = try_action_hash_from_local_id(source_id)?;
    let query = LinkQuery::try_new(base, LinkTypes::SmartLink)
        .map_err(holon_error_from_wasm_error)?
        .tag_prefix(prefix);
    let links = query_links(query)?;
    if links.iter().any(|link| &link.author != author) {
        return Ok(None);
    }
    decode_links(source_id, links).map(Some)
}

fn decode_links(source_id: &LocalId, links: Vec<Link>) -> Result<Vec<SmartLink>, HolonError> {
    let _decode_cost = crate::read_cost::Scope::enter(crate::read_cost::Component::LinkDecode);
    let mut out = Vec::with_capacity(links.len());
    for link in links {
        out.push(decode_link_to_smartlink(source_id, link)?);
    }
    Ok(out)
}

/// Decodes one Holochain `Link` into a storage `SmartLink`, preserving its physical id.
///
/// The tag decode (and its malformed → `InvalidWireFormat`-naming-the-id mapping) lives in
/// `core_types::decode_smartlink`; here we only extract the physical id and endpoints from the
/// `Link` and delegate.
fn decode_link_to_smartlink(source_id: &LocalId, link: Link) -> Result<SmartLink, HolonError> {
    let smartlink_id = SmartLinkId(local_id_from_action_hash(link.create_link_hash));
    let target = link
        .target
        .into_action_hash()
        .ok_or_else(|| malformed_link_error(&smartlink_id, "link target is not an action hash"))?;
    decode_smartlink(
        smartlink_id,
        source_id.clone(),
        local_id_from_action_hash(target),
        &link.tag.into_inner(),
    )
}

fn malformed_link_error(id: &SmartLinkId, error: impl std::fmt::Display) -> HolonError {
    HolonError::InvalidWireFormat {
        wire_type: "SmartLinkTagV1".to_string(),
        reason: format!("malformed SmartLink {:?}: {}", id, error),
    }
}

fn tag_error(error: impl std::fmt::Display) -> HolonError {
    HolonError::InvalidWireFormat {
        wire_type: "SmartLinkTagV1".to_string(),
        reason: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base_types::MapString;
    use core_types::{PropertyMap, HOLOCHAIN_ACTION_HASH_BYTES};
    use integrity_core_types::PvlViolation;

    impl PublishedVersions for HashSet<LocalId> {
        fn contains(&self, id: &LocalId) -> bool {
            HashSet::contains(self, id)
        }
    }

    fn local_id(seed: u8) -> LocalId {
        LocalId(vec![seed; HOLOCHAIN_ACTION_HASH_BYTES])
    }

    fn prepared(relationship_name: impl Into<String>) -> PreparedSmartLink {
        PreparedSmartLink {
            source_id: local_id(1),
            target_id: HolonId::Local(local_id(2)),
            relationship_name: RelationshipName(MapString(relationship_name.into())),
            canonical_key: CanonicalKey::new("").unwrap(),
            occurrence_id: None,
            relationship_property_values: PropertyMap::new(),
            target_property_cache_candidates: Vec::new(),
        }
    }

    fn decoded_smartlink(id_seed: u8, canonical_key: &str) -> SmartLink {
        SmartLink {
            smartlink_id: SmartLinkId(local_id(id_seed)),
            source_id: local_id(1),
            target_id: HolonId::Local(local_id(2)),
            relationship_name: RelationshipName(MapString("Related".to_string())),
            canonical_key: CanonicalKey::new(canonical_key).unwrap(),
            occurrence_id: None,
            relationship_property_values: PropertyMap::new(),
            target_property_values: PropertyMap::new(),
        }
    }

    #[test]
    fn sparse_and_high_fanout_requests_keep_narrow_selection() {
        assert!(!use_consolidated_read(1, Some(10)));
        assert!(!use_consolidated_read(9, Some(10_000)));
        assert!(!use_consolidated_read(9, None));
        assert!(use_consolidated_read(9, Some(10)));
    }

    fn raw_link(tag: Vec<u8>) -> Link {
        Link {
            author: AgentPubKey::from_raw_36(vec![0; 36]),
            base: ActionHash::from_raw_36(vec![1; 36]).into(),
            target: ActionHash::from_raw_36(vec![2; 36]).into(),
            timestamp: Timestamp::from_micros(0),
            zome_index: ZomeIndex(0),
            link_type: LinkType(0),
            tag: LinkTag(tag),
            create_link_hash: ActionHash::from_raw_36(vec![3; 36]),
        }
    }

    #[test]
    fn consolidated_reads_ignore_unrelated_malformed_links_and_retain_empty_buckets() {
        let name = RelationshipName("Requested".into());
        let prefix = smartlink_relationship_prefix(&name).unwrap();
        let unrelated =
            smartlink_relationship_prefix(&RelationshipName("Unrelated".into())).unwrap();
        // The prefix alone is a malformed tag. It must never be decoded for another name.
        let links = (0..1000).map(|_| raw_link(unrelated.clone())).collect();
        let result = partition_requested_links(&local_id(1), &[prefix], links).unwrap();
        assert_eq!(result.len(), 1);
        assert!(result[0].is_empty());
    }

    #[test]
    fn consolidated_reads_reject_malformed_matching_links() {
        let prefix = smartlink_relationship_prefix(&RelationshipName("Requested".into())).unwrap();
        let error =
            partition_requested_links(&local_id(1), &[prefix.clone()], vec![raw_link(prefix)])
                .unwrap_err();
        assert!(matches!(error, HolonError::InvalidWireFormat { .. }));
    }

    #[test]
    fn consolidated_reads_preserve_requested_members_and_known_empty_sets() {
        let input = prepared("Requested");
        let tag = encode_smartlink_tag(&input.to_tag_input()).unwrap();
        let prefixes = ["Requested", "Empty"]
            .map(|name| smartlink_relationship_prefix(&RelationshipName(name.into())).unwrap());
        let buckets =
            partition_requested_links(&local_id(1), &prefixes, vec![raw_link(tag)]).unwrap();
        assert_eq!(buckets[0].len(), 1);
        assert_eq!(buckets[0][0].relationship_name, input.relationship_name);
        assert!(buckets[1].is_empty());
    }

    #[test]
    fn prepared_tag_maps_structural_failure_to_the_stable_pvl_error() {
        // An empty relationship name is encodable Tag v1 data, which proves this failure comes
        // from shared PVL validation rather than from the storage encoder.
        let error = prepare_validated_smartlink_tag(&prepared("")).unwrap_err();

        assert_eq!(error, HolonError::PvlViolation(PvlViolation::EmptyRelationshipName));
        assert_eq!(error.to_string(), "MAP-PVL-2101: relationship name is empty");
    }

    #[test]
    fn prepared_tag_keeps_packing_failure_as_a_storage_error() {
        let error = prepare_validated_smartlink_tag(&prepared("r".repeat(600))).unwrap_err();

        match error {
            HolonError::InvalidWireFormat { wire_type, reason } => {
                assert_eq!(wire_type, "SmartLinkTagV1");
                assert!(
                    reason.contains("mandatory SmartLink content")
                        && reason.contains("packing budget"),
                    "unexpected packing error: {reason}"
                );
            }
            other => panic!("packing failure must remain a storage error, got {other:?}"),
        }
    }

    #[test]
    fn a_new_source_skips_the_first_expansion_and_reuses_the_written_identity() {
        assert_new_endpoint_skips_expansion(local_id(1));
    }

    #[test]
    fn a_new_target_skips_the_first_expansion_and_reuses_the_written_identity() {
        assert_new_endpoint_skips_expansion(local_id(2));
    }

    fn assert_new_endpoint_skips_expansion(new_endpoint: LocalId) {
        let prepared = prepared("Related");
        let publications = HashSet::from([new_endpoint]);
        let mut context = SmartLinkWriteContext::new(&publications);
        let no_expansion = || panic!("a new endpoint needs no storage expansion");

        let write = put_smartlink_cached_with(&mut context, &prepared, no_expansion, |_, _| {
            Ok(SmartLinkId(local_id(7)))
        })
        .unwrap();
        assert_eq!(write.bucket_access, BucketAccess::SkippedFirstExpansion);
        assert_eq!(write.outcome, PutSmartLinkOutcome::Inserted(SmartLinkId(local_id(7))));

        let repeat = put_smartlink_cached_with(&mut context, &prepared, no_expansion, |_, _| {
            panic!("the written identity should suppress a repeat create")
        })
        .unwrap();
        assert_eq!(repeat.bucket_access, BucketAccess::Reused);
        assert_eq!(repeat.outcome, PutSmartLinkOutcome::AlreadyPresent(SmartLinkId(local_id(7))));
    }

    #[test]
    fn existing_endpoints_expand_once_and_check_the_lowest_identity_match() {
        let prepared = prepared("Related");
        let publications = HashSet::new();
        let mut context = SmartLinkWriteContext::new(&publications);
        let no_create = |_: &PreparedSmartLink, _: Vec<u8>| panic!("the identity already exists");

        // The lower ID determines the conflict even when the other row matches the key.
        let first = put_smartlink_cached_with(
            &mut context,
            &prepared,
            || Ok(vec![decoded_smartlink(9, ""), decoded_smartlink(3, "stored-key")]),
            no_create,
        )
        .unwrap();
        assert_eq!(first.bucket_access, BucketAccess::Expanded { identity_count: 1 });
        assert_eq!(first.outcome, PutSmartLinkOutcome::Conflict(SmartLinkId(local_id(3))));

        let repeat = put_smartlink_cached_with(
            &mut context,
            &prepared,
            || panic!("a loaded bucket needs no further expansion"),
            no_create,
        )
        .unwrap();
        assert_eq!(repeat.bucket_access, BucketAccess::Reused);
        assert_eq!(repeat.outcome, first.outcome);
    }

    #[test]
    fn mixed_bucket_preserves_prior_writes_and_selects_the_lowest_id_on_merge() {
        let publications = HashSet::from([local_id(2), local_id(4)]);
        let mut context = SmartLinkWriteContext::new(&publications);
        let mut first = prepared("Related");
        first.canonical_key = CanonicalKey::new("written-key").unwrap();
        let mut second = prepared("Related");
        second.target_id = HolonId::Local(local_id(4));

        for (link, id) in [(&first, 7), (&second, 8)] {
            let written = put_smartlink_cached_with(
                &mut context,
                link,
                || panic!("the new target needs no expansion"),
                |_, _| Ok(SmartLinkId(local_id(id))),
            )
            .unwrap();
            assert_eq!(written.outcome, PutSmartLinkOutcome::Inserted(SmartLinkId(local_id(id))));
        }

        let mut saved = prepared("Related");
        saved.target_id = HolonId::Local(local_id(5));
        let mut expansion_count = 0;
        let written = put_smartlink_cached_with(
            &mut context,
            &saved,
            || {
                expansion_count += 1;
                Ok(vec![decoded_smartlink(3, "stored-key")])
            },
            |_, _| Ok(SmartLinkId(local_id(9))),
        )
        .unwrap();
        assert_eq!(expansion_count, 1);
        assert_eq!(written.bucket_access, BucketAccess::Expanded { identity_count: 1 });
        assert_eq!(written.outcome, PutSmartLinkOutcome::Inserted(SmartLinkId(local_id(9))));

        let (bucket, access) = context
            .bucket_for_write(&saved.source_id, &saved.relationship_name, &saved.target_id, || {
                panic!("the mixed bucket is now loaded")
            })
            .unwrap();
        assert_eq!(access, BucketAccess::Reused);
        assert_eq!(bucket.identities.len(), 3);
        for (link, id) in [(&first, 3), (&second, 8), (&saved, 9)] {
            assert_eq!(
                bucket.identities[&SmartLinkIdentity::from_prepared(link)].smartlink_id,
                SmartLinkId(local_id(id))
            );
        }
        assert!(bucket.keyed_targets.contains(&(first.target_id, first.canonical_key)));
        assert!(bucket.keyed_targets.contains(&(second.target_id, second.canonical_key)));
    }

    #[test]
    fn deletion_reloads_only_the_changed_bucket_even_for_a_new_target() {
        let publications = HashSet::from([local_id(2)]);
        let mut context = SmartLinkWriteContext::new(&publications);
        let mut link = prepared("Related");
        link.canonical_key = CanonicalKey::new("deleted-key").unwrap();
        let other = prepared("Other");
        context
            .bucket_for_write(&other.source_id, &other.relationship_name, &other.target_id, || {
                panic!("the other target is new")
            })
            .unwrap();
        put_smartlink_cached_with(
            &mut context,
            &link,
            || panic!("the original target is new"),
            |_, _| Ok(SmartLinkId(local_id(7))),
        )
        .unwrap();
        context.invalidate(&link.source_id, &link.relationship_name);

        let deleted_key =
            std::mem::replace(&mut link.canonical_key, CanonicalKey::new("").unwrap());
        let found = put_smartlink_cached_with(
            &mut context,
            &link,
            || Ok(vec![decoded_smartlink(3, "")]),
            |_, _| panic!("the surviving identity should suppress a duplicate"),
        )
        .unwrap();
        assert_eq!(found.bucket_access, BucketAccess::Expanded { identity_count: 1 });
        assert_eq!(found.outcome, PutSmartLinkOutcome::AlreadyPresent(SmartLinkId(local_id(3))));

        let (bucket, _) = context
            .bucket_for_write(&link.source_id, &link.relationship_name, &link.target_id, || {
                panic!("the refreshed bucket is loaded")
            })
            .unwrap();
        assert!(!bucket.keyed_targets.contains(&(link.target_id, deleted_key)));
        let (_, access) = context
            .bucket_for_write(&other.source_id, &other.relationship_name, &other.target_id, || {
                panic!("unrelated buckets stay cached")
            })
            .unwrap();
        assert_eq!(access, BucketAccess::Reused);
    }

    #[test]
    fn a_failed_reload_keeps_the_bucket_invalidated() {
        let publications = HashSet::from([local_id(2)]);
        let mut context = SmartLinkWriteContext::new(&publications);
        let link = prepared("Related");
        context.invalidate(&link.source_id, &link.relationship_name);

        let error = malformed_link_error(&SmartLinkId(local_id(7)), "invalid test tag");
        assert!(matches!(
            context.bucket_for_write(&link.source_id, &link.relationship_name, &link.target_id, || {
                Err(error.clone())
            }),
            Err(actual) if actual == error
        ));
        assert_eq!(
            context.buckets[&SmartLinkBucketKey::new(&link.source_id, &link.relationship_name)]
                .state,
            BucketState::Invalidated
        );

        let written = put_smartlink_cached_with(
            &mut context,
            &link,
            || Ok(Vec::new()),
            |_, _| Ok(SmartLinkId(local_id(3))),
        )
        .unwrap();
        assert_eq!(written.bucket_access, BucketAccess::Expanded { identity_count: 0 });
        assert_eq!(written.outcome, PutSmartLinkOutcome::Inserted(SmartLinkId(local_id(3))));
    }

    #[test]
    fn expanded_rows_keep_all_keys_even_when_they_share_one_identity() {
        let publications = HashSet::new();
        let mut context = SmartLinkWriteContext::new(&publications);
        let link = prepared("Related");
        let (present, access) = context
            .contains_occurrence_free_member(
                &link.source_id,
                &link.relationship_name,
                &link.target_id,
                || {
                    Ok(vec![
                        decoded_smartlink(3, "current-key"),
                        decoded_smartlink(9, "historical-key"),
                    ])
                },
            )
            .unwrap();
        assert!(present);
        assert_eq!(access, BucketAccess::Expanded { identity_count: 1 });

        for (key, expected) in
            [("current-key", true), ("historical-key", true), ("unused-key", false)]
        {
            assert_eq!(
                context.known_link_with_key(
                    &link.source_id,
                    &link.relationship_name,
                    &link.target_id,
                    &CanonicalKey::new(key).unwrap(),
                ),
                Some(expected)
            );
        }
    }

    #[test]
    fn inverse_dedup_for_a_new_root_sees_members_written_in_this_attempt() {
        let root = local_id(2);
        let publications = HashSet::from([root]);
        let mut context = SmartLinkWriteContext::new(&publications);
        let link = prepared("Related");
        let (source, name, target) = (&link.source_id, &link.relationship_name, &link.target_id);
        let no_expansion = || panic!("dedup for a new root needs no expansion");
        assert_eq!(
            context.contains_occurrence_free_member(source, name, target, no_expansion).unwrap(),
            (false, BucketAccess::SkippedFirstExpansion)
        );

        let write = put_smartlink_cached_with(&mut context, &link, no_expansion, |_, _| {
            Ok(SmartLinkId(local_id(7)))
        })
        .unwrap();
        assert_eq!(write.bucket_access, BucketAccess::Reused);
        assert_eq!(
            context.contains_occurrence_free_member(source, name, target, no_expansion).unwrap(),
            (true, BucketAccess::Reused)
        );
    }

    #[test]
    fn inverse_dedup_for_an_existing_root_loads_once_and_ignores_keyed_occurrences() {
        let publications = HashSet::new();
        let mut context = SmartLinkWriteContext::new(&publications);
        let link = prepared("Related");
        let (source, name, target) = (&link.source_id, &link.relationship_name, &link.target_id);
        let mut keyed_row = decoded_smartlink(3, "historical-key");
        keyed_row.occurrence_id = Some(core_types::OccurrenceId([1; 16]));
        assert_eq!(
            context
                .contains_occurrence_free_member(source, name, target, || Ok(vec![keyed_row]))
                .unwrap(),
            (false, BucketAccess::Expanded { identity_count: 1 })
        );

        let no_expansion = || panic!("dedup already loaded the bucket");
        let write = put_smartlink_cached_with(&mut context, &link, no_expansion, |_, _| {
            Ok(SmartLinkId(local_id(7)))
        })
        .unwrap();
        assert_eq!(write.outcome, PutSmartLinkOutcome::Inserted(SmartLinkId(local_id(7))));
        assert_eq!(write.bucket_access, BucketAccess::Reused);
        assert_eq!(
            context.contains_occurrence_free_member(source, name, target, no_expansion).unwrap(),
            (true, BucketAccess::Reused)
        );
    }

    #[test]
    fn key_presence_in_unloaded_buckets_requires_a_new_endpoint_and_no_invalidation() {
        let publications = HashSet::from([local_id(2), local_id(4)]);
        let mut context = SmartLinkWriteContext::new(&publications);
        let link = prepared("Related");
        let (source, name, target, key) =
            (&link.source_id, &link.relationship_name, &link.target_id, &link.canonical_key);
        let saved_target = HolonId::Local(local_id(5));
        let new_source = local_id(4);
        assert_eq!(context.known_link_with_key(source, name, &saved_target, key), None);
        assert_eq!(context.known_link_with_key(source, name, target, key), Some(false));
        assert_eq!(context.known_link_with_key(&new_source, name, &saved_target, key), Some(false));

        context
            .contains_occurrence_free_member(source, name, target, || panic!("the target is new"))
            .unwrap();
        assert_eq!(context.known_link_with_key(source, name, target, key), Some(false));
        assert_eq!(context.known_link_with_key(source, name, &saved_target, key), None);

        put_smartlink_cached_with(
            &mut context,
            &link,
            || panic!("the target is new"),
            |_, _| Ok(SmartLinkId(local_id(7))),
        )
        .unwrap();
        assert_eq!(context.known_link_with_key(source, name, target, key), Some(true));
        assert_eq!(context.known_link_with_key(source, name, &saved_target, key), None);

        context.invalidate(source, name);
        assert_eq!(context.known_link_with_key(source, name, target, key), None);
        assert_eq!(
            context
                .contains_occurrence_free_member(source, name, target, || Ok(Vec::new()))
                .unwrap(),
            (false, BucketAccess::Expanded { identity_count: 0 })
        );
        assert_eq!(context.known_link_with_key(source, name, target, key), Some(false));
    }
}
