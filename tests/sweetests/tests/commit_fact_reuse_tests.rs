//! Commit audit counts and live SmartLink evidence from one isolated conductor.

mod commit_support;

use commit_support::owns_key_index_occurrence;
use core_types::{
    encode_smartlink_tag, CanonicalKey, ContentSet, DeleteSmartLinkOutcome, SmartLink,
    SmartLinkTagInput,
};
use holochain::prelude::Signal;
use holons_prelude::prelude::*;
use holons_test::harness::helpers::{
    build_book_person_inverse_content_set, init_runtime_with_initiator,
    setup_probe_enabled_conductor, SmartLinkTestControl, BOOK_DESCRIPTOR_KEY,
    BOOK_TO_PERSON_RELATIONSHIP, BOOK_TO_PERSON_RELATIONSHIP_KEY, PERSON_DESCRIPTOR_KEY,
    PERSON_TO_BOOK_RELATIONSHIP_INVERSE_KEY, PERSON_TO_BOOK_REL_INVERSE, PROBE_APP_ID,
};
use holons_test::{assert_exact_relationship_ids, DancesTestCase};
use holons_trust_channel::TrustChannel;
use integrity_core_types::LocalId;
use map_commands_contract::{MapCommand, MapResult, TransactionAction, TransactionCommand};
use map_commands_runtime::{ExecutionPolicy, Runtime};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use tokio::sync::{broadcast, mpsc};
use type_names::CoreRelationshipTypeName as Relationship;

const BOOK_KEY: &str = "Book.FactReuse.Initial";
const CHANGED_KEY: &str = "Book.FactReuse.Rekeyed";
const RETRY_KEY: &str = "Book.FactReuse.Retry";

#[derive(Debug, Deserialize)]
struct CommitAudit {
    kind: String,
    smartlink_bucket_loads: usize,
    smartlink_write_bucket_loads: usize,
    owns_bucket_loads: usize,
    owns_key_lookups: usize,
    lineage_root_reads: usize,
    inverse_resolutions: usize,
    relationship_descriptor_resolutions: usize,
    semantic_forward_attempts: usize,
    semantic_inverse_attempts: usize,
    successful_removal_effects: usize,
    relationship_write_effects: usize,
    smartlink_creates: usize,
    smartlink_deletes: usize,
    graph_preparation_queries: u64,
    graph_preparation_node_reads: u64,
    node_creates: usize,
    node_updates: usize,
}

struct Scenario {
    runtime: Runtime,
    control: SmartLinkTestControl,
    audits: mpsc::Receiver<CommitAudit>,
}

impl Scenario {
    async fn begin(&self) -> Arc<TransactionContext> {
        let id = self.runtime.session().begin_transaction().await.unwrap();
        self.runtime.session().get_transaction(&id).unwrap()
    }

    async fn audit(&mut self) -> CommitAudit {
        let audit = tokio::time::timeout(Duration::from_secs(30), self.audits.recv())
            .await
            .expect("requires a holons/commit-audit build; no CommitAudit signal arrived")
            .expect("CommitAudit collector stopped");
        assert_eq!(
            audit.relationship_write_effects,
            audit.semantic_forward_attempts
                + audit.semantic_inverse_attempts
                + audit.successful_removal_effects,
            "{audit:?}"
        );
        audit
    }

    async fn commit(&mut self, context: &Arc<TransactionContext>, status: &str) -> CommitAudit {
        let MapResult::Reference(response) = self
            .runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: context.clone(),
                    action: TransactionAction::Commit,
                }),
                ExecutionPolicy::default(),
            )
            .await
            .unwrap()
        else {
            panic!("Commit must return a response");
        };
        assert_eq!(
            response.property_value("CommitRequestStatus").unwrap(),
            Some(status.to_base_value()),
            "Commit findings: {:?}",
            response.related_holons("RejectedHolons")
        );
        if status == "Complete" {
            self.runtime.session().archive_transaction(&context.tx_id()).unwrap();
        }
        self.audit().await
    }

    async fn assert_targets(&self, source: &LocalId, name: &str, expected: Vec<LocalId>) {
        let rows = self.control.live_links(source.clone(), name.to_relationship_name()).await;
        assert_exact_relationship_ids(
            name,
            rows.iter().map(|row| row.target_id.local_id().clone()).collect(),
            expected,
        );
    }

    async fn owns_rows(&self, space: &LocalId) -> Vec<SmartLink> {
        self.control.live_links(space.clone(), Relationship::Owns.as_relationship_name()).await
    }
}

