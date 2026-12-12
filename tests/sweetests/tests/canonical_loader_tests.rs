//! Canonical loading crosses the real host/guest boundary through the ordinary command runtime.
use core_types::{ContentSet, FileData, HolonError};
use holons_core::agent_spaces::{stage_personal_agent, PersonalName};
use holons_core::core_shared_objects::transactions::TransactionContext;
use holons_core::dances::DanceInvocation;
use holons_core::{HolonReference, ReadableHolon, WritableHolon};
use holons_test::harness::helpers::{
    init_runtime_with_initiator, runtime_for_bootstrapped_space, setup_probe_enabled_conductor,
    SmartLinkTestControl,
};
use holons_test::DancesTestCase;
use map_commands_contract::{MapCommand, MapResult, TransactionAction, TransactionCommand};
use map_commands_runtime::{ExecutionPolicy, Runtime};
use std::sync::Arc;

mod persistence_client;

async fn command(
    runtime: &Runtime,
    context: &Arc<TransactionContext>,
    action: TransactionAction,
) -> Result<MapResult, core_types::HolonError> {
    runtime
        .execute_command(
            MapCommand::Transaction(TransactionCommand { context: context.clone(), action }),
            ExecutionPolicy::default(),
        )
        .await
}

async fn prepare(
    runtime: &Runtime,
    context: &Arc<TransactionContext>,
    contents: &str,
) -> HolonReference {
    let result = command(
        runtime,
        context,
        TransactionAction::PrepareHolons {
            content_set: ContentSet {
                files_to_load: vec![FileData {
                    filename: "canonical.json".into(),
                    raw_contents: contents.into(),
                }],
            },
        },
    )
    .await
    .unwrap();
    let MapResult::Reference(reference) = result else { panic!("expected prepared reference") };
    reference
}

fn invocation(
    context: &Arc<TransactionContext>,
    request: HolonReference,
    affording: Option<HolonReference>,
) -> DanceInvocation {
    let descriptor =
        context.lookup().get_saved_holon_by_key(&"DanceInvocation.HolonType".into()).unwrap();
    let mut invocation =
        context.mutation().new_holon(Some("canonical-load-invocation".into())).unwrap();
    invocation.with_descriptor(descriptor.into()).unwrap();
    invocation.with_property_value("DanceName", "LoadHolons").unwrap();
    invocation.add_related_holons("Request", vec![request]).unwrap();
    if let Some(affording) = affording {
        invocation.add_related_holons("AffordingHolon", vec![affording]).unwrap();
    }
    DanceInvocation::new(invocation.into()).unwrap()
}

fn string(reference: &HolonReference, property: &str) -> String {
    match reference.property_value(property).unwrap().unwrap() {
        base_types::BaseValue::StringValue(value) => value.0,
        other => panic!("expected string: {other:?}"),
    }
}

async fn new_context(runtime: &Runtime) -> Arc<TransactionContext> {
    let tx_id = runtime.session().begin_transaction().await.unwrap();
    runtime.session().get_transaction(&tx_id).unwrap()
}

