//! Semantic rejection and operational preflight diagnostics at the Commit boundary.

use core_types::{
    CommitValidationViolationKind, ContentSet, HolonError, HolonId, SmartLink,
    ValidationSubjectPath,
};
use holons_client::ClientHolonService;
use holons_core::core_shared_objects::holon::{StagedState, ValidationState};
use holons_core::core_shared_objects::space_manager::HolonSpaceManager;
use holons_core::{HolonServiceApi, ServiceRoutingPolicy};
use holons_prelude::prelude::*;
use holons_test::harness::helpers::{
    build_book_person_inverse_content_set, build_core_schema_bootstrap_content_set,
    build_inverse_oriented_book_person_instance_content_set, setup_probe_enabled_conductor,
    BOOK_DESCRIPTOR_KEY,
};
use holons_test::MockConductorConfig;
use holons_trust_channel::TrustChannel;
use integrity_core_types::{LocalId, RelationshipName};
use map_commands_contract::{
    HolonAction, HolonCommand, MapCommand, MapResult, SpaceCommand, TransactionAction,
    TransactionCommand, WritableHolonAction,
};
use map_commands_runtime::{ExecutionPolicy, Runtime, RuntimeSession};
use std::sync::Arc;

const ZOME: &str = "holons";
const PROBE_ZOME: &str = "holons_test_probes";

const BOOK_KEY: &str = "Book.CommitConflict.1";
const TITLE_PROPERTY_KEY: &str = "Title.PropertyType";
const REFERENCES_PROPERTY: &str = "ReferencesProperty";

fn rel(name: &str) -> RelationshipName {
    RelationshipName(MapString(name.to_string()))
}