fn owns_for<'a>(rows: &'a [SmartLink], target: &LocalId) -> Vec<&'a SmartLink> {
    let mut rows: Vec<_> = rows.iter().filter(|row| row.target_id.local_id() == target).collect();
    rows.sort_by(|left, right| left.canonical_key.cmp(&right.canonical_key));
    rows
}

/// Uses the Book/Person fixture with a graph-only relationship bound to both lineages.
fn lineage_schema() -> ContentSet {
    let mut content = build_book_person_inverse_content_set().unwrap();
    let file = &mut content.files_to_load[0];
    let mut document: serde_json::Value = serde_json::from_str(&file.raw_contents).unwrap();
    let holons = document["holons"].as_array_mut().unwrap();
    for key in [BOOK_TO_PERSON_RELATIONSHIP_KEY, PERSON_TO_BOOK_RELATIONSHIP_INVERSE_KEY] {
        let descriptor = holons.iter_mut().find(|holon| holon["key"] == key).unwrap();
        descriptor["properties"]["TargetBinding"] = serde_json::json!({ "EnumValue": "Lineage" });
        if key == BOOK_TO_PERSON_RELATIONSHIP_KEY {
            descriptor["properties"]["IsDefinitional"] = false.into();
        }
    }
    file.raw_contents = document.to_string();
    content
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the opt-in holons/commit-audit diagnostic build"]
async fn pass_2_reuses_commit_facts() {
    let backend = setup_probe_enabled_conductor().await;
    let initiator = Arc::new(TrustChannel::new(backend.clone()));
    let (runtime, initial_tx) =
        init_runtime_with_initiator(&mut DancesTestCase::default(), initiator).await;
    let mut source = backend.conductor.subscribe_to_app_signals(PROBE_APP_ID.into());
    let (sender, audits) = mpsc::channel(4);
    let collector = tokio::spawn(async move {
        loop {
            match source.recv().await {
                Ok(Signal::App { signal, .. }) => {
                    if let Ok(audit) = signal.into_inner().decode::<CommitAudit>() {
                        if audit.kind == "CommitAudit" && sender.send(audit).await.is_err() {
                            return;
                        }
                    }
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    let context = runtime.session().get_transaction(&initial_tx).unwrap();
    let space = local_id(&context.get_space_holon().unwrap().unwrap());
    let mut scenario = Scenario { runtime, control: SmartLinkTestControl::new(backend), audits };
    let MapResult::Reference(response) = scenario
        .runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context,
                action: TransactionAction::LoadHolons { content_set: lineage_schema() },
            }),
            ExecutionPolicy::default(),
        )
        .await
        .unwrap()
    else {
        panic!("schema load must return a response");
    };
    assert_eq!(
        response.property_value("LoadCommitStatus").unwrap(),
        Some("Complete".to_base_value())
    );
    scenario.audit().await;
    scenario.runtime.session().archive_transaction(&initial_tx).unwrap();

    let (book, hub) = create_books(&mut scenario, &space).await;
    let head = check_successor_keys(&mut scenario, &space, &book).await;
    check_rollback_resubmission(&mut scenario, &space, &book, head).await;
    let (first_author, other_authors) = check_mixed_bucket_and_removal(&mut scenario, &hub).await;
    check_lineage_targets(&mut scenario, &hub, first_author, other_authors).await;
    check_shared_removals(&mut scenario, &book, &space).await;
    tokio::time::timeout(Duration::from_millis(100), scenario.audits.recv())
        .await
        .expect_err("unexpected extra CommitAudit signal or collector shutdown");
    collector.abort();
}

fn local_id(reference: &impl ReadableHolon) -> LocalId {
    reference.holon_id().unwrap().local_id().clone()
}

fn saved(context: &Arc<TransactionContext>, id: &LocalId) -> HolonReference {
    HolonReference::smart_from_id(context.space_read_handle(), HolonId::Local(id.clone()))
}

fn stage_instance(
    context: &Arc<TransactionContext>,
    key: Option<&str>,
    descriptor: &str,
    property: &str,
    value: &str,
) -> StagedReference {
    let descriptor = context.lookup().get_saved_holon_by_key(&descriptor.into()).unwrap();
    let mut holon = context.mutation().new_holon(key.map(MapString::from)).unwrap();
    holon.with_descriptor(descriptor.into()).unwrap();
    holon.with_property_value(property, value).unwrap();
    context.mutation().stage_new_holon(holon).unwrap()
}

async fn create_books(scenario: &mut Scenario, space: &LocalId) -> (LocalId, LocalId) {
    let context = scenario.begin().await;
    let first = stage_instance(&context, Some(BOOK_KEY), BOOK_DESCRIPTOR_KEY, "Title", "First");
    let hub =
        stage_instance(&context, Some("Book.FactReuse.Hub"), BOOK_DESCRIPTOR_KEY, "Title", "Hub");
    let keyless = stage_instance(&context, None, BOOK_DESCRIPTOR_KEY, "Title", "Keyless");
    let audit = scenario.commit(&context, "Complete").await;
    assert_eq!(audit.graph_preparation_queries + audit.graph_preparation_node_reads, 0);
    assert_eq!(audit.node_creates, 3);
    assert_eq!(audit.owns_bucket_loads, 0, "{audit:?}");
    assert_eq!(audit.owns_key_lookups, 0, "{audit:?}");
    // Three sources share one descriptor and the same two relationships, DescribedBy and OwnedBy.
    assert_eq!(audit.semantic_forward_attempts, 6);
    assert_eq!(audit.inverse_resolutions, 2);
    assert_eq!(audit.relationship_descriptor_resolutions, 2);
    let owns = scenario.owns_rows(space).await;
    for (book, key) in [(&first, BOOK_KEY), (&hub, "Book.FactReuse.Hub"), (&keyless, "")] {
        let rows = owns_for(&owns, &local_id(book));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].occurrence_id, None);
        assert_eq!(rows[0].canonical_key.as_str(), key);
    }
    (local_id(&first), local_id(&hub))
}

async fn check_successor_keys(scenario: &mut Scenario, space: &LocalId, root: &LocalId) -> LocalId {
    let mut head = root.clone();
    let initial = scenario.owns_rows(space).await;
    let mut expected: Vec<_> = owns_for(&initial, root).into_iter().cloned().collect();
    for (index, key) in [BOOK_KEY, CHANGED_KEY, BOOK_KEY, CHANGED_KEY].into_iter().enumerate() {
        let context = scenario.begin().await;
        let mut version =
            context.mutation().stage_new_version_from_id(HolonId::Local(head.clone())).unwrap();
        version.with_property_value("Title", format!("Edition {index}")).unwrap();
        version.with_property_value("Key", key).unwrap();
        let audit = scenario.commit(&context, "Complete").await;
        assert_eq!(audit.node_updates, 1);
        assert_eq!(audit.owns_bucket_loads, 1, "{audit:?}");
        assert_eq!(audit.owns_key_lookups, 0, "{audit:?}");
        let version_id = local_id(&version);
        assert_ne!(version_id, head);
        let owns = scenario.owns_rows(space).await;
        assert!(owns_for(&owns, &version_id).is_empty());
        let rows = owns_for(&owns, root);
        if index == 1 {
            assert_eq!(rows.len(), 2);
            let new_row =
                rows.iter().copied().find(|row| row.canonical_key.as_str() == CHANGED_KEY).unwrap();
            assert_eq!(new_row.occurrence_id, Some(owns_key_index_occurrence(CHANGED_KEY)));
            expected.push(new_row.clone());
        }
        assert_eq!(
            rows,
            expected.iter().collect::<Vec<_>>(),
            "keep one membership and the historical key rows"
        );
        head = version_id;
    }
    head
}

async fn check_rollback_resubmission(
    scenario: &mut Scenario,
    space: &LocalId,
    root: &LocalId,
    head: LocalId,
) {
    let context = scenario.begin().await;
    let mut version =
        context.mutation().stage_new_version_from_id(HolonId::Local(head.clone())).unwrap();
    version.with_property_value("Key", RETRY_KEY).unwrap();
    let encoded = encode_smartlink_tag(&SmartLinkTagInput {
        target_id: HolonId::Local(root.clone()),
        relationship_name: Relationship::Owns.as_relationship_name(),
        canonical_key: CanonicalKey::new("Book.FactReuse.Stale").unwrap(),
        occurrence_id: Some(owns_key_index_occurrence(RETRY_KEY)),
        relationship_property_values: PropertyMap::new(),
        target_property_cache_candidates: Vec::new(),
    })
    .unwrap();
    let conflict = scenario.control.plant_stale_link(space.clone(), root.clone(), encoded).await;
    let predecessor = Relationship::Predecessor.as_relationship_name();
    let successor = Relationship::Successor.as_relationship_name();
    let existing_successors = scenario.control.live_links(head.clone(), successor.clone()).await;
    let existing_predecessors =
        scenario.control.live_links(head.clone(), predecessor.clone()).await;
    let owned = scenario.owns_rows(space).await;
    let chain = scenario.control.action_counts().await;
    let first = scenario
        .runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: context.clone(),
                action: TransactionAction::Commit,
            }),
            ExecutionPolicy::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(first, HolonError::CommitAborted { candidate: Some(id), .. }
        if id == version.temporary_id().0.to_string()));
    let aborted = scenario.audit().await;
    assert_eq!(aborted.node_updates, 1, "the failed call reached node authoring");
    assert!(context.is_open());
    assert!(version.holon_id().is_err());
    assert_eq!(scenario.control.action_counts().await, chain);
    assert_eq!(scenario.owns_rows(space).await, owned);
    assert_eq!(
        scenario.control.live_links(head.clone(), successor.clone()).await,
        existing_successors
    );
    assert_eq!(
        scenario.control.live_links(head.clone(), predecessor.clone()).await,
        existing_predecessors
    );
    assert_eq!(scenario.control.delete_link(conflict).await, DeleteSmartLinkOutcome::Deleted);

    let retry = scenario.commit(&context, "Complete").await;
    assert_eq!(retry.node_updates, 1);
    assert_eq!(retry.node_creates, 0);
    assert_eq!(retry.owns_bucket_loads, 1, "{retry:?}");
    let published = local_id(&version);
    assert_ne!(published, head);
    scenario.assert_targets(&published, "Predecessor", vec![head.clone()]).await;
    scenario.assert_targets(&head, "Successor", vec![published]).await;
    assert_eq!(
        owns_for(&scenario.owns_rows(space).await, root)
            .iter()
            .filter(|row| row.canonical_key.as_str() == RETRY_KEY)
            .count(),
        1
    );
}