// Waiting is test verification only; command acceptance never waits for backend persistence.
async fn save_usage_round(runtime: &Runtime, context: &Arc<TransactionContext>) {
    let result =
        command(runtime, context, TransactionAction::SubmitVisualizerUsageBatch).await.unwrap();
    let MapResult::Value(base_types::BaseValue::StringValue(batch_id)) = result else {
        panic!("Usage batch")
    };
    let started = std::time::Instant::now();
    loop {
        let MapResult::VisualizerUsagePersistence(status) = command(
            runtime,
            context,
            TransactionAction::GetVisualizerUsagePersistence { batch_id: batch_id.clone() },
        )
        .await
        .unwrap() else {
            panic!("save status")
        };
        match status.state.as_str() {
            "saved" => return,
            "queued" | "saving" => {}
            _ => panic!("Usage save failed: {:?}", status.error),
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(300), "Usage save timed out");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

async fn load_navigator_package(runtime: &Runtime) -> Arc<TransactionContext> {
    // Collection implementations are supplied by the Space Navigator package, not Core Schema.
    let package_context = new_context(runtime).await;
    let MapResult::Reference(package_response) = command(
        runtime,
        &package_context,
        TransactionAction::LoadHolons {
            content_set: ContentSet {
                files_to_load: vec![FileData {
                    filename: "space-navigator/schema.json".into(),
                    raw_contents: include_str!(
                        "../../../generated/house-troupe/space-navigator/imports/schema.json"
                    )
                    .into(),
                }],
            },
        },
    )
    .await
    .unwrap() else {
        panic!("package response")
    };
    assert_eq!(string(&package_response, "LoadCommitStatus"), "Complete");
    command(runtime, &package_context, TransactionAction::Dispose).await.unwrap();
    new_context(runtime).await
}

#[tokio::test(flavor = "multi_thread")]
async fn canonical_loader_preserves_authority_outcomes_and_isolation() {
    let backend = setup_probe_enabled_conductor().await;
    let control = SmartLinkTestControl::new(backend.clone());
    let (runtime, initial_tx) = init_runtime_with_initiator(
        &mut DancesTestCase::default(),
        Arc::new(holons_trust_channel::TrustChannel::new(backend.clone())),
    )
    .await;
    assert_scalar_array_loading(&runtime).await;
    // Personal configuration requires an established principal, independently of caller edits.
    let constitution = new_context(&runtime).await;
    let existing_space_id = constitution.get_space_holon().unwrap().unwrap().holon_id().unwrap();
    let person = stage_personal_agent(
        &constitution,
        PersonalName { last_name: "Canonical tester".into(), first_name: None, middle_name: None },
    )
    .unwrap();
    let MapResult::Reference(committed) =
        command(&runtime, &constitution, TransactionAction::Commit).await.unwrap()
    else {
        panic!("constitution Commit result")
    };
    assert_eq!(string(&committed, "CommitRequestStatus"), "Complete");
    let person_id = person.holon_id().unwrap();
    runtime.session().archive_transaction(&constitution.tx_id()).unwrap();
    let verify_space = new_context(&runtime).await;
    assert_eq!(
        verify_space
            .lookup()
            .get_saved_holon_by_key(&"MAP.CoreSchemaSpace".into())
            .expect("staging an Agent must preserve the existing Space's key")
            .holon_id(),
        existing_space_id.clone(),
    );
    runtime.session().archive_transaction(&verify_space.tx_id()).unwrap();
    // A declared collection target may classify descriptors rather than describe holon instances.
    let columns = new_context(&runtime).await;
    for key in [
        "PropertyType.TypeDescriptor",
        "DeclaredRelationshipType.RelationshipType",
        "RelationshipType.TypeDescriptor",
        "HolonSpace.HolonType",
    ] {
        let target = columns.lookup().get_saved_holon_by_key(&key.into()).unwrap().into();
        let result = runtime
            .execute_command(
                MapCommand::Holon(map_commands_contract::HolonCommand {
                    context: columns.clone(),
                    target,
                    action: map_commands_contract::HolonAction::Read(
                        map_commands_contract::ReadableHolonAction::GetCollectionElementProperties,
                    ),
                }),
                ExecutionPolicy::default(),
            )
            .await
            .unwrap();
        let MapResult::Collection(properties) = result else { panic!("collection properties") };
        assert_eq!(properties.get_members().is_empty(), key != "HolonSpace.HolonType");
    }
    runtime.session().archive_transaction(&columns.tx_id()).unwrap();
    let unrelated = runtime.session().get_transaction(&initial_tx).unwrap();
    let source = unrelated.mutation().new_holon(Some("unrelated-edit".into())).unwrap();
    let unrelated_staged = unrelated.mutation().stage_new_holon(source).unwrap();

    let discovery_context = load_navigator_package(&runtime).await;
    discovery_explanation_reads_existing_usage_without_committing(&runtime, discovery_context)
        .await;
    let context = new_context(&runtime).await;
    let saved = |key: &str| -> HolonReference {
        context.lookup().get_saved_holon_by_key(&key.into()).unwrap().into()
    };
    let contract = saved("NodeActions.Contract");
    for key in ["HolonInspector.VisualizerControlsSlot", "LoadHolonsResult.VisualizerControlsSlot"]
    {
        let slot = saved(key);
        assert!(slot
            .related_holons("UsesNodeActionsContract")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .contains(&contract));
        assert!(contract
            .related_holons("ContractForNodeActionsSlot")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .contains(&slot));
    }
    let standards = contract.related_holons("StandardNodeActions").unwrap();
    assert_eq!(standards.read().unwrap().get_members().len(), 4);
    for action in standards.read().unwrap().get_members() {
        assert!(action
            .related_holons("StandardActionOfNodeContract")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .contains(&contract));
    }
    let space = context.get_space_holon().unwrap().unwrap();
    let MapResult::VisualizerDiscovery(discovery) = command(
        &runtime,
        &context,
        TransactionAction::DiscoverVisualizers {
            request: map_commands_contract::VisualizerSelectionRequest {
                value_holder: None,
                subject: space.clone(),
                requested_kind: map_commands_contract::VisualizerKind::Node,
                owner: map_commands_contract::VisualizerOwner::Visualizer(saved(
                    "PathInspector.RootedNavigationVisualizer",
                )),
                slot: saved("PathInspector.RootNodeSlot"),
                theme: saved("Demo1.DeepOceanTheme"),
            },
            current_selection: Some(saved("HolonInspector.NodeVisualizer")),
            retain_evidence: true,
        },
    )
    .await
    .unwrap() else {
        panic!("discovery evidence")
    };
    let destination = new_context(&runtime).await;
    let MapResult::Reference(projection) = command(
        &runtime,
        &destination,
        TransactionAction::ProjectVisualizerDiscovery { snapshot: discovery.snapshot.unwrap() },
    )
    .await
    .unwrap() else {
        panic!("discovery projection")
    };
    assert_eq!(string(&projection, "DiscoveryStopReason"), "holon_type_boundary");
    let explorer_request = || map_commands_contract::VisualizerSelectionRequest {
        value_holder: None,
        subject: projection.clone(),
        requested_kind: map_commands_contract::VisualizerKind::Structure,
        owner: map_commands_contract::VisualizerOwner::Visualizer(saved(
            "VisualizerInspector.Visualizer",
        )),
        slot: saved("VisualizerInspector.DiscoveryExplorerSlot"),
        theme: saved("Demo1.DeepOceanTheme"),
    };
    let MapResult::VisualizerSelection(explorer) = command(
        &runtime,
        &destination,
        TransactionAction::SelectVisualizer { request: explorer_request() },
    )
    .await
    .unwrap() else {
        panic!("explorer selection")
    };
    assert_eq!(
        explorer.selected.holon_id().unwrap(),
        saved("DiscoveryTree.StructureVisualizer").holon_id().unwrap()
    );
    let usage = command(
        &runtime,
        &destination,
        TransactionAction::FindVisualizerUsage {
            request: explorer_request(),
            selected: explorer.selected.clone(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(usage, MapResult::None));
    let MapResult::VisualizerDiscovery(alternatives) = command(
        &runtime,
        &destination,
        TransactionAction::DiscoverVisualizers {
            request: explorer_request(),
            current_selection: Some(explorer.selected),
            retain_evidence: false,
        },
    )
    .await
    .unwrap() else {
        panic!("explorer alternatives")
    };
    for key in ["DiscoveryTree.StructureVisualizer", "DiscoveryLevels.StructureVisualizer"] {
        assert!(alternatives.candidates.iter().any(|candidate| candidate.visualizer == saved(key)
            && candidate.assessment == map_commands_contract::VisualizerAssessment::Viable));
        command(
            &runtime,
            &destination,
            TransactionAction::ChooseVisualizer {
                request: explorer_request(),
                candidate: saved(key),
            },
        )
        .await
        .unwrap();
    }
    command(&runtime, &destination, TransactionAction::Dispose).await.unwrap();
    command(&runtime, &context, TransactionAction::CheckLoadTarget { space: space.clone() })
        .await
        .unwrap();
    for (kind, subject, parent, slot, expected) in [
        (
            map_commands_contract::VisualizerKind::Node,
            space.clone(),
            "PathInspector.RootedNavigationVisualizer",
            "PathInspector.RootNodeSlot",
            "HolonInspector.NodeVisualizer",
        ),
        (
            map_commands_contract::VisualizerKind::ActionBar,
            space.clone(),
            "HolonInspector.NodeVisualizer",
            "HolonInspector.ActionsSlot",
            "GenericActions.ActionBarVisualizer",
        ),
    ] {
        let selection_request = || map_commands_contract::VisualizerSelectionRequest {
            value_holder: None,
            subject: subject.clone(),
            requested_kind: kind,
            owner: map_commands_contract::VisualizerOwner::Visualizer(saved(parent)),
            theme: saved("Demo1.DeepOceanTheme"),
            slot: saved(slot),
        };
        let MapResult::VisualizerSelection(selection) = command(
            &runtime,
            &context,
            TransactionAction::SelectVisualizer { request: selection_request() },
        )
        .await
        .unwrap() else {
            panic!("selection")
        };
        assert_eq!(selection.selected.holon_id().unwrap(), saved(expected).holon_id().unwrap());
        let MapResult::VisualizerDiscovery(discovery) = command(
            &runtime,
            &context,
            TransactionAction::DiscoverVisualizers {
                request: selection_request(),
                current_selection: Some(selection.selected.clone()),
                retain_evidence: false,
            },
        )
        .await
        .unwrap() else {
            panic!("discovery")
        };
        assert_eq!(
            discovery.current_selection.unwrap().assessment,
            map_commands_contract::VisualizerAssessment::Viable
        );
        assert!(discovery
            .candidates
            .iter()
            .any(|candidate| candidate.visualizer == selection.selected
                && !candidate.declared_on.is_empty()));
        if kind == map_commands_contract::VisualizerKind::ActionBar {
            let wrong_role = "NodeTitleBar.TitleBarVisualizer";
            assert!(
                command(
                    &runtime,
                    &context,
                    TransactionAction::ChooseVisualizer {
                        request: selection_request(),
                        candidate: saved(wrong_role),
                    },
                )
                .await
                .is_err(),
                "A TitleBar without PresentActions must not fulfill an ActionBar slot"
            );
        }
        if kind == map_commands_contract::VisualizerKind::Node {
            for key in ["HolonInspector.NodeVisualizer"] {
                assert!(discovery
                    .candidates
                    .iter()
                    .any(|candidate| candidate.visualizer == saved(key)
                        && candidate.assessment
                            == map_commands_contract::VisualizerAssessment::Viable));
                command(
                    &runtime,
                    &context,
                    TransactionAction::ChooseVisualizer {
                        request: selection_request(),
                        candidate: saved(key),
                    },
                )
                .await
                .unwrap();
                let mut invocation = context
                    .mutation()
                    .new_holon(Some("materialize-node-alternative".into()))
                    .unwrap();
                invocation.with_descriptor(saved("DanceInvocation.HolonType")).unwrap();
                invocation.with_property_value("DanceName", "MaterializeVisualizer").unwrap();
                invocation.add_related_holons("AffordingHolon", vec![saved(key)]).unwrap();
                let MapResult::Reference(response) = command(
                    &runtime,
                    &context,
                    TransactionAction::DanceV2 {
                        invocation: DanceInvocation::new(invocation.into()).unwrap(),
                    },
                )
                .await
                .unwrap() else {
                    panic!("materialized Node")
                };
                let bodies = response.related_holons("ResponseBody").unwrap();
                let projection = bodies.read().unwrap().get_members()[0].clone();
                let handle = string(&projection, "VisualizerArtifactHandle");
                assert!(matches!(
                    command(
                        &runtime,
                        &context,
                        TransactionAction::FetchArtifact { handle: handle.into() }
                    )
                    .await
                    .unwrap(),
                    MapResult::Value(base_types::BaseValue::BytesValue(_))
                ));
            }
        }
        let MapResult::VisualizerSelection(explicit) = command(
            &runtime,
            &context,
            TransactionAction::ChooseVisualizer {
                request: selection_request(),
                candidate: selection.selected.clone(),
            },
        )
        .await
        .unwrap() else {
            panic!("explicit choice")
        };
        assert_eq!(explicit.selected, selection.selected);

        // A live Usage renders before its independent batch commits, preserving caller edits.
        let usage_context = new_context(&runtime).await;
        let edit =
            usage_context.mutation().new_holon(Some("pending-usage-caller-edit".into())).unwrap();
        usage_context.mutation().stage_new_holon(edit).unwrap();
        command(&runtime, &usage_context, TransactionAction::BeginVisualizerUsageBatch)
            .await
            .unwrap();
        let MapResult::VisualizerUsageSelection(usage) = command(
            &runtime,
            &usage_context,
            TransactionAction::SelectVisualizerUsage {
                request: selection_request(),
                selected: selection.selected.clone(),
                usage: None,
            },
        )
        .await
        .unwrap() else {
            panic!("usage selection")
        };
        assert!(matches!(usage.usage, HolonReference::Transient(_)));
        assert!(usage_context.is_open());
        assert_eq!(usage_context.lookup().staged_count().unwrap(), 1);
        for name in [
            "PropertySalienceOverrides",
            "RelationshipSalienceOverrides",
            "ActionSalienceOverrides",
            "ActionGroupOverrides",
            "SelectedForSlot",
        ] {
            assert!(usage
                .usage
                .related_holons_with_hint(name, holons_core::RelationshipReadHint::RequireFresh)
                .unwrap()
                .read()
                .unwrap()
                .get_members()
                .is_empty());
        }
        command(
            &runtime,
            &usage_context,
            TransactionAction::RecordVisualizerUse {
                request: selection_request(),
                selected: selection.selected.clone(),
                usage: usage.usage.clone(),
                origin: map_commands_contract::VisualizerChoiceOrigin::Explicit,
                report: map_commands_contract::VisualizerUseReport {
                    session: usage.report_session.clone(),
                    occurrence_id: format!("canonical-{slot}"),
                    sequence: 1,
                },
            },
        )
        .await
        .unwrap();
        save_usage_round(&runtime, &usage_context).await;
        let MapResult::VisualizerUsageSelection(persisted) = command(
            &runtime,
            &usage_context,
            TransactionAction::FindVisualizerUsage {
                request: selection_request(),
                selected: selection.selected.clone(),
            },
        )
        .await
        .unwrap() else {
            panic!("saved Usage")
        };
        let owners = persisted.usage.related_holons("UsageForAgent").unwrap();
        let owners = owners.read().unwrap().get_members().clone();
        assert_eq!(owners.len(), 1);
        assert_eq!(owners[0].holon_id().unwrap(), person_id);
        let slot = saved(slot);
        let selected_usages = slot
            .related_holons_with_hint(
                "HasSelectedUsage",
                holons_core::RelationshipReadHint::RequireFresh,
            )
            .unwrap();
        assert!(selected_usages.read().unwrap().get_members().contains(&persisted.usage));
        let preferences = slot
            .related_holons_with_hint(
                "HasScopedVisualizerPreference",
                holons_core::RelationshipReadHint::RequireFresh,
            )
            .unwrap();
        let preferences = preferences.read().unwrap().get_members().clone();
        assert!(preferences.iter().any(|preference| preference
            .related_holons("PreferredUsage")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .contains(&persisted.usage)));
        command(&runtime, &usage_context, TransactionAction::BeginVisualizerUsageBatch)
            .await
            .unwrap();
        let MapResult::VisualizerUsageSelection(reused) = command(
            &runtime,
            &usage_context,
            TransactionAction::SelectVisualizerUsage {
                request: selection_request(),
                selected: selection.selected.clone(),
                usage: None,
            },
        )
        .await
        .unwrap() else {
            panic!("usage reuse")
        };
        assert!(!reused.initialized);
        assert_eq!(reused.usage, usage.usage);
        assert_eq!(usage_context.lookup().staged_count().unwrap(), 1);
        save_usage_round(&runtime, &usage_context).await;
        command(&runtime, &usage_context, TransactionAction::Dispose).await.unwrap();
    }
    // Assert the authored forward edge and its committed inverse at the consuming seam.
    let load_visualizer_type = saved("LoadHolons.ActionVisualizerType");
    let load_visualizer = saved("LoadHolons.ActionVisualizer");
    for slot_key in ["LoadHolons.DiagnosticsSlot", "LoadHolons.CommittedHolonsSlot"] {
        let slot = saved(slot_key);
        assert!(load_visualizer_type
            .related_holons("HasSlot")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .contains(&slot));
        assert!(slot
            .related_holons("SlotForVisualizer")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .contains(&load_visualizer_type));
        let MapResult::VisualizerSelection(selection) = command(
            &runtime,
            &context,
            TransactionAction::SelectCollectionVisualizer {
                collection: map_commands_contract::DescribedHolonCollection {
                    members: holons_core::HolonCollection::new_transient(),
                    element_type: saved(if slot_key == "LoadHolons.DiagnosticsSlot" {
                        "LoadDiagnostic.Projection"
                    } else {
                        "DanceImplementation.HolonType"
                    }),
                },
                parent_visualizer: load_visualizer.clone(),
                slot,
            },
        )
        .await
        .unwrap() else {
            panic!("collection selection")
        };
        assert_eq!(
            selection.selected.holon_id().unwrap(),
            saved("TableCollectionVisualizer.CollectionVisualizer").holon_id().unwrap()
        );
    }
    let load_dance = saved("LoadHolons.DanceType");
    assert!(load_visualizer
        .related_holons("ApplicableToType")
        .unwrap()
        .read()
        .unwrap()
        .get_members()
        .contains(&load_dance));
    assert!(load_dance
        .related_holons("HasApplicableVisualizer")
        .unwrap()
        .read()
        .unwrap()
        .get_members()
        .contains(&load_visualizer));
    let request = prepare(&runtime, &context, r#"{"holons":[]}"#).await;
    let missing = invocation(&context, request.clone(), None);
    // The guest refuses the invocation before writing, so LoadHolons reports a verified abort.
    let guest_error = context.initiate_invocation(missing.clone()).await.unwrap_err();
    assert!(
        matches!(&guest_error, HolonError::CommitAborted { error, candidate: None }
            if matches!(**error, HolonError::MissingRequiredRelationship { .. })),
        "{guest_error:?}"
    );
    assert!(context.is_open());
    assert!(command(&runtime, &context, TransactionAction::DanceV2 { invocation: missing })
        .await
        .is_err());
    let invalid_subject: HolonReference =
        context.mutation().new_holon(Some("not-a-space".into())).unwrap().into();
    let invalid = invocation(&context, request.clone(), Some(invalid_subject));
    assert!(command(&runtime, &context, TransactionAction::DanceV2 { invocation: invalid })
        .await
        .is_err());
    let wrong_descriptor =
        context.lookup().get_saved_holon_by_key(&"DanceInvocation.HolonType".into()).unwrap();
    let mut wrong_request = context.mutation().new_holon(Some("wrong-request".into())).unwrap();
    wrong_request.with_descriptor(wrong_descriptor.into()).unwrap();
    let wrong = invocation(&context, wrong_request.into(), context.get_space_holon().unwrap());
    assert!(matches!(
        command(&runtime, &context, TransactionAction::DanceV2 { invocation: wrong }).await,
        Err(core_types::HolonError::WrongDescriptorKind { .. })
    ));
    assert!(context.staged_references().unwrap().is_empty());
    let space = context.get_space_holon().unwrap();
    let empty = invocation(&context, request, space);
    let MapResult::Reference(response) =
        command(&runtime, &context, TransactionAction::DanceV2 { invocation: empty.clone() })
            .await
            .unwrap()
    else {
        panic!("response")
    };
    assert_eq!(string(&response, "LoadCommitStatus"), "Skipped");
    assert!(context.is_open());
    assert!(command(&runtime, &context, TransactionAction::DanceV2 { invocation: empty })
        .await
        .is_err());
    command(&runtime, &context, TransactionAction::Dispose).await.unwrap();
    assert!(runtime.session().get_transaction(&context.tx_id()).is_err());

    for (contents, expected_status) in [
        // A Core component referencing a Dance-schema property without a declared
        // dependency. DS-SCHEMA-002 is unbound until SchemaDependency restores
        // holon-local dependency coverage, so the load currently commits. Once it is
        // re-bound, this case should be Rejected with the finding attached to the
        // staged descriptor, and the unattached-finding branch below must follow.
        (
            r#"{"holons":[{"key":"Unattached.HolonType","type":"MetaHolonType.MetaTypeDescriptor","properties":{"TypeName":"Unattached","TypeNamePlural":"UnattachedTypes","DisplayName":"Unattached","DisplayNamePlural":"Unattached types","Description":"Unattached finding fixture"},"relationships":[{"name":"Extends","target":{"$ref":"HolonType.TypeDescriptor"}},{"name":"ComponentOf","target":{"$ref":"MAP Core Schema-v0.0.12"}},{"name":"InstanceProperties","target":{"$ref":"DanceDescription.PropertyType"}}]}]}"#,
            "Complete",
        ),
        (r#"{"holons":[{"key":"missing-target","type":"DoesNotExist.HolonType"}]}"#, "Skipped"),
        (
            r#"{"holons":[{"key":"Rejected.DanceImplementation","type":"DanceImplementation.HolonType","properties":{"ImplementationName":"Rejected","Undeclared":true},"relationships":[{"name":"ForDance","target":{"$ref":"LoadHolons.DanceType"}}]}]}"#,
            "Rejected",
        ),
        (
            r#"{"holons":[{"key":"Imported.DanceImplementation","type":"DanceImplementation.HolonType","properties":{"ImplementationName":"Imported"},"relationships":[{"name":"ForDance","target":{"$ref":"QueryDance.DanceType"}}]}]}"#,
            "Complete",
        ),
    ] {
        let context = new_context(&runtime).await;
        let request = prepare(&runtime, &context, contents).await;
        let invocation = invocation(&context, request, context.get_space_holon().unwrap());
        let result =
            command(&runtime, &context, TransactionAction::DanceV2 { invocation }).await.unwrap();
        let MapResult::Reference(response) = result else { panic!("expected response") };
        assert_eq!(string(&response, "LoadCommitStatus"), expected_status);
        assert_eq!(context.is_open(), expected_status != "Complete");
        let committed = assert_committed_review(&runtime, &context).await;
        assert_eq!(committed, if expected_status == "Complete" { 1 } else { 0 });

        if expected_status == "Rejected" {
            let commits = response
                .related_holons("LoadCommitResponse")
                .unwrap()
                .read()
                .unwrap()
                .get_members()
                .clone();
            assert_eq!(commits.len(), 1);
            let commit = &commits[0];
            assert_eq!(
                commit.holon_descriptor().unwrap().header().type_name().unwrap().0,
                "CommitResponse"
            );
            let subjects = commit
                .related_holons("RejectedHolons")
                .unwrap()
                .read()
                .unwrap()
                .get_members()
                .clone();
            let unattached = commit
                .related_holons("HasValidationFinding")
                .unwrap()
                .read()
                .unwrap()
                .get_members()
                .clone();
            let mut finding_count = unattached.len();
            for subject in &subjects {
                let result = runtime
                    .execute_command(
                        MapCommand::Holon(map_commands_contract::HolonCommand {
                            context: context.clone(),
                            target: subject.clone(),
                            action: map_commands_contract::HolonAction::Read(
                                map_commands_contract::ReadableHolonAction::GetValidationFindings,
                            ),
                        }),
                        ExecutionPolicy::default(),
                    )
                    .await
                    .unwrap();
                let MapResult::ValidationFindings(findings) = result else {
                    panic!("validation findings")
                };
                assert!(!findings.is_empty());
                assert!(findings.iter().all(|finding| !finding.message.is_empty()));
                finding_count += findings.len();
            }
            assert_eq!(
                response.property_value("ValidationViolationCount").unwrap(),
                Some(base_types::BaseValue::IntegerValue(base_types::MapInteger(
                    finding_count as i64
                )))
            );
            let diagnostics = response
                .related_holons("HasDiagnostic")
                .unwrap()
                .read()
                .unwrap()
                .get_members()
                .clone();
            assert_eq!(diagnostics.len(), finding_count);
            for diagnostic in diagnostics {
                assert!(matches!(diagnostic, HolonReference::Transient(_)));
                assert_eq!(
                    diagnostic.holon_descriptor().unwrap().header().type_name().unwrap().0,
                    "LoadDiagnostic"
                );
                assert!(diagnostic.property_value("Message").unwrap().is_some());
                let evidence = diagnostic
                    .related_holons("DiagnosticEvidence")
                    .unwrap()
                    .read()
                    .unwrap()
                    .get_members()
                    .clone();
                assert_eq!(evidence.len(), 1);
                assert!(subjects.contains(&evidence[0]) || unattached.contains(&evidence[0]));
                let affected = diagnostic
                    .related_holons("DiagnosticSubject")
                    .unwrap()
                    .read()
                    .unwrap()
                    .get_members()
                    .clone();
                if subjects.contains(&evidence[0]) {
                    assert_eq!(affected, evidence);
                    assert_eq!(
                        string(&diagnostic, "DiagnosticCategory"),
                        "Staged validation finding"
                    );
                } else {
                    assert!(affected.is_empty());
                    assert_eq!(
                        string(&diagnostic, "DiagnosticCategory"),
                        "Unattached validation finding"
                    );
                }
            }
            if contents.contains("Unattached.HolonType") {
                assert!(
                    !unattached.is_empty(),
                    "unstaged Schema findings must survive the loader response"
                );
                assert!(unattached
                    .iter()
                    .all(|finding| finding.property_value("Message").unwrap().is_some()));
            } else {
                let sources = response
                    .related_holons("HasValidationSource")
                    .unwrap()
                    .read()
                    .unwrap()
                    .get_members()
                    .clone();
                assert_eq!(sources.len(), 1);
                assert_eq!(string(&sources[0], "Filename"), "canonical.json");
                assert!(sources[0]
                    .related_holons("ValidationSourceSubject")
                    .unwrap()
                    .read()
                    .unwrap()
                    .get_members()
                    .contains(&subjects[0]));
            }
            assert!(
                matches!(response.property_value("ValidationViolationCount").unwrap(), Some(base_types::BaseValue::IntegerValue(value)) if value.0 > 0)
            );
            assert!(
                matches!(response.property_value("ErrorCount").unwrap(), Some(base_types::BaseValue::IntegerValue(value)) if value.0 == 0)
            );
        }
        if expected_status == "Skipped" {
            assert!(!response
                .related_holons("HasLoadError")
                .unwrap()
                .read()
                .unwrap()
                .get_members()
                .is_empty());
        }
        assert_eq!(
            response.holon_descriptor().unwrap().header().type_name().unwrap().0,
            "HolonLoadResponse"
        );
        assert!(response
            .related_holons("ResponseBody")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .is_empty());
        assert!(!context.staged_references().unwrap().is_empty());
        command(&runtime, &context, TransactionAction::Dispose).await.unwrap();
        assert!(runtime.session().get_transaction(&context.tx_id()).is_err());
        // Selected by content, not status: these reads are specific to the imported implementation.
        if contents.contains("Imported.DanceImplementation") {
            let review = new_context(&runtime).await;
            let saved = review
                .lookup()
                .get_saved_holon_by_key(&"Imported.DanceImplementation".into())
                .unwrap();
            assert_eq!(string(&saved.into(), "ImplementationName"), "Imported");
            let descriptor =
                review.lookup().get_saved_holon_by_key(&"LoadHolons.DanceType".into()).unwrap();
            assert!(descriptor
                .related_holons("HasImplementation")
                .unwrap()
                .read()
                .unwrap()
                .get_members()
                .iter()
                .any(|implementation| implementation
                    .key()
                    .unwrap()
                    .as_ref()
                    .map(|k| k.0.as_str())
                    == Some("LoadHolons.DanceImplementation")));
        }
    }
    // Use the application websocket and the legacy alias of the outer zome adapter.
    let client = persistence_client::app_client(&backend, "dance").await;
    let runtime = runtime_for_bootstrapped_space(
        Arc::new(holons_trust_channel::TrustChannel::new(client.clone())),
        existing_space_id.clone(),
    );
    // Use the existing isolated probe to force a real persistence failure after validation.
    // The loader still executes through production ingress and the ordinary controller.
    let schema_context = new_context(&runtime).await;
    let MapResult::Reference(schema_request) = command(
        &runtime,
        &schema_context,
        TransactionAction::PrepareHolons {
            content_set: holons_test::harness::helpers::build_book_person_inverse_content_set()
                .unwrap(),
        },
    )
    .await
    .unwrap() else {
        panic!("schema request")
    };
    let schema_invocation =
        invocation(&schema_context, schema_request, schema_context.get_space_holon().unwrap());
    let MapResult::Reference(schema_response) = command(
        &runtime,
        &schema_context,
        TransactionAction::DanceV2 { invocation: schema_invocation },
    )
    .await
    .unwrap() else {
        panic!("schema response")
    };
    assert_eq!(string(&schema_response, "LoadCommitStatus"), "Complete");
    let creation_context = new_context(&runtime).await;
    let book_request = prepare(&runtime, &creation_context, r#"{"holons":[{"key":"Book.CanonicalFailure","type":"Book.HolonType","properties":{"Title":"Book.CanonicalFailure"}}]}"#).await;
    let book_invocation =
        invocation(&creation_context, book_request, creation_context.get_space_holon().unwrap());
    let MapResult::Reference(book_response) = command(
        &runtime,
        &creation_context,
        TransactionAction::DanceV2 { invocation: book_invocation },
    )
    .await
    .unwrap() else {
        panic!("book response")
    };
    assert_eq!(string(&book_response, "LoadCommitStatus"), "Complete");
    let context = new_context(&runtime).await;
    let book = context.lookup().get_saved_holon_by_key(&"Book.CanonicalFailure".into()).unwrap();
    let title = context.lookup().get_saved_holon_by_key(&"Title.PropertyType".into()).unwrap();
    let source_id = book.holon_id().local_id().clone();
    let target_id = title.holon_id().local_id().clone();
    let mut staged = context.mutation().stage_new_version(book).unwrap();
    staged.add_related_holons("ReferencesProperty", vec![title.into()]).unwrap();
    let tag = core_types::encode_smartlink_tag(&core_types::SmartLinkTagInput {
        target_id: core_types::HolonId::Local(target_id.clone()),
        relationship_name: core_types::RelationshipName("ReferencesProperty".into()),
        canonical_key: core_types::CanonicalKey::new("stale-key").unwrap(),
        occurrence_id: None,
        relationship_property_values: Default::default(),
        target_property_cache_candidates: Vec::new(),
    })
    .unwrap();
    let planted = control.plant_stale_link(source_id.clone(), target_id, tag).await;
    let request = prepare(&runtime, &context, r#"{"holons":[{"key":"Atomic.DanceImplementation","type":"DanceImplementation.HolonType","properties":{"ImplementationName":"Atomic"},"relationships":[{"name":"ForDance","target":{"$ref":"QueryDance.DanceType"}}]}]}"#).await;
    let invocation = invocation(&context, request, context.get_space_holon().unwrap());
    let before = control.action_counts().await;
    let pre_call =
        holons_boundary::session_state::SessionStateWire::from_context(&context).unwrap();
    let failure =
        command(&runtime, &context, TransactionAction::DanceV2 { invocation: invocation.clone() })
            .await
            .unwrap_err();
    assert!(matches!(failure, HolonError::CommitAborted { error, candidate: Some(id) }
        if matches!(*error, HolonError::CommitFailure(_)) && id == staged.temporary_id().0.to_string()));
    assert_eq!(control.action_counts().await, before);
    assert!(context.is_open());
    assert_eq!(
        holons_boundary::session_state::SessionStateWire::from_context(&context).unwrap(),
        pre_call
    );
    let observer = new_context(&runtime).await;
    assert!(matches!(
        observer.lookup().get_saved_holon_by_key(&"Atomic.DanceImplementation".into()),
        Err(HolonError::HolonNotFound(_))
    ));
    assert_eq!(control.delete_link(planted).await, core_types::DeleteSmartLinkOutcome::Deleted);

    let MapResult::Reference(response) =
        command(&runtime, &context, TransactionAction::DanceV2 { invocation: invocation.clone() })
            .await
            .unwrap()
    else {
        panic!("response after resubmission")
    };
    assert_eq!(string(&response, "LoadCommitStatus"), "Complete");
    assert!(assert_committed_review(&runtime, &context).await > 0);
    assert!(command(&runtime, &context, TransactionAction::DanceV2 { invocation }).await.is_err());

    let corrupt_runtime = runtime_for_bootstrapped_space(
        Arc::new(holons_trust_channel::TrustChannel::new(Arc::new(
            persistence_client::MissingPersistenceResult(client),
        ))),
        existing_space_id,
    );
    let corrupt = new_context(&corrupt_runtime).await;
    let request = prepare(&corrupt_runtime, &corrupt, r#"{"holons":[]}"#).await;
    let load = self::invocation(&corrupt, request.clone(), corrupt.get_space_holon().unwrap());
    let retained_count = corrupt.lookup().transient_count().unwrap();
    assert!(matches!(
        command(
            &corrupt_runtime,
            &corrupt,
            TransactionAction::DanceV2 { invocation: load.clone() }
        )
        .await,
        Err(HolonError::PersistenceOutcomeUnknown(_))
    ));
    assert_eq!(corrupt.lookup().transient_count().unwrap(), retained_count);
    assert!(request.key().is_ok());
    assert!(matches!(
        command(&corrupt_runtime, &corrupt, TransactionAction::DanceV2 { invocation: load }).await,
        Err(HolonError::TransactionNotOpen { .. })
    ));
    command(&corrupt_runtime, &corrupt, TransactionAction::Dispose).await.unwrap();

    assert!(unrelated.is_open());
    assert!(unrelated_staged.holon_id().is_err());
}

/// Read the exact Saved set in a fresh context, without carrying staged properties across.
async fn assert_committed_review(runtime: &Runtime, loader: &Arc<TransactionContext>) -> usize {
    let MapResult::Collection(members) =
        command(runtime, loader, TransactionAction::GetCommittedHolons).await.unwrap()
    else {
        panic!("committed collection")
    };
    let review = new_context(runtime).await;
    command(
        runtime,
        &review,
        TransactionAction::CheckLoadTarget {
            space: HolonReference::smart_from_id(
                review.space_read_handle(),
                loader.get_space_holon().unwrap().unwrap().holon_id().unwrap(),
            ),
        },
    )
    .await
    .unwrap();
    assert!(review.staged_references().unwrap().is_empty());
    for member in members.get_members() {
        let id = member.holon_id().unwrap();
        let saved = HolonReference::smart_from_id(review.space_read_handle(), id.clone());
        assert_eq!(saved.holon_id().unwrap(), id);
        assert!(saved.key().is_ok(), "saved key retrieval");
        assert!(!saved
            .related_holons("DescribedBy")
            .unwrap()
            .read()
            .unwrap()
            .get_members()
            .is_empty());
    }
    let count = members.get_members().len();
    command(runtime, &review, TransactionAction::Dispose).await.unwrap();
    assert!(runtime.session().get_transaction(&review.tx_id()).is_err());
    count
}

/// Read-only discovery runs before the suite authors any VisualizerUsage records.
async fn discovery_explanation_reads_existing_usage_without_committing(
    runtime: &Runtime,
    context: Arc<TransactionContext>,
) {
    let saved = |key: &str| -> HolonReference {
        context.lookup().get_saved_holon_by_key(&key.into()).unwrap().into()
    };
    let space = context.get_space_holon().unwrap().unwrap();
    let MapResult::VisualizerDiscovery(discovery) = command(
        &runtime,
        &context,
        TransactionAction::DiscoverVisualizers {
            request: map_commands_contract::VisualizerSelectionRequest {
                value_holder: None,
                subject: space,
                requested_kind: map_commands_contract::VisualizerKind::Node,
                owner: map_commands_contract::VisualizerOwner::Visualizer(saved(
                    "PathInspector.RootedNavigationVisualizer",
                )),
                slot: saved("PathInspector.RootNodeSlot"),
                theme: saved("Demo1.DeepOceanTheme"),
            },
            current_selection: Some(saved("HolonInspector.NodeVisualizer")),
            retain_evidence: true,
        },
    )
    .await
    .unwrap() else {
        panic!("discovery")
    };
    assert_eq!(discovery.candidates.len(), 1, "Other slot kinds must not enter Node discovery");
    let destination = new_context(&runtime).await;
    let MapResult::Reference(subject) = command(
        &runtime,
        &destination,
        TransactionAction::ProjectVisualizerDiscovery { snapshot: discovery.snapshot.unwrap() },
    )
    .await
    .unwrap() else {
        panic!("projection")
    };
    let request = map_commands_contract::VisualizerSelectionRequest {
        value_holder: None,
        subject,
        requested_kind: map_commands_contract::VisualizerKind::Structure,
        owner: map_commands_contract::VisualizerOwner::Visualizer(saved(
            "VisualizerInspector.Visualizer",
        )),
        slot: saved("VisualizerInspector.DiscoveryExplorerSlot"),
        theme: saved("Demo1.DeepOceanTheme"),
    };
    let MapResult::VisualizerSelection(selected) = command(
        &runtime,
        &destination,
        TransactionAction::SelectVisualizer { request: request.clone() },
    )
    .await
    .unwrap() else {
        panic!("Structure selection")
    };
    for _ in 0..2 {
        let started = std::time::Instant::now();
        let usage = command(
            &runtime,
            &destination,
            TransactionAction::FindVisualizerUsage {
                request: request.clone(),
                selected: selected.selected.clone(),
            },
        )
        .await
        .unwrap();
        eprintln!("Read-only explorer usage lookup: {:?}", started.elapsed());
        assert!(
            matches!(usage, MapResult::None),
            "Opening the explanation must not initialize a saved usage"
        );
    }
    // The discovery subject is transient: its recursive explanation must stay
    // in the owning semantic context rather than cross a transaction boundary.
    let MapResult::VisualizerDiscovery(nested) = command(
        &runtime,
        &destination,
        TransactionAction::DiscoverVisualizers {
            request: request.clone(),
            current_selection: Some(selected.selected.clone()),
            retain_evidence: true,
        },
    )
    .await
    .unwrap() else {
        panic!("nested discovery")
    };
    assert_eq!(nested.candidates.len(), 2, "Only discovery explorer participants are eligible");
    assert!(nested.candidates.iter().all(
        |candidate| candidate.assessment == map_commands_contract::VisualizerAssessment::Viable
    ));
    assert!(
        command(
            &runtime,
            &destination,
            TransactionAction::ChooseVisualizer {
                request: request.clone(),
                candidate: saved("PathInspector.RootedNavigationVisualizer"),
            }
        )
        .await
        .is_err(),
        "Rooted navigation cannot fulfill the discovery explorer contract"
    );
    let MapResult::Reference(nested_subject) = command(
        &runtime,
        &destination,
        TransactionAction::ProjectVisualizerDiscovery { snapshot: nested.snapshot.unwrap() },
    )
    .await
    .unwrap() else {
        panic!("nested projection")
    };
    let subjects = nested_subject.related_holons("DiscoverySubject").unwrap();
    assert_eq!(subjects.read().unwrap().get_by_index(0).unwrap(), request.subject);
    command(&runtime, &destination, TransactionAction::Dispose).await.unwrap();
    command(&runtime, &context, TransactionAction::Dispose).await.unwrap();
}

/// Loads explicitly typed source arrays through production commands, then reads them from a fresh Session.
async fn assert_scalar_array_loading(runtime: &Runtime) {
    use base_types::{BaseValue, MapBoolean, MapBytes, MapEnumValue, MapInteger, ValueArray};
    use holons_core::HolonSpaceBehavior;
    // The type definitions below do not exist in this space yet. Prepare must still
    // construct final native values and defaults before any staging or resolution.
    let parsing = new_context(runtime).await;
    let prepared = prepare(
        runtime,
        &parsing,
        include_str!("../../../generated/json-imports/test/value-arrays.json"),
    )
    .await;
    let bundles =
        prepared.related_holons("Contains").unwrap().read().unwrap().get_members().clone();
    let members =
        bundles[0].related_holons("BundleMembers").unwrap().read().unwrap().get_members().clone();
    let default = members
        .iter()
        .find(|h| h.key().unwrap().is_some_and(|k| k.0 == "ArrayBindings.PropertyType"))
        .unwrap();
    assert_eq!(
        default.property_value("DefaultValue").unwrap(),
        Some(BaseValue::ArrayValue(ValueArray::Enum(vec![
            MapEnumValue("Version".into()),
            MapEnumValue("Lineage".into())
        ])))
    );
    let sample =
        members.iter().find(|h| h.key().unwrap().is_some_and(|k| k.0 == "ArraySample")).unwrap();
    assert_eq!(
        sample.property_value("ArrayDigest").unwrap(),
        Some(BaseValue::BytesValue(MapBytes(vec![1, 2, 255])))
    );
    assert!(parsing.staged_references().unwrap().is_empty());
    command(runtime, &parsing, TransactionAction::Dispose).await.unwrap();
    let context = new_context(runtime).await;
    let MapResult::Reference(response) = command(
        runtime,
        &context,
        TransactionAction::LoadHolons {
            content_set: ContentSet {
                files_to_load: vec![FileData {
                    filename: "value-arrays.json".into(),
                    raw_contents: include_str!(
                        "../../../generated/json-imports/test/value-arrays.json"
                    )
                    .into(),
                }],
            },
        },
    )
    .await
    .unwrap() else {
        panic!("loader response");
    };
    assert_eq!(string(&response, "LoadCommitStatus"), "Complete", "{:?}", response.into_model());
    let space_id = context.get_space_holon().unwrap().unwrap().holon_id().unwrap();
    let observer = holons_test::runtime_for_bootstrapped_space(
        runtime.session().space_manager().get_dance_initiator().unwrap(),
        space_id,
    );
    let fresh = new_context(&observer).await;
    let record = fresh.lookup().get_saved_holon_by_key(&"ArraySample".into()).unwrap();
    for (name, expected) in [
        (
            "ArrayStrings",
            BaseValue::ArrayValue(ValueArray::String(vec![
                "first".into(),
                "".into(),
                "first".into(),
            ])),
        ),
        (
            "ArrayBooleans",
            BaseValue::ArrayValue(ValueArray::Boolean(vec![MapBoolean(true), MapBoolean(false)])),
        ),
        (
            "ArrayIntegers",
            BaseValue::ArrayValue(ValueArray::Integer(vec![
                MapInteger(i64::MIN),
                MapInteger(i64::MAX),
            ])),
        ),
        (
            "ArrayBytes",
            BaseValue::ArrayValue(ValueArray::Bytes(vec![
                MapBytes(vec![0, 255]),
                MapBytes(vec![]),
            ])),
        ),
        (
            "ArrayBindings",
            BaseValue::ArrayValue(ValueArray::Enum(vec![
                MapEnumValue("Version".into()),
                MapEnumValue("Lineage".into()),
            ])),
        ),
        ("ArrayDigest", BaseValue::BytesValue(MapBytes(vec![1, 2, 255]))),
    ] {
        assert_eq!(record.property_value(name).unwrap(), Some(expected), "freshly hydrated {name}");
    }
    let invalid = new_context(runtime).await;
    let MapResult::Reference(rejected) = command(runtime,&invalid,TransactionAction::LoadHolons { content_set: ContentSet { files_to_load:vec![FileData { filename:"bad-array-token.json".into(), raw_contents:r#"{"holons":[{"key":"ArrayInvalid","type":"ArrayRecord.HolonType","properties":{"TypeName":"ArrayInvalid","ArrayBindings":[{"EnumValue":"Version"},{"EnumValue":" unknown "}]}}]}"#.into() }] } }).await.unwrap() else { panic!("rejection response"); };
    assert_eq!(string(&rejected, "LoadCommitStatus"), "Rejected");
    let subject = invalid
        .staged_references()
        .unwrap()
        .into_iter()
        .find(|r| r.key().unwrap().is_some_and(|key| key.0 == "ArrayInvalid"))
        .unwrap();
    assert!(subject.validation_findings().unwrap().iter().any(|f| matches!(&f.subject,core_types::ValidationSubjectPath::ArrayElement { property, index:1, .. } if property == "ArrayBindings")));
    assert!(matches!(
        fresh.lookup().get_saved_holon_by_key(&"ArrayInvalid".into()),
        Err(core_types::HolonError::HolonNotFound(_))
    ));
    command(runtime, &invalid, TransactionAction::Dispose).await.unwrap();
    // Well-formed source values with the wrong native kind are semantic failures,
    // rather than candidates for descriptor-dependent conversion.
    for (key, property, value, expected) in [
        (
            "ArrayWrongTokens",
            "ArrayBindings",
            serde_json::json!(["Version", "Lineage"]),
            ValueArray::String(vec!["Version".into(), "Lineage".into()]),
        ),
        (
            "ArrayWrongDigest",
            "ArrayDigest",
            serde_json::json!([1, 2, 255]),
            ValueArray::Integer(vec![MapInteger(1), MapInteger(2), MapInteger(255)]),
        ),
    ] {
        let invalid = new_context(runtime).await;
        let document = serde_json::json!({"holons":[{"key":key,"type":"ArrayRecord.HolonType","properties":{"TypeName":key,property:value}}]});
        let MapResult::Reference(response) = command(
            runtime,
            &invalid,
            TransactionAction::LoadHolons {
                content_set: ContentSet {
                    files_to_load: vec![FileData {
                        filename: "wrong-native-kind.json".into(),
                        raw_contents: document.to_string(),
                    }],
                },
            },
        )
        .await
        .unwrap() else {
            panic!("loader response")
        };
        assert_eq!(string(&response, "LoadCommitStatus"), "Rejected", "{key}");
        let subject = invalid
            .staged_references()
            .unwrap()
            .into_iter()
            .find(|h| h.key().unwrap().is_some_and(|k| k.0 == key))
            .unwrap();
        assert_eq!(
            subject.property_value(property).unwrap(),
            Some(BaseValue::ArrayValue(expected)),
            "the loader must retain the source kind for {key}"
        );
        assert!(matches!(
            fresh.lookup().get_saved_holon_by_key(&key.into()),
            Err(core_types::HolonError::HolonNotFound(_))
        ));
        command(runtime, &invalid, TransactionAction::Dispose).await.unwrap();
    }
    command(&observer, &fresh, TransactionAction::Dispose).await.unwrap();
    command(runtime, &context, TransactionAction::Dispose).await.unwrap();
}

/// The same generated instance records must bind to two independently saved Spaces.
#[tokio::test(flavor = "multi_thread")]
async fn contextual_packages_load_into_the_designated_space() {
    use holons_test::harness::helpers::{
        build_core_schema_bootstrap_content_set, init_runtime_with_bootstrap_content,
        setup_test_conductor,
    };
    let theme_files = [
        (
            "deep-ocean.json",
            include_str!("../../../generated/json-imports/theme/deep-ocean.json"),
            "Demo1.DeepOceanTheme",
        ),
        (
            "forest-sanctuary.json",
            include_str!("../../../generated/json-imports/theme/forest-sanctuary.json"),
            "Demo1.ForestSanctuaryTheme",
        ),
        (
            "warm-parchment.json",
            include_str!("../../../generated/json-imports/theme/warm-parchment.json"),
            "Demo1.WarmParchmentTheme",
        ),
    ];
    let mut bootstrap = build_core_schema_bootstrap_content_set().unwrap();
    // Keep the Theme schema record in bootstrap. The compiler emits it in
    // deep-ocean.json alongside the demo instances.
    let mut selected_files = 0;
    bootstrap.files_to_load.retain_mut(|file| {
        if !theme_files.iter().any(|(name, _, _)| file.filename.ends_with(name)) {
            return true;
        }
        selected_files += 1;
        let mut document: serde_json::Value = serde_json::from_str(&file.raw_contents).unwrap();
        let holons = document["holons"].as_array_mut().unwrap();
        holons.retain(|holon| holon["type"] == "Schema.HolonType");
        if holons.is_empty() {
            return false;
        }
        file.raw_contents = document.to_string();
        true
    });
    assert_eq!(selected_files, theme_files.len());
    let themes = ContentSet {
        files_to_load: theme_files
            .iter()
            .map(|(name, json, _)| {
                let mut document: serde_json::Value = serde_json::from_str(json).unwrap();
                document["holons"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|holon| holon["type"] != "Schema.HolonType");
                FileData { filename: format!("theme/{name}"), raw_contents: document.to_string() }
            })
            .collect(),
    };
    let mut spaces = Vec::new();
    for _ in 0..2 {
        let backend = setup_test_conductor().await;
        let (runtime, initial_tx) = init_runtime_with_bootstrap_content(
            &mut DancesTestCase::default(),
            Arc::new(holons_trust_channel::TrustChannel::new(backend.clone())),
            bootstrap.clone(),
        )
        .await;
        let context = runtime.session().get_transaction(&initial_tx).unwrap();
        let space = context.get_space_holon().unwrap().unwrap().holon_id().unwrap();
        let MapResult::Reference(response) = command(
            &runtime,
            &context,
            TransactionAction::LoadHolons { content_set: themes.clone() },
        )
        .await
        .unwrap() else {
            panic!("expected Theme load response")
        };
        assert_eq!(string(&response, "LoadCommitStatus"), "Complete");
        runtime.session().archive_transaction(&initial_tx).unwrap();
        let observer = load_navigator_package(&runtime).await;
        for (key, edge) in theme_files
            .iter()
            .map(|(_, _, key)| (*key, "OfferedByHolonSpace"))
            .chain([("SpaceNavigator.Dancer", "AffordedByHolonSpace")])
        {
            let subject = observer.lookup().get_saved_holon_by_key(&key.into()).unwrap();
            let links = subject
                .related_holons_with_hint(edge, holons_core::RelationshipReadHint::RequireFresh)
                .unwrap();
            let actual: Vec<_> = links
                .read()
                .unwrap()
                .get_members()
                .iter()
                .map(|link| link.holon_id().unwrap())
                .collect();
            assert_eq!(actual, [space.clone()], "{key} {edge}");
        }
        spaces.push(space);
        drop(runtime);
        backend.shutdown().await;
    }
    assert_ne!(spaces[0], spaces[1]);
}
