//! Live-conductor sweettests for the version-aware holon node storage API (Issue #607).
//!
//! These bypass the dance DSL: they spin up a conductor with `setup_test_conductor()` and call
//! the `holon_storage_*` zome externs directly, asserting the real DHT outcomes that pure unit
//! tests cannot reach — which substrate action each write intent becomes, what the record-derived
//! metadata says afterward, and how the batch read behaves positionally.
//!
//! The lineage rules themselves (root resolution, mismatch rejection) are unit-tested in
//! `core_types::holon_storage`. What is proven here is that they are wired to real `Create` and
//! root-addressed `Update` actions, and that Integrity accepts the topology this layer produces
//! while rejecting the topology it refuses to produce.

use base_types::{BaseValue, MapString};
use core_types::{
    CanonicalKey, HolonId, HolonWriteRequest, LineageId, PreparedSmartLink, PutSmartLinkOutcome,
    StoredHolonNode,
};
use holochain::prelude::{ActionData, ActionHash, Record};
use holons_test::harness::helpers::{
    assert_commit_rejected_with_pvl, setup_probe_enabled_conductor, setup_test_conductor,
};
use holons_test::MockConductorConfig;
use integrity_core_types::{HolonNodeModel, LocalId, PropertyMap, PropertyName, RelationshipName};
use std::collections::BTreeMap;

const ZOME: &str = "holons";
const PROBE_ZOME: &str = "holons_test_probes";

/// The Integrity rejection for an update that does not target a lineage-root `Create`.
const EXPECTED_UPDATE_TARGET_REJECTION: &str = "MAP-PVL-1301: update target is invalid";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn node(title: &str) -> HolonNodeModel {
    HolonNodeModel::new(BTreeMap::from([(
        PropertyName(MapString("title".to_string())),
        BaseValue::StringValue(MapString(title.to_string())),
    )]))
}

fn title_of(stored: &StoredHolonNode) -> String {
    match stored.holon_node.property_map.get(&PropertyName(MapString("title".to_string()))) {
        Some(BaseValue::StringValue(value)) => value.0.clone(),
        other => panic!("expected a string title, got {other:?}"),
    }
}

async fn persist(backend: &MockConductorConfig, request: HolonWriteRequest) -> StoredHolonNode {
    backend.conductor.call(&backend.cell.zome(ZOME), "holon_storage_persist", request).await
}

/// Publishes a lineage root and returns it.
async fn publish_root(backend: &MockConductorConfig, title: &str) -> StoredHolonNode {
    persist(backend, HolonWriteRequest::PublishRoot { holon_node: node(title) }).await
}

/// Publishes a version against the given predecessors and returns it.
async fn publish_version(
    backend: &MockConductorConfig,
    title: &str,
    predecessor_ids: Vec<LocalId>,
) -> StoredHolonNode {
    persist(backend, HolonWriteRequest::PublishVersion { holon_node: node(title), predecessor_ids })
        .await
}

async fn get_holon(backend: &MockConductorConfig, id: &LocalId) -> Option<StoredHolonNode> {
    backend.conductor.call(&backend.cell.zome(ZOME), "holon_storage_get", id.clone()).await
}

async fn get_holons(
    backend: &MockConductorConfig,
    ids: Vec<LocalId>,
) -> Vec<Option<StoredHolonNode>> {
    backend.conductor.call(&backend.cell.zome(ZOME), "holon_storage_get_many", ids).await
}

/// A well-formed action hash that was never persisted.
///
/// Built through `ActionHash` rather than from hand-written bytes so the multihash prefix is
/// correct by construction: a wrong prefix would fail hash conversion and test the wrong thing.
fn unpersisted_id() -> LocalId {
    LocalId(ActionHash::from_raw_36(vec![0x5a; 36]).get_raw_39().to_vec())
}