async fn check_mixed_bucket_and_removal(
    scenario: &mut Scenario,
    hub: &LocalId,
) -> (LocalId, Vec<LocalId>) {
    let context = scenario.begin().await;
    let first =
        stage_instance(&context, Some("Person.FactReuse.A"), PERSON_DESCRIPTOR_KEY, "Name", "A");
    let second =
        stage_instance(&context, Some("Person.FactReuse.B"), PERSON_DESCRIPTOR_KEY, "Name", "B");
    scenario.commit(&context, "Complete").await;
    let (first, second) = (local_id(&first), local_id(&second));

    let context = scenario.begin().await;
    let new =
        stage_instance(&context, Some("Person.FactReuse.0"), PERSON_DESCRIPTOR_KEY, "Name", "C");
    let mut edit =
        context.mutation().stage_new_version_from_id(HolonId::Local(hub.clone())).unwrap();
    let members = vec![(&new).into(), saved(&context, &first)];
    edit.add_related_holons(BOOK_TO_PERSON_RELATIONSHIP, members.clone()).unwrap();
    assert_eq!(
        edit.related_holons(BOOK_TO_PERSON_RELATIONSHIP).unwrap().read().unwrap().get_members(),
        &members,
        "the newly published target must reach Pass 2 first"
    );
    let audit = scenario.commit(&context, "Complete").await;
    let new = local_id(&new);
    assert_eq!(&local_id(&edit), hub);
    // The saved author's inverse bucket is loaded by dedup. The hub is the only write-path load.
    assert_eq!(audit.smartlink_write_bucket_loads, 1, "{audit:?}");
    assert_eq!(audit.smartlink_bucket_loads, 2, "{audit:?}");
    scenario
        .assert_targets(hub, BOOK_TO_PERSON_RELATIONSHIP, vec![new.clone(), first.clone()])
        .await;

    let context = scenario.begin().await;
    let replacement = stage_instance(
        &context,
        Some("Person.FactReuse.Replacement"),
        PERSON_DESCRIPTOR_KEY,
        "Name",
        "Replacement",
    );
    let mut edit =
        context.mutation().stage_new_version_from_id(HolonId::Local(hub.clone())).unwrap();
    // Leave only the newly published target so no later saved-target write can account for a reload.
    edit.remove_related_holons(
        BOOK_TO_PERSON_RELATIONSHIP,
        vec![saved(&context, &new), saved(&context, &first)],
    )
    .unwrap();
    edit.add_related_holons(BOOK_TO_PERSON_RELATIONSHIP, vec![(&replacement).into()]).unwrap();
    let removed = scenario.commit(&context, "Complete").await;
    let replacement = local_id(&replacement);
    assert_eq!(&local_id(&edit), hub);
    assert_eq!(removed.successful_removal_effects, 4, "{removed:?}");
    assert_eq!(removed.smartlink_write_bucket_loads, 1, "invalidated hub bucket: {removed:?}");
    scenario.assert_targets(hub, BOOK_TO_PERSON_RELATIONSHIP, vec![replacement.clone()]).await;
    for id in [&new, &first] {
        scenario.assert_targets(id, PERSON_TO_BOOK_REL_INVERSE, vec![]).await;
    }

    let context = scenario.begin().await;
    let mut edit =
        context.mutation().stage_new_version_from_id(HolonId::Local(hub.clone())).unwrap();
    edit.add_related_holons(
        BOOK_TO_PERSON_RELATIONSHIP,
        [&new, &first, &second].into_iter().map(|id| saved(&context, id)).collect(),
    )
    .unwrap();
    scenario.commit(&context, "Complete").await;
    scenario
        .assert_targets(
            hub,
            BOOK_TO_PERSON_RELATIONSHIP,
            vec![replacement, new.clone(), second.clone(), first.clone()],
        )
        .await;
    scenario.assert_targets(&first, PERSON_TO_BOOK_REL_INVERSE, vec![hub.clone()]).await;
    (first, vec![second, new])
}