/// Stages a described Book through public commands without committing.
async fn stage_described_book(
    runtime: &Runtime,
    context: &Arc<TransactionContext>,
    key: &str,
) -> HolonReference {
    let book_type = saved_reference_by_key(runtime, context, BOOK_DESCRIPTOR_KEY).await;

    let transient = match runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(context),
                action: TransactionAction::NewHolon { key: Some(MapString(key.to_string())) },
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("new_holon failed")
    {
        MapResult::Reference(HolonReference::Transient(transient)) => transient,
        other => panic!("expected a transient Reference, got {other:?}"),
    };

    let staged = match runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(context),
                action: TransactionAction::StageNewHolon { source: transient },
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("stage_new_holon failed")
    {
        MapResult::Reference(reference) => reference,
        other => panic!("expected a staged Reference, got {other:?}"),
    };

    runtime
        .execute_command(
            MapCommand::Holon(HolonCommand {
                context: Arc::clone(context),
                target: staged.clone(),
                action: HolonAction::Write(WritableHolonAction::AddRelatedHolons {
                    name: CoreRelationshipTypeName::DescribedBy.as_relationship_name(),
                    holons: vec![book_type.clone()],
                }),
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("describing the book failed");

    staged
}

/// Exercises semantic refusal, a distinct Pass 1 operational failure, and a
/// corrected retry before supplying the saved Book used by the conflict scenario.
async fn create_described_book(runtime: &Runtime, backend: &MockConductorConfig) -> LocalId {
    let context = begin_transaction(runtime).await;
    // Include an accepted candidate: rejection must prevent its node write too.
    let control = stage_described_book(runtime, &context, "Book.CommitValidation.Control").await;
    runtime
        .execute_command(
            MapCommand::Holon(HolonCommand {
                context: Arc::clone(&context),
                target: control,
                action: HolonAction::Write(WritableHolonAction::WithPropertyValue {
                    name: "Title".to_property_name(),
                    value: "Valid control".to_base_value(),
                }),
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("populate control Book");
    let staged = stage_described_book(runtime, &context, BOOK_KEY).await;

    // The Book deliberately starts without required Title. Capture source-chain
    // writes, including SmartLinks, rather than relying only on discoverable nodes.
    let before: (u32, u32) = backend
        .conductor
        .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
        .await;
    let rejected = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(&context),
                action: TransactionAction::Commit,
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("semantic rejection is a typed response");
    let MapResult::Reference(response) = rejected else {
        panic!("Commit response");
    };
    assert_eq!(
        response.property_value(CorePropertyTypeName::CommitRequestStatus).unwrap(),
        Some("Rejected".to_base_value())
    );
    assert_eq!(
        response.property_value(CorePropertyTypeName::ValidationViolationCount).unwrap(),
        Some(1_i64.to_base_value())
    );
    assert!(context.is_open());
    let HolonReference::Staged(staged_reference) = &staged else {
        panic!("staged Book");
    };
    assert!(staged_reference.is_in_state(&context, StagedState::ForCreate).unwrap());
    assert_eq!(staged_reference.validation_state().unwrap(), ValidationState::Invalid);
    let after: (u32, u32) = backend
        .conductor
        .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
        .await;
    assert_eq!(after, before, "rejection must author zero nodes and zero links");

    // Length16k bounds graphemes while PVL bounds bytes. Two-byte "é" yields a
    // value within Length16k but over PVL's limit: a semantically clean candidate
    // that deterministically fails persist_holon preflight, exercising Pass 1
    // abort diagnostics through public Commit.
    runtime
        .execute_command(
            MapCommand::Holon(HolonCommand {
                context: Arc::clone(&context),
                target: staged.clone(),
                action: HolonAction::Write(WritableHolonAction::WithPropertyValue {
                    name: "Title".to_property_name(),
                    value: MapString("\u{e9}".repeat(8_193)).to_base_value(),
                }),
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("stage oversized native string");
    let aborted = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(&context),
                action: TransactionAction::Commit,
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect_err("Pass 1 failure aborts the outer response");
    assert_eq!(
        aborted,
        HolonError::CommitAborted {
            error: Box::new(HolonError::PvlViolation(
                integrity_core_types::PvlViolation::StringValueTooLarge {
                    property_name: "Title".to_property_name(),
                    actual_bytes: 16_386,
                    max_bytes: 16_384,
                }
            )),
            candidate: Some(staged_reference.temporary_id().0.to_string()),
        },
    );
    assert!(staged_reference.is_in_state(&context, StagedState::ForCreate).unwrap());
    assert_eq!(staged_reference.validation_state().unwrap(), ValidationState::Invalid);
    let after_abort: (u32, u32, u32, u32) = backend
        .conductor
        .call(&backend.cell.zome(PROBE_ZOME), "persistence_action_counts_for_test", ())
        .await;
    assert_eq!(after_abort.0, before.0);
    assert_eq!(after_abort.1, before.1);
    assert!(context.is_open());

    runtime
        .execute_command(
            MapCommand::Holon(HolonCommand {
                context: Arc::clone(&context),
                target: staged.clone(),
                action: HolonAction::Write(WritableHolonAction::WithPropertyValue {
                    name: "Title".to_property_name(),
                    value: "Corrected Book".to_base_value(),
                }),
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("correct missing Title");
    let accepted = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(&context),
                action: TransactionAction::Commit,
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("committing the described book failed");
    let MapResult::Reference(response) = accepted else {
        panic!("Commit response");
    };
    assert_eq!(
        response.property_value(CorePropertyTypeName::CommitRequestStatus).unwrap(),
        Some("Complete".to_base_value())
    );
    assert_eq!(staged_reference.validation_state().unwrap(), ValidationState::Validated);
    assert!(staged_reference.validation_findings().unwrap().is_empty());
    let accepted_counts: (u32, u32) = backend
        .conductor
        .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
        .await;
    assert_eq!(accepted_counts.0, before.0 + 2, "the two Books persist exactly once");
    assert!(accepted_counts.1 > before.1, "correction persists SmartLinks");

    let context = begin_transaction(runtime).await;
    local_id_of(&saved_reference_by_key(runtime, &context, BOOK_KEY).await)
}

/// Uses an instance before its staged subtype declaration to exercise inherited
/// relationship lookup independently of JSON order and saved inverse indexes.
fn orientation_content_set(relationship_name: &str, declared_orientation: bool) -> ContentSet {
    let mut content_set = build_inverse_oriented_book_person_instance_content_set().unwrap();
    let mut bundle: serde_json::Value =
        serde_json::from_str(&content_set.files_to_load[0].raw_contents).unwrap();
    bundle["holons"][0]["type"] = serde_json::json!("LoaderRegressionBook.HolonType");
    if declared_orientation {
        bundle["holons"][1].as_object_mut().unwrap().remove("relationships");
        bundle["holons"][0]["relationships"] = serde_json::json!([{
            "name": "AuthoredBy", "target": {"$ref": "Person.InverseOrientationFailure.1"}
        }]);
    } else {
        bundle["holons"][1]["relationships"][0]["name"] = serde_json::json!(relationship_name);
    }
    bundle["holons"].as_array_mut().unwrap().push(serde_json::json!({
        "key": "LoaderRegressionBook.HolonType",
        "type": "MetaHolonType.MetaTypeDescriptor",
        "properties": {
            "TypeName": "LoaderRegressionBook", "TypeNamePlural": "LoaderRegressionBooks",
            "DisplayName": "Loader regression book", "DisplayNamePlural": "Loader regression books",
            "Description": "Staged subtype for inherited loader orientation checks."
        },
        "relationships": [
            {"name": "Extends", "target": {"$ref": "Book.HolonType"}},
            {"name": "ComponentOf", "target": {"$ref": "BookAuthorInverseSchema"}}
        ]
    }));
    content_set.files_to_load[0].raw_contents = serde_json::to_string(&bundle).unwrap();
    content_set
}

/// Loader assembly preserves raw input, then Commit rejects populated names
/// outside the completed source contract before persisting any candidate.
async fn verify_loader_rejects_non_declared_relationship_input(
    runtime: &Runtime,
    backend: &MockConductorConfig,
) {
    for relationship_name in ["AuthorOf", "UnknownRelationship"] {
        let context = begin_transaction(runtime).await;
        let content_set = orientation_content_set(relationship_name, false);
        let before: (u32, u32) = backend
            .conductor
            .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
            .await;
        let result = runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: Arc::clone(&context),
                    action: TransactionAction::LoadHolons { content_set },
                }),
                ExecutionPolicy::default(),
            )
            .await
            .expect("validation rejection must return a load response, not fail the dance");
        let MapResult::Reference(response) = result else {
            panic!("load response");
        };
        assert_eq!(
            response.property_value(CorePropertyTypeName::LoadCommitStatus).unwrap(),
            Some("Rejected".to_base_value())
        );
        assert_eq!(
            response.property_value(CorePropertyTypeName::HolonsCommitted).unwrap(),
            Some(MapInteger(0).to_base_value())
        );
        assert_eq!(
            response.property_value(CorePropertyTypeName::ValidationViolationCount).unwrap(),
            Some(MapInteger(1).to_base_value())
        );
        assert!(response
            .related_holons(CoreRelationshipTypeName::HasLoadError)
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .is_empty());
        let findings = context
            .staged_references()
            .unwrap()
            .iter()
            .flat_map(|candidate| candidate.validation_findings().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(findings.len(), 1);
        assert!(matches!(&findings[0].kind,
            CommitValidationViolationKind::RuleViolation { code } if code == "UndeclaredRelationship"));
        let staged_candidates = context.staged_references().unwrap();
        let source = staged_candidates
            .iter()
            .find(|candidate| {
                candidate.key().unwrap().unwrap().to_string()
                    == "Person.InverseOrientationFailure.1"
            })
            .expect("offending person");
        let target = staged_candidates
            .iter()
            .find(|candidate| {
                candidate.key().unwrap().unwrap().to_string() == "Book.InverseOrientationFailure.1"
            })
            .expect("target book");
        assert_eq!(source.validation_state().unwrap(), ValidationState::Invalid);
        assert_eq!(source.validation_findings().unwrap(), findings);
        assert_eq!(
            findings[0].subject,
            ValidationSubjectPath::Relationship {
                source_identity: source.full_reference_id_string(),
                name: relationship_name.into(),
                target_identity: target.reference_id_string(),
            }
        );
        let after: (u32, u32) = backend
            .conductor
            .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
            .await;
        assert_eq!(
            after, before,
            "Commit rejection must write neither nodes nor SmartLinks for any candidate"
        );
        assert!(context.is_open());
        for staged in context.staged_references().unwrap() {
            assert!(staged.is_in_state(&context, StagedState::ForCreate).unwrap());
            let expected_state = if staged.reference_id_string() == source.reference_id_string() {
                ValidationState::Invalid
            } else {
                assert!(staged.validation_findings().unwrap().is_empty());
                ValidationState::Validated
            };
            assert_eq!(staged.validation_state().unwrap(), expected_state);
        }
        runtime.session().archive_transaction(&context.tx_id()).unwrap();
    }

    // The same staged subtype must accept inherited declared authoring. Commit
    // remains responsible for materializing the reciprocal AuthorOf occurrence.
    load(runtime, orientation_content_set("AuthoredBy", true), "inherited declared import").await;
    let context = begin_transaction(runtime).await;
    let book = saved_reference_by_key(runtime, &context, "Book.InverseOrientationFailure.1").await;
    let person =
        saved_reference_by_key(runtime, &context, "Person.InverseOrientationFailure.1").await;
    for (source, name, target) in [(&book, "AuthoredBy", &person), (&person, "AuthorOf", &book)] {
        let links = live_smartlinks(backend, &local_id_of(source), &rel(name)).await;
        assert_eq!(links.len(), 1, "one {name} occurrence");
        assert_eq!(links[0].target_id, HolonId::Local(local_id_of(target)));
    }
    runtime.session().archive_transaction(&context.tx_id()).unwrap();

    let context = begin_transaction(runtime).await;
    let book = stage_described_book(runtime, &context, "Book.UndeclaredCommit.1").await;
    let HolonReference::Staged(mut staged) = book else {
        panic!("staged Book");
    };
    staged
        .with_property_value("Title", "Undeclared relationship regression".to_base_value())
        .unwrap();
    let target = saved_reference_by_key(runtime, &context, TITLE_PROPERTY_KEY).await;
    // Bypass ordinary mutation checks to model incomplete staged assembly.
    staged.add_related_holons_ungoverned("UnknownRelationship", vec![target.clone()]).unwrap();
    let before: (u32, u32) = backend
        .conductor
        .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
        .await;
    let result = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(&context),
                action: TransactionAction::Commit,
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("Commit returns a validation rejection");
    let MapResult::Reference(response) = result else {
        panic!("Commit response");
    };
    assert_eq!(
        response.property_value(CorePropertyTypeName::CommitRequestStatus).unwrap(),
        Some("Rejected".to_base_value())
    );
    assert_eq!(staged.validation_state().unwrap(), ValidationState::Invalid);
    assert!(staged.is_in_state(&context, StagedState::ForCreate).unwrap());
    let findings = staged.validation_findings().unwrap();
    assert_eq!(findings.len(), 1);
    assert!(
        matches!(&findings[0].kind, CommitValidationViolationKind::RuleViolation { code } if code == "UndeclaredRelationship")
    );
    let after: (u32, u32) = backend
        .conductor
        .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
        .await;
    assert_eq!(after, before, "malformed staged input must be rejected before any persistence");
    assert!(context.is_open());

    staged.remove_related_holons("UnknownRelationship", vec![target]).unwrap();
    let result = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(&context),
                action: TransactionAction::Commit,
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("corrected Commit succeeds");
    let MapResult::Reference(response) = result else {
        panic!("Commit response");
    };
    assert_eq!(
        response.property_value(CorePropertyTypeName::CommitRequestStatus).unwrap(),
        Some("Complete".to_base_value())
    );
    assert!(staged.validation_findings().unwrap().is_empty());
    let corrected: (u32, u32) = backend
        .conductor
        .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
        .await;
    assert_eq!(corrected.0, before.0 + 1, "only the corrected candidate is persisted");
    runtime.session().archive_transaction(&context.tx_id()).unwrap();
    verify_update_relationship_cleanup(runtime, backend).await;
}

/// Invalid local input can be discarded after rejection without changing the
/// persistence scope selected by valid edits on an update.
async fn verify_update_relationship_cleanup(runtime: &Runtime, backend: &MockConductorConfig) {
    for new_version in [false, true] {
        let context = begin_transaction(runtime).await;
        let saved = saved_reference_by_key(runtime, &context, "Book.UndeclaredCommit.1").await;
        let result = runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: Arc::clone(&context),
                    action: TransactionAction::StageNewVersionFromId {
                        holon_id: saved.holon_id().unwrap(),
                    },
                }),
                ExecutionPolicy::default(),
            )
            .await
            .unwrap();
        let MapResult::Reference(HolonReference::Staged(mut staged)) = result else {
            panic!("staged update");
        };
        let target = saved_reference_by_key(runtime, &context, TITLE_PROPERTY_KEY).await;
        staged.add_related_holons(REFERENCES_PROPERTY, vec![target.clone()]).unwrap();
        if new_version {
            staged
                .with_property_value("Title", "Corrected version update".to_base_value())
                .unwrap();
        }
        let expected = if new_version {
            StagedState::ForUpdateNewVersion
        } else {
            StagedState::ForUpdateGraphOnly
        };
        assert!(staged.is_in_state(&context, expected.clone()).unwrap());
        for name in ["AuthorOf", "UnknownRelationship"] {
            staged.add_related_holons_ungoverned(name, vec![target.clone()]).unwrap();
        }
        let before: (u32, u32) = backend
            .conductor
            .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
            .await;
        let result = runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: Arc::clone(&context),
                    action: TransactionAction::Commit,
                }),
                ExecutionPolicy::default(),
            )
            .await
            .unwrap();
        let MapResult::Reference(response) = result else {
            panic!("Commit response");
        };
        assert_eq!(
            response.property_value(CorePropertyTypeName::CommitRequestStatus).unwrap(),
            Some("Rejected".to_base_value())
        );
        assert_eq!(staged.validation_state().unwrap(), ValidationState::Invalid);
        assert_eq!(staged.validation_findings().unwrap().len(), 2);
        let after: (u32, u32) = backend
            .conductor
            .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
            .await;
        assert_eq!(before, after);
        for name in ["AuthorOf", "UnknownRelationship"] {
            staged.remove_related_holons(name, vec![target.clone()]).unwrap();
            assert!(staged.related_holons(name).unwrap().read().unwrap().get_members().is_empty());
            assert!(staged.is_in_state(&context, expected.clone()).unwrap());
            assert!(matches!(
                staged.add_related_holons(name, vec![target.clone()]),
                Err(HolonError::DescriptorDeclarationNotFound { .. })
            ));
        }
        let result = runtime
            .execute_command(
                MapCommand::Transaction(TransactionCommand {
                    context: Arc::clone(&context),
                    action: TransactionAction::Commit,
                }),
                ExecutionPolicy::default(),
            )
            .await
            .unwrap();
        let MapResult::Reference(response) = result else {
            panic!("Commit response");
        };
        assert_eq!(
            response.property_value(CorePropertyTypeName::CommitRequestStatus).unwrap(),
            Some("Complete".to_base_value())
        );
        assert!(staged.validation_findings().unwrap().is_empty());
        let persisted: (u32, u32) = backend
            .conductor
            .call(&backend.cell.zome(PROBE_ZOME), "commit_write_counts_for_test", ())
            .await;
        assert_eq!(
            persisted.0,
            before.0 + u32::from(new_version),
            "cleanup must preserve node-version behavior"
        );
        runtime.session().archive_transaction(&context.tx_id()).unwrap();
    }
}

/// Builds a runtime over `backend`, keeping the same conductor handle the test uses for raw probe
/// and storage extern calls. Mirrors `init_test_runtime`, minus the fixture-transient import.
async fn runtime_over(backend: Arc<MockConductorConfig>) -> Runtime {
    let holon_service: Arc<dyn HolonServiceApi> =
        Arc::new(ClientHolonService::development_default());
    let dance_initiator = Arc::new(TrustChannel::new(backend));

    let space_manager = HolonSpaceManager::new_with_managers(
        Some(dance_initiator),
        holon_service,
        None,
        ServiceRoutingPolicy::Combined,
    );

    let session = Arc::new(RuntimeSession::new(Arc::clone(&space_manager), None));

    let runtime = Runtime::new(session);
    let bootstrap_context = begin_transaction(&runtime).await;
    bootstrap_context.enable_bootstrap_provisioning();
    bootstrap_context.stage_bootstrap_space().unwrap();
    runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(&bootstrap_context),
                action: TransactionAction::LoadHolons {
                    content_set: build_core_schema_bootstrap_content_set()
                        .expect("Core Schema bootstrap bundle must be available"),
                },
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("Core Schema bootstrap must succeed");
    runtime
        .session()
        .archive_transaction(&bootstrap_context.tx_id())
        .expect("bootstrap transaction must archive");

    runtime
}

async fn begin_transaction(runtime: &Runtime) -> Arc<TransactionContext> {
    let result = runtime
        .execute_command(
            MapCommand::Space(SpaceCommand::BeginTransaction),
            ExecutionPolicy::default(),
        )
        .await
        .expect("failed to begin transaction");

    let tx_id = match result {
        MapResult::TransactionCreated { tx_id } => tx_id,
        other => panic!("expected TransactionCreated, got {other:?}"),
    };

    runtime.session().get_transaction(&tx_id).expect("transaction must exist in session")
}

/// Loads one content set in its own transaction.
///
/// `LoadHolons` commits the transaction it runs in, so every load — and every command after the
/// last one — needs a fresh transaction rather than the one it just closed.
async fn load(runtime: &Runtime, content_set: ContentSet, label: &str) {
    let context = begin_transaction(runtime).await;
    let response = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context,
                action: TransactionAction::LoadHolons { content_set },
            }),
            ExecutionPolicy::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("{label} failed: {error:?}"));

    let MapResult::Reference(HolonReference::Transient(response)) = response else {
        panic!("{label} returned an unexpected load response");
    };
    let errors = response
        .property_value(&CorePropertyTypeName::ErrorCount.as_property_name())
        .unwrap_or_else(|error| panic!("{label} response could not read ErrorCount: {error:?}"));
    let error_messages = response
        .related_holons(&CoreRelationshipTypeName::HasLoadError)
        .ok()
        .and_then(|errors| errors.read().ok().map(|errors| errors.get_members().clone()))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|error| {
            error
                .property_value(&CorePropertyTypeName::ErrorMessage.as_property_name())
                .ok()
                .flatten()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        errors,
        Some(PropertyValue::IntegerValue(MapInteger(0))),
        "{label} reported loader errors: {error_messages:?}"
    );
    assert_eq!(
        response.property_value(CorePropertyTypeName::LoadCommitStatus).unwrap(),
        Some("Complete".to_base_value()),
        "{label} must persist successfully, not merely return zero operational errors"
    );
}

/// Resolves a committed holon by key through `GetAllHolons`.
async fn saved_reference_by_key(
    runtime: &Runtime,
    context: &Arc<TransactionContext>,
    key: &str,
) -> HolonReference {
    let result = runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand {
                context: Arc::clone(context),
                action: TransactionAction::GetAllHolons,
            }),
            ExecutionPolicy::default(),
        )
        .await
        .expect("get_all_holons failed");

    let collection = match result {
        MapResult::Collection(collection) => collection,
        other => panic!("expected Collection, got {other:?}"),
    };

    collection
        .get_by_key(&MapString(key.to_string()))
        .unwrap_or_else(|error| panic!("lookup of '{key}' failed: {error:?}"))
        .unwrap_or_else(|| panic!("no committed holon with key '{key}'"))
}

fn local_id_of(reference: &HolonReference) -> LocalId {
    reference.holon_id().expect("committed holon must have an id").local_id().clone()
}

/// Reads live SmartLinks straight from storage, bypassing the reference layer's caching.
async fn live_smartlinks(
    backend: &MockConductorConfig,
    source_id: &LocalId,
    relationship_name: &RelationshipName,
) -> Vec<SmartLink> {
    backend
        .conductor
        .call(
            &backend.cell.zome(ZOME),
            "smartlink_expand",
            (source_id.clone(), relationship_name.clone()),
        )
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn semantic_rejection_and_verified_preflight_abort_keep_the_book_editable() {
    let backend = setup_probe_enabled_conductor().await;
    let runtime = runtime_over(Arc::clone(&backend)).await;
    load(&runtime, build_book_person_inverse_content_set().unwrap(), "book/person schema load")
        .await;
    verify_loader_rejects_non_declared_relationship_input(&runtime, &backend).await;
    create_described_book(&runtime, &backend).await;
}