/// Reads the raw persisted `Record` for an id, bypassing this feature's own decoding.
///
/// Assertions about which substrate action was authored must not be made through
/// `holon_storage_get`, because that would only prove the decoder agrees with itself. This routes
/// through the pre-existing scaffolded extern instead, so the `Action` under assertion is the one
/// Holochain actually stored.
async fn raw_record(backend: &MockConductorConfig, id: &LocalId) -> Record {
    let hash = ActionHash::try_from_raw_39(id.0.clone()).expect("id must be a valid action hash");
    let record: Option<Record> =
        backend.conductor.call(&backend.cell.zome(ZOME), "get_original_holon_node", hash).await;
    record.expect("expected a persisted record for the supplied id")
}

/// Persists a real `CreateLink` action and returns its id — a well-formed, persisted action that
/// is not a holon node.
async fn persisted_non_holon_node_id(backend: &MockConductorConfig) -> LocalId {
    let source = publish_root(backend, "link-source").await.version_metadata.version_id;
    let target = publish_root(backend, "link-target").await.version_metadata.version_id;

    let outcome: PutSmartLinkOutcome = backend
        .conductor
        .call(
            &backend.cell.zome(ZOME),
            "smartlink_put",
            PreparedSmartLink {
                source_id: source,
                target_id: HolonId::Local(target),
                relationship_name: RelationshipName(MapString("Likes".to_string())),
                canonical_key: CanonicalKey::new("target-key").unwrap(),
                occurrence_id: None,
                relationship_property_values: PropertyMap::new(),
                target_property_cache_candidates: Vec::new(),
            },
        )
        .await;

    match outcome {
        PutSmartLinkOutcome::Inserted(smartlink_id) => smartlink_id.0,
        other => panic!("expected the smartlink to be inserted, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Publish: action selection and record-derived metadata
// ---------------------------------------------------------------------------

/// `PublishRoot` must author a `Create`, which reads back as a lineage root: it is its own
/// version and carries no lineage pointer.
#[tokio::test(flavor = "multi_thread")]
async fn publish_root_returns_create_metadata_and_round_trips_through_get_holon() {
    let backend = setup_test_conductor().await;

    let root = publish_root(&backend, "original").await;

    assert!(
        root.version_metadata.is_lineage_root(),
        "a PublishRoot write must be recorded as a Create, so it has no lineage pointer"
    );
    assert_eq!(root.version_metadata.lineage_id, None);
    assert_eq!(
        root.version_metadata.lineage_root(),
        LineageId(root.version_metadata.version_id.clone()),
        "a root is its own lineage"
    );

    let fetched = get_holon(&backend, &root.version_metadata.version_id)
        .await
        .expect("a just-published root must be readable by its own id");

    assert_eq!(fetched, root, "the exact read must reproduce what the write reported");
    assert_eq!(title_of(&fetched), "original");
}

/// `PublishVersion` must author an `Update` rooted at the lineage `Create`. Reading it back
/// proves the lineage pointer came from the record: nothing wrote it into the entry.
#[tokio::test(flavor = "multi_thread")]
async fn publish_version_is_rooted_at_the_create_and_round_trips() {
    let backend = setup_test_conductor().await;
    let root = publish_root(&backend, "original").await;
    let root_id = root.version_metadata.version_id.clone();

    let version = publish_version(&backend, "revised", vec![root_id.clone()]).await;

    assert_ne!(
        version.version_metadata.version_id, root_id,
        "a new version must have its own distinct identity"
    );
    assert_eq!(
        version.version_metadata.lineage_id,
        Some(LineageId(root_id.clone())),
        "the version must record the lineage it descends from"
    );

    let fetched = get_holon(&backend, &version.version_metadata.version_id)
        .await
        .expect("a just-published version must be readable by its own id");
    assert_eq!(fetched, version);
    assert_eq!(title_of(&fetched), "revised");

    // The root is untouched by the update: an exact read is version-addressed, not head-addressed.
    let fetched_root =
        get_holon(&backend, &root_id).await.expect("the lineage root must remain readable");
    assert_eq!(title_of(&fetched_root), "original");
    assert!(fetched_root.version_metadata.is_lineage_root());
}

/// Asserts the authored **substrate actions**, read back raw, rather than the metadata this
/// feature derives from them.
///
/// The other tests read through `holon_storage_get`, which would still pass if the decoder and
/// the writer shared a mistake. This one inspects the stored `Action` directly: the root must be
/// a `Create`, each version must be an `Update`, and every `Update.original_action_address` must
/// be the root — including the third generation, which must not point at its predecessor. That
/// is the storage-owned action selection the issue is actually about.
#[tokio::test(flavor = "multi_thread")]
async fn authored_actions_are_a_create_and_updates_rooted_at_it() {
    let backend = setup_test_conductor().await;
    let root_id = publish_root(&backend, "v1").await.version_metadata.version_id;
    let second_id =
        publish_version(&backend, "v2", vec![root_id.clone()]).await.version_metadata.version_id;
    // Third generation descends from v2, so a naive implementation would root it at v2.
    let third_id =
        publish_version(&backend, "v3", vec![second_id.clone()]).await.version_metadata.version_id;

    let root_hash =
        ActionHash::try_from_raw_39(root_id.0.clone()).expect("root id must be an action hash");

    match &raw_record(&backend, &root_id).await.action().data {
        ActionData::Create(_) => {}
        other => panic!("PublishRoot must author a Create, got {:?}", other.action_type()),
    }

    for (label, version_id) in [("second", &second_id), ("third", &third_id)] {
        match &raw_record(&backend, version_id).await.action().data {
            ActionData::Update(update) => assert_eq!(
                update.original_action_address, root_hash,
                "the {label} generation's Update must target the lineage-root Create"
            ),
            other => panic!(
                "PublishVersion must author an Update, got {:?} for the {label} generation",
                other.action_type()
            ),
        }
    }
}

/// A version of a version must stay rooted at the original `Create`, never at its immediate
/// predecessor. This is the rule that keeps a lineage one hop deep in the substrate, and the
/// reason Integrity's update-target check can insist on a `Create`.
#[tokio::test(flavor = "multi_thread")]
async fn a_version_of_a_version_is_still_rooted_at_the_original_create() {
    let backend = setup_test_conductor().await;
    let root = publish_root(&backend, "v1").await;
    let root_id = root.version_metadata.version_id.clone();

    let second = publish_version(&backend, "v2", vec![root_id.clone()]).await;
    let third =
        publish_version(&backend, "v3", vec![second.version_metadata.version_id.clone()]).await;

    assert_eq!(
        third.version_metadata.lineage_id,
        Some(LineageId(root_id.clone())),
        "the third generation must root at the original Create, not at v2"
    );
    assert_ne!(
        third.version_metadata.lineage_id,
        Some(LineageId(second.version_metadata.version_id.clone())),
        "rooting at the immediate predecessor would build an Update->Update chain"
    );

    // All three generations agree on one lineage.
    for version in [&root, &second, &third] {
        assert_eq!(
            version.version_metadata.lineage_root(),
            LineageId(root_id.clone()),
            "every generation must resolve to the same lineage root"
        );
    }
}

/// Storage permits branching: two versions may descend from the same root. Choosing between
/// branches is a higher-layer concern, so storage must not silently prevent them.
#[tokio::test(flavor = "multi_thread")]
async fn sibling_versions_of_one_root_share_a_lineage_id() {
    let backend = setup_test_conductor().await;
    let root_id = publish_root(&backend, "shared").await.version_metadata.version_id;

    let left = publish_version(&backend, "left", vec![root_id.clone()]).await;
    let right = publish_version(&backend, "right", vec![root_id.clone()]).await;

    assert_ne!(
        left.version_metadata.version_id, right.version_metadata.version_id,
        "siblings must be distinct versions"
    );
    assert_eq!(left.version_metadata.lineage_id, Some(LineageId(root_id.clone())));
    assert_eq!(right.version_metadata.lineage_id, Some(LineageId(root_id)));

    assert_eq!(title_of(&left), "left");
    assert_eq!(title_of(&right), "right");
}

/// A predecessor may itself be a derived version, and a root and its own version resolve to the
/// same lineage — so naming both is consistent, not a conflict.
#[tokio::test(flavor = "multi_thread")]
async fn multiple_predecessors_of_one_lineage_are_accepted() {
    let backend = setup_test_conductor().await;
    let root_id = publish_root(&backend, "v1").await.version_metadata.version_id;
    let second = publish_version(&backend, "v2", vec![root_id.clone()]).await;

    let merged = publish_version(
        &backend,
        "merged",
        vec![root_id.clone(), second.version_metadata.version_id.clone(), root_id.clone()],
    )
    .await;

    assert_eq!(merged.version_metadata.lineage_id, Some(LineageId(root_id)));
}

// ---------------------------------------------------------------------------
// Read: exact-version and positional batch semantics
// ---------------------------------------------------------------------------

/// A missing id is an absence, not an error: `None` rather than a failed call.
#[tokio::test(flavor = "multi_thread")]
async fn get_holon_returns_none_for_an_unpersisted_id() {
    let backend = setup_test_conductor().await;

    assert_eq!(get_holon(&backend, &unpersisted_id()).await, None);
}

/// The batch read owes one slot per requested id, in order, including repeats and gaps. Anything
/// that compacted the result would silently misalign a caller's parallel data.
#[tokio::test(flavor = "multi_thread")]
async fn get_holons_preserves_order_duplicates_and_missing_slots() {
    let backend = setup_test_conductor().await;
    let root = publish_root(&backend, "original").await;
    let root_id = root.version_metadata.version_id.clone();
    let version = publish_version(&backend, "revised", vec![root_id.clone()]).await;
    let version_id = version.version_metadata.version_id.clone();
    let missing = unpersisted_id();

    let requested =
        vec![root_id.clone(), missing.clone(), version_id.clone(), root_id.clone(), missing];
    let slots = get_holons(&backend, requested.clone()).await;

    assert_eq!(slots.len(), requested.len(), "one slot is owed per requested id");
    assert_eq!(slots[0].as_ref().map(title_of), Some("original".to_string()));
    assert!(slots[1].is_none(), "a gap must stay in position rather than compacting the result");
    assert_eq!(slots[2].as_ref().map(title_of), Some("revised".to_string()));
    assert_eq!(slots[3], slots[0], "a duplicated id must yield a duplicated slot");
    assert!(slots[4].is_none());

    // Each slot carries its own record-derived metadata, not the batch's or its neighbour's.
    assert!(slots[0].as_ref().unwrap().version_metadata.is_lineage_root());
    assert_eq!(slots[2].as_ref().unwrap().version_metadata.lineage_id, Some(LineageId(root_id)));
}

/// An empty request is answered, not refused.
#[tokio::test(flavor = "multi_thread")]
async fn get_holons_accepts_an_empty_request() {
    let backend = setup_test_conductor().await;

    assert_eq!(get_holons(&backend, Vec::new()).await, Vec::new());
}

/// One unreadable id fails the whole batch. A partially-successful vector would leave the caller
/// unable to tell a genuine gap from a record it could not decode, which is precisely the
/// confusion positional reads exist to avoid.
#[tokio::test(flavor = "multi_thread")]
async fn get_holons_fails_the_whole_batch_when_any_id_is_not_a_holon_node() {
    let backend = setup_test_conductor().await;
    let good_id = publish_root(&backend, "readable").await.version_metadata.version_id;
    let link_id = persisted_non_holon_node_id(&backend).await;

    // Sanity: the good id on its own reads cleanly, so the failure below is attributable.
    assert!(get_holon(&backend, &good_id).await.is_some());

    let result = backend
        .conductor
        .call_fallible::<_, Vec<Option<StoredHolonNode>>>(
            &backend.cell.zome(ZOME),
            "holon_storage_get_many",
            vec![good_id.clone(), link_id.clone()],
        )
        .await;

    let error = format!("{:?}", result.expect_err("a batch containing a bad id must fail"));
    assert!(
        error.contains("Unsupported action kind"),
        "expected an unsupported-action failure, got {error}"
    );
}

/// A persisted action that is not a holon node is reported as an unsupported *action*, not as
/// malformed content.
///
/// The distinction matters for debugging: a `CreateLink` carries no entry, so checking the entry
/// first would blame missing content for what is really the wrong kind of record.
#[tokio::test(flavor = "multi_thread")]
async fn get_holon_reports_a_non_holon_action_as_unsupported_rather_than_malformed() {
    let backend = setup_test_conductor().await;
    let link_id = persisted_non_holon_node_id(&backend).await;

    let result = backend
        .conductor
        .call_fallible::<_, Option<StoredHolonNode>>(
            &backend.cell.zome(ZOME),
            "holon_storage_get",
            link_id,
        )
        .await;

    let error = format!("{:?}", result.expect_err("a non-holon action must not read as a holon"));
    assert!(
        error.contains("Unsupported action kind"),
        "expected an unsupported-action failure, got {error}"
    );
    assert!(
        !error.contains("missing or malformed"),
        "a wrong-kind record must not be reported as malformed content: {error}"
    );
}

/// A lineage cannot be resolved from a predecessor that is not a holon node either — the write is
/// refused at the storage boundary rather than reaching Integrity.
#[tokio::test(flavor = "multi_thread")]
async fn publish_version_rejects_a_predecessor_that_is_not_a_holon_node() {
    let backend = setup_test_conductor().await;
    let link_id = persisted_non_holon_node_id(&backend).await;

    let result = backend
        .conductor
        .call_fallible::<_, StoredHolonNode>(
            &backend.cell.zome(ZOME),
            "holon_storage_persist",
            HolonWriteRequest::PublishVersion {
                holon_node: node("misrooted"),
                predecessor_ids: vec![link_id],
            },
        )
        .await;

    let error = format!("{:?}", result.expect_err("a non-holon predecessor must be rejected"));
    assert!(
        error.contains("Unsupported action kind"),
        "expected an unsupported-action failure, got {error}"
    );
}

/// An id that is not a well-formed action hash is a defect, not an absence.
///
/// Reporting `None` here would let a malformed id masquerade as a missing holon, which is exactly
/// the confusion the read contract is meant to prevent.
#[tokio::test(flavor = "multi_thread")]
async fn get_holon_fails_rather_than_reporting_absence_for_a_malformed_id() {
    let backend = setup_test_conductor().await;

    let result = backend
        .conductor
        .call_fallible::<_, Option<StoredHolonNode>>(
            &backend.cell.zome(ZOME),
            "holon_storage_get",
            LocalId(vec![0x00; 39]),
        )
        .await;

    let error = format!("{:?}", result.expect_err("a malformed id must not read as absent"));
    assert!(
        error.contains("Invalid ActionHash"),
        "expected a hash-conversion failure, got {error}"
    );
}

// ---------------------------------------------------------------------------
// Rejections
// ---------------------------------------------------------------------------

/// Grafting one lineage onto another is refused, and refused *before* anything is written.
#[tokio::test(flavor = "multi_thread")]
async fn publish_version_rejects_predecessors_from_different_lineages() {
    let backend = setup_test_conductor().await;
    let first_root = publish_root(&backend, "first").await.version_metadata.version_id;
    let second_root = publish_root(&backend, "second").await.version_metadata.version_id;

    let result = backend
        .conductor
        .call_fallible::<_, StoredHolonNode>(
            &backend.cell.zome(ZOME),
            "holon_storage_persist",
            HolonWriteRequest::PublishVersion {
                holon_node: node("grafted"),
                predecessor_ids: vec![first_root.clone(), second_root.clone()],
            },
        )
        .await;

    let error = format!("{:?}", result.expect_err("mismatched lineage roots must be rejected"));
    assert!(
        error.contains("different lineage roots"),
        "expected a lineage-mismatch rejection, got {error}"
    );

    // Neither lineage gained a version: the write was refused, not partially applied.
    for root_id in [first_root, second_root] {
        let root = get_holon(&backend, &root_id).await.expect("each root must remain readable");
        assert!(root.version_metadata.is_lineage_root());
    }
}

/// A version needs a predecessor to inherit a lineage from; an empty set has no answer.
#[tokio::test(flavor = "multi_thread")]
async fn publish_version_rejects_an_empty_predecessor_set() {
    let backend = setup_test_conductor().await;

    let result = backend
        .conductor
        .call_fallible::<_, StoredHolonNode>(
            &backend.cell.zome(ZOME),
            "holon_storage_persist",
            HolonWriteRequest::PublishVersion {
                holon_node: node("orphan"),
                predecessor_ids: Vec::new(),
            },
        )
        .await;

    let error = format!("{:?}", result.expect_err("a predecessorless version must be rejected"));
    assert!(
        error.contains("at least one predecessor"),
        "expected a missing-predecessor rejection, got {error}"
    );
}

/// A lineage cannot be resolved from an id that names nothing.
#[tokio::test(flavor = "multi_thread")]
async fn publish_version_rejects_an_unpersisted_predecessor() {
    let backend = setup_test_conductor().await;

    let result = backend
        .conductor
        .call_fallible::<_, StoredHolonNode>(
            &backend.cell.zome(ZOME),
            "holon_storage_persist",
            HolonWriteRequest::PublishVersion {
                holon_node: node("dangling"),
                predecessor_ids: vec![unpersisted_id()],
            },
        )
        .await;

    let error = format!("{:?}", result.expect_err("an unpersisted predecessor must be rejected"));
    assert!(error.contains("is not persisted"), "expected a not-persisted rejection, got {error}");
}

/// Integrity must reject an update aimed at another update rather than at a lineage root.
///
/// `persist_holon` cannot construct this topology — it always addresses the resolved root — so
/// this drives the test-only probe extern to author it deliberately. The rejection is the
/// assertion: it is what makes the one-hop lineage invariant enforced rather than merely
/// intended.
#[tokio::test(flavor = "multi_thread")]
async fn integrity_rejects_an_update_targeting_an_update() {
    let backend = setup_probe_enabled_conductor().await;
    let root_id = publish_root(&backend, "v1").await.version_metadata.version_id;
    let second = publish_version(&backend, "v2", vec![root_id]).await;

    let result = backend
        .conductor
        .call_fallible::<_, LocalId>(
            &backend.cell.zome(PROBE_ZOME),
            "holon_storage_author_update_for_test",
            (second.version_metadata.version_id.clone(), node("v3")),
        )
        .await;

    assert_commit_rejected_with_pvl(result, EXPECTED_UPDATE_TARGET_REJECTION);
}

/// An update aimed at a lineage root is the topology `persist_holon` produces, so the same probe
/// must be accepted — proving the rejection above is about topology, not about the probe itself.
#[tokio::test(flavor = "multi_thread")]
async fn integrity_accepts_an_update_targeting_a_lineage_root() {
    let backend = setup_probe_enabled_conductor().await;
    let root_id = publish_root(&backend, "v1").await.version_metadata.version_id;

    let authored: LocalId = backend
        .conductor
        .call(
            &backend.cell.zome(PROBE_ZOME),
            "holon_storage_author_update_for_test",
            (root_id.clone(), node("v2")),
        )
        .await;

    let stored =
        get_holon(&backend, &authored).await.expect("the authored update must be readable");
    assert_eq!(stored.version_metadata.lineage_id, Some(LineageId(root_id)));
}

#[derive(Debug)]
struct LineageMeasuredTransport {
    backend: std::sync::Arc<MockConductorConfig>,
    recording: std::sync::atomic::AtomicBool,
    samples: std::sync::Mutex<Vec<(String, bool, usize, usize, u128)>>,
}
#[async_trait::async_trait]
impl holons_trust_channel::DanceEnvelopeTransport for LineageMeasuredTransport {
    async fn initiate_dance_envelope(
        &self,
        request: holons_boundary::DanceRequestEnvelope,
    ) -> Result<holons_boundary::DanceResponseEnvelope, core_types::HolonError> {
        use holochain::prelude::ExternIO;
        use std::sync::atomic::Ordering;
        if !self.recording.load(Ordering::Relaxed) {
            return self.backend.initiate_dance_envelope(request).await;
        }
        let label = request.request.transport_label().to_owned();
        let carries_registry = request.lineage_registry.is_some();
        let outbound = ExternIO::encode(&request).unwrap().as_bytes().len();
        let started = std::time::Instant::now();
        let response = self.backend.initiate_dance_envelope(request).await?;
        let elapsed = started.elapsed().as_micros();
        let inbound = ExternIO::encode(&response).unwrap().as_bytes().len();
        self.samples.lock().unwrap().push((label, carries_registry, outbound, inbound, elapsed));
        Ok(response)
    }
}

/// Settlement consumes persisted topology and native Deletes while exact storage
/// continues to expose the historical version that was retracted. Selection and
/// retraction use the real client/Trust Channel boundary; substrate evidence is
/// independently inspected through native storage calls.
#[tokio::test(flavor = "multi_thread")]
async fn latest_settled_uses_native_topology_and_delete_evidence() {
    use holons_core::{ReadableHolon, RelationshipReadHint, SmartReference};
    use std::sync::Arc;
    let backend = setup_test_conductor().await;
    let measured = Arc::new(LineageMeasuredTransport {
        backend: backend.clone(),
        recording: Default::default(),
        samples: Default::default(),
    });
    let (runtime, tx_id) = holons_test::init_runtime_with_initiator(
        &mut holons_test::DancesTestCase::default(),
        Arc::new(holons_trust_channel::TrustChannel::new(measured.clone())),
    )
    .await;
    let context = runtime.session().get_transaction(&tx_id).unwrap();
    let descriptor =
        context.lookup().get_saved_holon_by_key(&"HolonCollection.HolonType".into()).unwrap();
    let a = publish_root(&backend, "settlement A").await.version_metadata.version_id;
    let b = publish_version(&backend, "settlement B", vec![a.clone()])
        .await
        .version_metadata
        .version_id;
    let c = publish_version(&backend, "settlement C", vec![a.clone()])
        .await
        .version_metadata
        .version_id;
    for (from, to) in [(&a, &b), (&a, &c)] {
        for (source, target, name) in [(from, to, "Successor"), (to, from, "Predecessor")] {
            let _: PutSmartLinkOutcome = backend
                .conductor
                .call(
                    &backend.cell.zome(ZOME),
                    "smartlink_put",
                    PreparedSmartLink {
                        source_id: source.clone(),
                        target_id: HolonId::Local(target.clone()),
                        relationship_name: RelationshipName(name.into()),
                        canonical_key: CanonicalKey::new("").unwrap(),
                        occurrence_id: None,
                        relationship_property_values: PropertyMap::new(),
                        target_property_cache_candidates: vec![],
                    },
                )
                .await;
        }
    }
    // Native storage fixtures still pass ordinary descriptor-controlled deletion.
    for source in [&a, &b, &c] {
        let _: PutSmartLinkOutcome = backend
            .conductor
            .call(
                &backend.cell.zome(ZOME),
                "smartlink_put",
                PreparedSmartLink {
                    source_id: source.clone(),
                    target_id: descriptor.holon_id(),
                    relationship_name: RelationshipName("DescribedBy".into()),
                    canonical_key: CanonicalKey::new("").unwrap(),
                    occurrence_id: None,
                    relationship_property_values: PropertyMap::new(),
                    target_property_cache_candidates: vec![],
                },
            )
            .await;
    }
    measured.recording.store(true, std::sync::atomic::Ordering::Relaxed);
    let exact = SmartReference::new_from_id(context.space_read_handle(), HolonId::Local(a.clone()));
    let lineage = exact.lineage_reference().unwrap();
    let started = std::time::Instant::now();
    let pinned = lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap().unwrap();
    println!("lineage_native cold_some_us={}", started.elapsed().as_micros());
    assert_eq!(
        pinned.holon_id().unwrap(),
        HolonId::Local(a.clone()),
        "both structural heads settle at their root"
    );
    let calls = measured.samples.lock().unwrap().len();
    let started = std::time::Instant::now();
    assert_eq!(
        lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap(),
        Some(pinned.clone()),
        "host warm selection remains reusable"
    );
    println!("lineage_native warm_some_us={}", started.elapsed().as_micros());
    assert_eq!(measured.samples.lock().unwrap().len(), calls, "warm Some requires no transport");
    for head in [&b, &c] {
        context.mutation().delete_holon(head.clone()).unwrap();
        let hash = ActionHash::try_from_raw_39(head.0.clone()).unwrap();
        let deletes: Option<Vec<holochain::prelude::SignedActionHashed>> = backend
            .conductor
            .call(&backend.cell.zome(ZOME), "get_all_deletes_for_holon_node", hash)
            .await;
        assert_eq!(deletes.unwrap().len(), 1, "native Delete is the withdrawal evidence");
        assert!(
            get_holon(&backend, head).await.is_some(),
            "exact historical reads remain available"
        );
    }
    assert!(
        lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap().is_none(),
        "local retraction invalidates immediately without waiting for expiry"
    );
    assert!(lineage.resolve(None, RelationshipReadHint::RequireFresh).unwrap().is_none());
    let calls = measured.samples.lock().unwrap().len();
    let started = std::time::Instant::now();
    assert!(lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap().is_none());
    println!("lineage_native warm_none_us={}", started.elapsed().as_micros());
    assert_eq!(measured.samples.lock().unwrap().len(), calls, "warm None requires no transport");
    // Exercise recursive settlement against actual persisted multi-predecessor
    // records and exact SmartLinks, sharing this test's already-bootstrapped backend.
    let cases: &[(&[(u8, u8)], u8)] = &[
        (&[], 1),
        (&[(1, 2), (2, 3)], 3),
        (&[(1, 2), (1, 3)], 1),
        (&[(1, 2), (1, 3), (2, 4), (3, 4)], 4),
        (&[(1, 2), (1, 3), (2, 4), (3, 4), (2, 5), (3, 5)], 1),
    ];
    for (index, (edges, expected)) in cases.iter().enumerate() {
        let mut nodes: std::collections::BTreeMap<u8, LocalId> = std::collections::BTreeMap::new();
        let max = edges.iter().flat_map(|(a, b)| [*a, *b]).max().unwrap_or(1);
        for n in 1..=max {
            let predecessors: Vec<_> = edges
                .iter()
                .filter(|(_, to)| *to == n)
                .map(|(from, _)| nodes[from].clone())
                .collect();
            let title = format!("settlement case {index} node {n}");
            let stored = if predecessors.is_empty() {
                publish_root(&backend, &title).await
            } else {
                publish_version(&backend, &title, predecessors).await
            };
            nodes.insert(n, stored.version_metadata.version_id);
        }
        for (from, to) in *edges {
            for (source, target, name) in [(from, to, "Successor"), (to, from, "Predecessor")] {
                let _: PutSmartLinkOutcome = backend
                    .conductor
                    .call(
                        &backend.cell.zome(ZOME),
                        "smartlink_put",
                        PreparedSmartLink {
                            source_id: nodes[source].clone(),
                            target_id: HolonId::Local(nodes[target].clone()),
                            relationship_name: RelationshipName(name.into()),
                            canonical_key: CanonicalKey::new("").unwrap(),
                            occurrence_id: None,
                            relationship_property_values: PropertyMap::new(),
                            target_property_cache_candidates: vec![],
                        },
                    )
                    .await;
            }
        }
        let reference = SmartReference::new_from_id(
            context.space_read_handle(),
            HolonId::Local(nodes[&1].clone()),
        );
        let selected = reference
            .lineage_reference()
            .unwrap()
            .resolve(None, RelationshipReadHint::RequireFresh)
            .unwrap()
            .unwrap();
        assert_eq!(
            selected.holon_id().unwrap(),
            HolonId::Local(nodes[expected].clone()),
            "native settlement case {index}"
        );
    }
    for (name, carrier, outbound, inbound, micros) in measured.samples.lock().unwrap().iter() {
        assert_eq!(
            *carrier,
            matches!(name.as_str(), "resolve_lineage" | "refresh_lineage"),
            "only a consuming operation ships the registry"
        );
        println!("lineage_native dance={name} registry={carrier} outbound_bytes={outbound} inbound_bytes={inbound} roundtrip_us={micros}");
    }
    assert_eq!(
        pinned.holon_id().unwrap(),
        HolonId::Local(a),
        "an earlier exact result stays pinned"
    );
    context.dispose().unwrap();
    drop(pinned);
    drop(lineage);
    drop(exact);
    drop(context);
    drop(descriptor);
    drop(runtime);
    drop(measured);
    backend.shutdown().await;
}