async fn check_lineage_targets(
    scenario: &mut Scenario,
    hub: &LocalId,
    author: LocalId,
    other_authors: Vec<LocalId>,
) {
    let context = scenario.begin().await;
    let mut version =
        context.mutation().stage_new_version_from_id(HolonId::Local(author.clone())).unwrap();
    version.with_property_value("Name", "A, revised").unwrap();
    scenario.commit(&context, "Complete").await;
    let author_version = local_id(&version);
    assert_ne!(author_version, author);

    let context = scenario.begin().await;
    let mut book = stage_instance(
        &context,
        Some("Book.FactReuse.Lineage"),
        BOOK_DESCRIPTOR_KEY,
        "Title",
        "Root",
    );
    book.add_related_holons(BOOK_TO_PERSON_RELATIONSHIP, vec![saved(&context, &author_version)])
        .unwrap();
    let create = scenario.commit(&context, "Complete").await;
    let root = local_id(&book);
    assert_eq!(create.lineage_root_reads, 2, "saved author and Space: {create:?}");
    scenario.assert_targets(&root, BOOK_TO_PERSON_RELATIONSHIP, vec![author.clone()]).await;
    scenario.assert_targets(&author_version, PERSON_TO_BOOK_REL_INVERSE, vec![root.clone()]).await;

    let context = scenario.begin().await;
    let mut book =
        context.mutation().stage_new_version_from_id(HolonId::Local(root.clone())).unwrap();
    book.with_property_value("Title", "Successor").unwrap();
    let successor = scenario.commit(&context, "Complete").await;
    let version = local_id(&book);
    assert_eq!(successor.lineage_root_reads, 2, "saved author and Space: {successor:?}");
    assert_ne!(version, root);
    scenario.assert_targets(&version, BOOK_TO_PERSON_RELATIONSHIP, vec![author.clone()]).await;
    scenario
        .assert_targets(&author, PERSON_TO_BOOK_REL_INVERSE, vec![hub.clone(), root.clone()])
        .await;

    let context = scenario.begin().await;
    let mut edit =
        context.mutation().stage_new_version_from_id(HolonId::Local(version.clone())).unwrap();
    edit.add_related_holons(
        BOOK_TO_PERSON_RELATIONSHIP,
        other_authors.iter().map(|id| saved(&context, id)).collect(),
    )
    .unwrap();
    let audit = scenario.commit(&context, "Complete").await;
    assert_eq!(audit.graph_preparation_queries + audit.graph_preparation_node_reads, 0);
    assert_eq!(local_id(&edit), version);
    assert_eq!(
        audit.lineage_root_reads,
        other_authors.len() + 1,
        "one read per added author plus one for the graph-only source: {audit:?}"
    );
    let mut authors = vec![author];
    authors.extend(other_authors.iter().cloned());
    scenario.assert_targets(&version, BOOK_TO_PERSON_RELATIONSHIP, authors).await;
    for id in other_authors {
        scenario
            .assert_targets(&id, PERSON_TO_BOOK_REL_INVERSE, vec![hub.clone(), root.clone()])
            .await;
    }
}

fn edit_author(
    context: &Arc<TransactionContext>,
    source: &LocalId,
    author: &LocalId,
    add: bool,
) -> StagedReference {
    let mut edit =
        context.mutation().stage_new_version_from_id(HolonId::Local(source.clone())).unwrap();
    let target = vec![saved(context, author)];
    if add {
        edit.add_related_holons(BOOK_TO_PERSON_RELATIONSHIP, target).unwrap();
    } else {
        edit.remove_related_holons(BOOK_TO_PERSON_RELATIONSHIP, target).unwrap();
    }
    edit
}

/// Use the already rekeyed lineage so the support scan crosses several versions
/// and both initial and historical discovery rows are exposed to every edit.
async fn check_shared_removals(scenario: &mut Scenario, root: &LocalId, space: &LocalId) {
    let successor = scenario
        .control
        .live_links(root.clone(), Relationship::Successor.as_relationship_name())
        .await;
    assert_eq!(successor.len(), 1);
    let version = successor[0].target_id.local_id().clone();
    let context = scenario.begin().await;
    let author = stage_instance(
        &context,
        Some("Person.FactReuse.Support"),
        PERSON_DESCRIPTOR_KEY,
        "Name",
        "Support",
    );
    scenario.commit(&context, "Complete").await;
    let author = local_id(&author);
    let owned = scenario.owns_rows(space).await;
    let forward = BOOK_TO_PERSON_RELATIONSHIP.to_relationship_name();
    let inverse = PERSON_TO_BOOK_REL_INVERSE.to_relationship_name();

    for reverse in [false, true] {
        let context = scenario.begin().await;
        edit_author(&context, root, &author, true);
        scenario.commit(&context, "Complete").await;
        let initial = scenario.control.live_links(author.clone(), inverse.clone()).await;
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].target_id, HolonId::Local(root.clone()));

        // Retain a net-empty edit while another transaction moves support.
        // Committing its stale snapshot must not restore the old forward edge.
        let stale = scenario.begin().await;
        edit_author(&stale, root, &author, false);
        edit_author(&stale, root, &author, true);

        let order = if reverse { [&version, root] } else { [root, &version] };
        let context = scenario.begin().await;
        for source in order {
            edit_author(&context, source, &author, source != root);
        }
        let transfer = scenario.commit(&context, "Complete").await;
        assert_eq!(transfer.successful_removal_effects, 1, "{transfer:?}");
        let noop = scenario.commit(&stale, "Complete").await;
        assert_eq!(noop.relationship_write_effects, 0, "{noop:?}");
        assert_eq!(scenario.control.live_links(author.clone(), inverse.clone()).await, initial);
        scenario.assert_targets(root, BOOK_TO_PERSON_RELATIONSHIP, vec![]).await;
        scenario.assert_targets(&version, BOOK_TO_PERSON_RELATIONSHIP, vec![author.clone()]).await;

        let context = scenario.begin().await;
        edit_author(&context, root, &author, true);
        scenario.commit(&context, "Complete").await;
        let context = scenario.begin().await;
        for source in order {
            edit_author(&context, source, &author, false);
        }
        if !reverse {
            // Plant a second physical candidate after staging, independently of
            // any collection deduplication during hydration.
            let tag = encode_smartlink_tag(&SmartLinkTagInput {
                target_id: HolonId::Local(author.clone()),
                relationship_name: forward.clone(),
                canonical_key: CanonicalKey::new("Person.FactReuse.Support").unwrap(),
                occurrence_id: Some(core_types::OccurrenceId([7; 16])),
                relationship_property_values: PropertyMap::new(),
                target_property_cache_candidates: Vec::new(),
            })
            .unwrap();
            let conflict =
                scenario.control.plant_stale_link(version.clone(), author.clone(), tag).await;
            let before = scenario.control.action_counts().await;
            let refused = scenario.commit(&context, "Rejected").await;
            assert_eq!(
                refused.node_creates
                    + refused.node_updates
                    + refused.smartlink_creates
                    + refused.smartlink_deletes,
                0,
                "{refused:?}"
            );
            assert_eq!(scenario.control.action_counts().await, before);
            assert_eq!(scenario.control.live_links(author.clone(), inverse.clone()).await, initial);
            assert_eq!(
                scenario.control.delete_link(conflict).await,
                DeleteSmartLinkOutcome::Deleted
            );
        }
        let started = std::time::Instant::now();
        let removed = scenario.commit(&context, "Complete").await;
        eprintln!(
            "shared inverse removal reverse={reverse} elapsed={:?} {removed:?}",
            started.elapsed()
        );
        assert_eq!(removed.successful_removal_effects, 3);
        assert_eq!(removed.semantic_forward_attempts, 0);
        for source in order {
            scenario.assert_targets(source, BOOK_TO_PERSON_RELATIONSHIP, vec![]).await;
        }
        scenario.assert_targets(&author, PERSON_TO_BOOK_REL_INVERSE, vec![]).await;
        let observer = scenario.begin().await;
        let person = saved(&observer, &author);
        for links in [
            person.related_holons(PERSON_TO_BOOK_REL_INVERSE).unwrap(),
            person
                .related_holons_with_hint(
                    PERSON_TO_BOOK_REL_INVERSE,
                    holons_core::RelationshipReadHint::RequireFresh,
                )
                .unwrap(),
        ] {
            assert!(links.read().unwrap().get_members().is_empty());
        }
        scenario.runtime.session().archive_transaction(&observer.tx_id()).unwrap();
        assert_eq!(owns_for(&scenario.owns_rows(space).await, root), owns_for(&owned, root));
    }
}
