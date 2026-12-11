use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use base_types::{
    BaseValue, MapBoolean, MapBytes, MapEnumValue, MapInteger, MapString, ValueArray,
};
use core_types::{
    ContentSet, ExternalId, FileData, HolonError, HolonId, LocalId, OutboundProxyId, PropertyMap,
    PropertyName, RelationshipName, TemporaryId, ValidationError,
};
use holons_boundary::{
    DanceRequestWire, DanceResponseWire, DanceTypeWire, HolonCollectionWire, HolonReferenceWire,
    NodeCollectionWire, NodeWire, QueryPathMapWire, RequestBodyWire, ResponseBodyWire,
    SmartReferenceWire, StagedReferenceWire, TransientReferenceWire,
};
use holons_core::core_shared_objects::transactions::TxId;
use holons_core::dances::ResponseStatusCode;
use holons_core::query_layer::QueryExpression;
use holons_core::CollectionState;
use integrity_core_types::{PvlField, PvlMalformedReason, PvlViolation};
use map_commands_wire::{
    HolonActionWire, HolonCommandWire, MapCommandWire, MapIpcRequest, MapIpcResponse,
    MapResultWire, MarkerId, ReadableHolonActionWire, RequestId, RequestOptions, SpaceCommandWire,
    TransactionActionWire, TransactionCommandWire, WritableHolonActionWire,
};
use serde::Serialize;
use serde_json::json;
use uuid::Uuid;

// This test generates JSON fixtures for Map IPC requests and responses. Not to be run regularly.
// Run with `cargo test --package map_commands_wire --test generate_fixtures -- --ignored` and
// check the `map-sdk/tests/fixtures` directory for the output.
#[test]
#[ignore]
fn generate_fixtures() {
    let fixtures_dir = fixtures_dir();
    fs::create_dir_all(&fixtures_dir).expect("create fixtures dir");
    let selection_request = map_commands_wire::VisualizerSelectionRequestWire {
        value_holder: None,
        subject: staged_reference(41, uuid_a()),
        requested_kind: map_commands_wire::VisualizerKindWire::Node,
        owner: map_commands_wire::VisualizerOwnerWire::Dancer(staged_reference(41, uuid_b())),
        slot: staged_reference(41, uuid_b()),
        theme: staged_reference(41, uuid_a()),
    };
    write_fixture(
        &fixtures_dir,
        "response-ok-structure-selection.json",
        &response(
            151,
            Ok(MapResultWire::VisualizerSelection(map_commands_wire::VisualizerSelectionWire {
                selected: staged_reference(41, uuid_b()),
                requested_kind: map_commands_wire::VisualizerKindWire::Structure,
                alternatives_available: true,
                usage: None,
            })),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-selection-with-usage.json",
        &response(
            152,
            Ok(MapResultWire::VisualizerSelection(map_commands_wire::VisualizerSelectionWire {
                selected: staged_reference(41, uuid_b()),
                requested_kind: map_commands_wire::VisualizerKindWire::Node,
                alternatives_available: false,
                usage: Some(map_commands_wire::VisualizerUsageSelectionWire {
                    usage: transient_reference(41, uuid_a()),
                    initialized: true,
                    report_session: "fixture-session".into(),
                }),
            })),
        ),
    );
    for (name, action) in [
        (
            "request-invalidate-visualizer-bindings.json",
            TransactionActionWire::InvalidateVisualizerBindings,
        ),
        (
            "request-begin-visualizer-usage-batch.json",
            TransactionActionWire::BeginVisualizerUsageBatch,
        ),
        (
            "request-submit-visualizer-usage-batch.json",
            TransactionActionWire::SubmitVisualizerUsageBatch,
        ),
        (
            "request-visualizer-usage-persistence.json",
            TransactionActionWire::GetVisualizerUsagePersistence { batch_id: "1".into() },
        ),
        (
            "request-retry-visualizer-usage-persistence.json",
            TransactionActionWire::RetryVisualizerUsagePersistence { batch_id: "1".into() },
        ),
        (
            "request-save-visualizer-usage.json",
            TransactionActionWire::SaveVisualizerUsage {
                usage: HolonReferenceWire::Transient(TransientReferenceWire::new(
                    tx_id(41),
                    TemporaryId(Uuid::parse_str(uuid_a()).unwrap()),
                )),
            },
        ),
    ] {
        write_fixture(
            &fixtures_dir,
            name,
            &request(
                156,
                MapCommandWire::Transaction(TransactionCommandWire { tx_id: tx_id(41), action }),
                default_options(),
            ),
        );
    }
    write_fixture(
        &fixtures_dir,
        "response-ok-visualizer-usage-persistence.json",
        &response(
            156,
            Ok(MapResultWire::VisualizerUsagePersistence(
                map_commands_wire::VisualizerUsagePersistenceWire {
                    batch_id: "1".into(),
                    state: "service_paused".into(),
                    error: Some("offline".into()),
                },
            )),
        ),
    );
    for (name, action) in [
        (
            "request-find-visualizer-usage.json",
            TransactionActionWire::FindVisualizerUsage {
                request: selection_request.clone(),
                selected: smart_reference(41, HolonId::Local(LocalId(vec![20])), None),
            },
        ),
        (
            "request-select-visualizer-usage.json",
            TransactionActionWire::SelectVisualizerUsage {
                request: selection_request.clone(),
                selected: smart_reference(41, HolonId::Local(LocalId(vec![20])), None),
                usage: None,
            },
        ),
        (
            "request-record-visualizer-use.json",
            TransactionActionWire::RecordVisualizerUse {
                request: selection_request.clone(),
                selected: smart_reference(41, HolonId::Local(LocalId(vec![20])), None),
                usage: smart_reference(41, HolonId::Local(LocalId(vec![99])), None),
                origin: map_commands_wire::VisualizerChoiceOriginWire::Explicit,
                report: map_commands_wire::VisualizerUseReportWire {
                    session: "presentation-session".into(),
                    occurrence_id: "node-1".into(),
                    sequence: 1,
                },
            },
        ),
        (
            "request-select-visualizer.json",
            TransactionActionWire::SelectVisualizer(selection_request.clone()),
        ),
        (
            "request-discover-visualizers.json",
            TransactionActionWire::DiscoverVisualizers {
                request: selection_request.clone(),
                current_selection: None,
                retain_evidence: false,
            },
        ),
        (
            "request-project-visualizer-discovery.json",
            TransactionActionWire::ProjectVisualizerDiscovery { snapshot: "captured".into() },
        ),
        (
            "request-release-visualizer-discovery.json",
            TransactionActionWire::ReleaseVisualizerDiscovery { snapshot: "captured".into() },
        ),
        (
            "request-choose-visualizer.json",
            TransactionActionWire::ChooseVisualizer {
                request: selection_request.clone(),
                candidate: staged_reference(41, uuid_b()),
            },
        ),
    ] {
        write_fixture(
            &fixtures_dir,
            name,
            &request(
                150,
                MapCommandWire::Transaction(TransactionCommandWire {
                    tx_id: TxId::from_str("41").unwrap(),
                    action,
                }),
                default_options(),
            ),
        );
    }
    write_fixture(
        &fixtures_dir,
        "response-ok-visualizer-discovery.json",
        &response(
            150,
            Ok(MapResultWire::VisualizerDiscovery(map_commands_wire::VisualizerDiscoveryWire {
                candidates: vec![map_commands_wire::VisualizerCandidateWire {
                    visualizer: staged_reference(41, uuid_b()),
                    declared_on: vec![staged_reference(41, uuid_a())],
                    assessment: map_commands_wire::VisualizerAssessmentWire::Viable,
                }],
                current_selection: Some(map_commands_wire::VisualizerCandidateWire {
                    visualizer: staged_reference(41, uuid_a()),
                    declared_on: vec![],
                    assessment: map_commands_wire::VisualizerAssessmentWire::NoLongerApplicable,
                }),
                ancestry: vec![staged_reference(41, uuid_a())],
                stop_reason: "lineage_exhausted".into(),
                snapshot: None,
            })),
        ),
    );

    write_fixture(
        &fixtures_dir,
        "request-committed-holons.json",
        &request(
            141,
            MapCommandWire::Transaction(TransactionCommandWire {
                tx_id: TxId::from_str("41").unwrap(),
                action: TransactionActionWire::GetCommittedHolons,
            }),
            default_options(),
        ),
    );

    write_fixture(
        &fixtures_dir,
        "request-holon-validation-findings.json",
        &request(
            123,
            holon_command(
                41,
                staged_reference(41, uuid_b()),
                HolonActionWire::Read(ReadableHolonActionWire::GetValidationFindings),
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-validation-findings.json",
        &response(
            123,
            Ok(MapResultWire::ValidationFindings(vec![core_types::CommitValidationViolation {
                kind: core_types::CommitValidationViolationKind::RuleViolation {
                    code: "DS-TEST".into(),
                },
                rule_key: Some("ExampleRule".into()),
                severity: core_types::ValidationSeverity::Error,
                subject: core_types::ValidationSubjectPath::Property {
                    holon_identity: "subject".into(),
                    name: "Bad".into(),
                },
                descriptor_identity: None,
                message: "Invalid property".into(),
            }])),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-visualizer-usage.json",
        &response(
            155,
            Ok(MapResultWire::VisualizerUsageSelection(
                map_commands_wire::VisualizerUsageSelectionWire {
                    usage: HolonReferenceWire::Transient(TransientReferenceWire::new(
                        tx_id(41),
                        TemporaryId(Uuid::parse_str(uuid_a()).unwrap()),
                    )),
                    initialized: true,
                    report_session: "presentation-session".into(),
                },
            )),
        ),
    );
    let described = map_commands_wire::DescribedHolonCollectionWire {
        members: HolonCollectionWire {
            occurrence_ids: None,
            state: CollectionState::Fetched,
            members: vec![],
            keyed_index: BTreeMap::new(),
        },
        element_type: HolonReferenceWire::Transient(TransientReferenceWire::new(
            TxId::from_str("41").unwrap(),
            TemporaryId(Uuid::nil()),
        )),
    };
    write_fixture(
        &fixtures_dir,
        "response-ok-described-collection.json",
        &response(121, Ok(MapResultWire::DescribedCollection(described.clone()))),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-select-collection.json",
        &request(
            122,
            tx_command(
                41,
                TransactionActionWire::SelectCollectionVisualizer {
                    collection: described.clone(),
                    parent_visualizer: described.element_type.clone(),
                    slot: described.element_type.clone(),
                },
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-effective-cardinality.json",
        &response(120, Ok(MapResultWire::EffectiveCardinality { minimum: 0, maximum: None })),
    );

    write_fixture(
        &fixtures_dir,
        "request-space-begin-transaction.json",
        &request(1, MapCommandWire::Space(SpaceCommandWire::BeginTransaction), default_options()),
    );

    write_fixture(
        &fixtures_dir,
        "request-tx-commit.json",
        &request(
            2,
            tx_command(41, TransactionActionWire::Commit),
            mutation_options("commit transaction"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-new-holon.json",
        &request(
            3,
            tx_command(41, TransactionActionWire::NewHolon { key: Some(map_string("alpha")) }),
            mutation_options("new holon"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-stage-new-holon.json",
        &request(
            4,
            tx_command(
                41,
                TransactionActionWire::StageNewHolon {
                    source: transient_reference_wire(41, uuid_a()),
                },
            ),
            mutation_options("stage new holon"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-stage-new-from-clone.json",
        &request(
            5,
            tx_command(
                41,
                TransactionActionWire::StageNewFromClone {
                    original: smart_reference(
                        41,
                        local_holon_id(&[11, 12, 13]),
                        Some(sample_property_map()),
                    ),
                    new_key: map_string("alpha-v2"),
                },
            ),
            mutation_options("stage clone"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-stage-new-version.json",
        &request(
            6,
            tx_command(
                41,
                TransactionActionWire::StageNewVersion {
                    current_version: smart_reference_wire(
                        41,
                        external_holon_id(&[21, 22, 23], &[31, 32, 33]),
                        Some(sample_property_map()),
                    ),
                },
            ),
            mutation_options("stage version"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-stage-new-version-from-id.json",
        &request(
            7,
            tx_command(
                41,
                TransactionActionWire::StageNewVersionFromId {
                    holon_id: local_holon_id(&[41, 42, 43]),
                },
            ),
            mutation_options("stage version from id"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-delete-holon.json",
        &request(
            8,
            tx_command(
                41,
                TransactionActionWire::DeleteHolon { local_id: local_id(&[51, 52, 53]) },
            ),
            mutation_options("delete holon"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-dispose.json",
        &request(9, tx_command(41, TransactionActionWire::Dispose), default_options()),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-check-load-target.json",
        &request(
            9,
            tx_command(
                41,
                TransactionActionWire::CheckLoadTarget {
                    space: smart_reference(41, local_holon_id(&[61, 62, 63]), None),
                },
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-prepare-holons.json",
        &request(
            9,
            tx_command(
                41,
                TransactionActionWire::PrepareHolons { content_set: sample_content_set() },
            ),
            mutation_options("prepare holons"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-load-holons.json",
        &request(
            9,
            tx_command(41, TransactionActionWire::LoadHolons { content_set: sample_content_set() }),
            mutation_options("load holons"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-get-all-holons.json",
        &request(10, tx_command(41, TransactionActionWire::GetAllHolons), default_options()),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-get-staged-by-base-key.json",
        &request(
            11,
            tx_command(
                41,
                TransactionActionWire::GetStagedHolonByBaseKey { key: map_string("alpha") },
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-staged-count.json",
        &request(12, tx_command(41, TransactionActionWire::GetStagedCount), default_options()),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-transient-count.json",
        &request(13, tx_command(41, TransactionActionWire::GetTransientCount), default_options()),
    );
    write_fixture(
        &fixtures_dir,
        "request-tx-dance.json",
        &request(
            14,
            // Retained legacy dance ingress example. Keep operational, but do
            // not treat it as the foundation for new command-surface work.
            tx_command(41, TransactionActionWire::Dance(sample_dance_request())),
            mutation_options("dance request"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-holon-read-property.json",
        &request(
            16,
            holon_command(
                41,
                staged_reference(41, uuid_b()),
                HolonActionWire::Read(ReadableHolonActionWire::GetPropertyValue {
                    name: property_name("title"),
                }),
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-holon-read-related.json",
        &request(
            17,
            holon_command(
                41,
                smart_reference(41, local_holon_id(&[61, 62, 63]), None),
                HolonActionWire::Read(ReadableHolonActionWire::GetRelatedHolons {
                    name: relationship_name("children"),
                    require_fresh: false,
                }),
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-holon-read-key.json",
        &request(
            19,
            holon_command(
                41,
                staged_reference(41, uuid_b()),
                HolonActionWire::Read(ReadableHolonActionWire::GetKey),
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-holon-read-clone.json",
        &request(
            20,
            holon_command(
                41,
                smart_reference(41, local_holon_id(&[71, 72, 73]), None),
                HolonActionWire::Read(ReadableHolonActionWire::CloneHolon),
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-holon-read-summarize.json",
        &request(
            21,
            holon_command(
                41,
                smart_reference(41, local_holon_id(&[71, 72, 73]), None),
                HolonActionWire::Read(ReadableHolonActionWire::Summarize),
            ),
            default_options(),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-holon-write-property.json",
        &request(
            22,
            holon_command(
                41,
                staged_reference(41, uuid_b()),
                HolonActionWire::Write(WritableHolonActionWire::WithPropertyValue {
                    name: property_name("title"),
                    value: BaseValue::StringValue(map_string("Fixture title")),
                }),
            ),
            mutation_options("write property"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-holon-write-add-related.json",
        &request(
            23,
            holon_command(
                41,
                staged_reference(41, uuid_b()),
                HolonActionWire::Write(WritableHolonActionWire::AddRelatedHolons {
                    name: relationship_name("children"),
                    holons: vec![
                        transient_reference(41, uuid_a()),
                        smart_reference(41, local_holon_id(&[81, 82, 83]), None),
                    ],
                }),
            ),
            mutation_options("add related"),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "request-holon-write-descriptor.json",
        &request(
            24,
            holon_command(
                41,
                staged_reference(41, uuid_b()),
                HolonActionWire::Write(WritableHolonActionWire::WithDescriptor {
                    descriptor: smart_reference(
                        41,
                        external_holon_id(&[91, 92, 93], &[94, 95, 96]),
                        None,
                    ),
                }),
            ),
            mutation_options("set descriptor"),
        ),
    );

    write_fixture(&fixtures_dir, "response-ok-none.json", &response(101, Ok(MapResultWire::None)));
    write_fixture(
        &fixtures_dir,
        "response-ok-tx-created.json",
        &response(102, Ok(MapResultWire::TransactionCreated { tx_id: tx_id(41) })),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-reference-transient.json",
        &response(103, Ok(MapResultWire::Reference(transient_reference(41, uuid_a())))),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-reference-staged.json",
        &response(104, Ok(MapResultWire::Reference(staged_reference(41, uuid_b())))),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-reference-smart.json",
        &response(
            105,
            Ok(MapResultWire::Reference(smart_reference(
                41,
                external_holon_id(&[11, 22, 33], &[44, 55, 66]),
                Some(sample_property_map()),
            ))),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-references.json",
        &response(
            106,
            Ok(MapResultWire::References(vec![
                staged_reference(41, uuid_b()),
                smart_reference(41, local_holon_id(&[101, 102, 103]), None),
            ])),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-collection.json",
        &response(107, Ok(MapResultWire::Collection(sample_collection()))),
    );
    for (index, (name, array)) in [
        (
            "string",
            ValueArray::String(vec![map_string("first"), map_string(""), map_string("first")]),
        ),
        ("boolean", ValueArray::Boolean(vec![MapBoolean(true), MapBoolean(false)])),
        ("integer", ValueArray::Integer(vec![MapInteger(-1), MapInteger(42)])),
        (
            "enum",
            ValueArray::Enum(vec![
                MapEnumValue(map_string("Nursery")),
                MapEnumValue(map_string("LineageRegistry")),
            ]),
        ),
        ("bytes", ValueArray::Bytes(vec![MapBytes(vec![0, 255]), MapBytes(vec![])])),
    ]
    .into_iter()
    .enumerate()
    {
        write_fixture(
            &fixtures_dir,
            &format!("response-ok-array-{name}.json"),
            &response(200 + index as i64, Ok(MapResultWire::Value(BaseValue::ArrayValue(array)))),
        );
    }
    write_fixture(
        &fixtures_dir,
        "response-ok-value-string.json",
        &response(
            108,
            Ok(MapResultWire::Value(BaseValue::StringValue(map_string("fixture string")))),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-value-integer.json",
        &response(109, Ok(MapResultWire::Value(BaseValue::IntegerValue(MapInteger(7))))),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-holon-id.json",
        &response(110, Ok(MapResultWire::HolonId(external_holon_id(&[1, 2, 3], &[4, 5, 6])))),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-dance-response.json",
        // Transitional `DanceResponse` result example using a legacy
        // query-shaped body. The outer result variant remains the command-side
        // exception while the nested node collection stays compatibility-only.
        &response(112, Ok(MapResultWire::DanceResponse(sample_dance_response()))),
    );
    write_fixture(
        &fixtures_dir,
        "response-err-loader-parsing.json",
        &response(
            140,
            Err(HolonError::LoaderParsingError(core_types::LoaderParsingFailure {
                message: "broken.json: invalid import".into(),
                issues: vec![core_types::LoaderParsingIssue {
                    filename: "broken.json".into(),
                    kind: core_types::LoaderParsingIssueKind::StructuralValidationFailure,
                    message: "invalid import".into(),
                    location: Some(core_types::LoaderParsingLocation { line: 2, column: 3 }),
                    source_error: Some(Box::new(HolonError::InvalidParameter(
                        "expected holons".into(),
                    ))),
                }],
            })),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-err-holon-not-found.json",
        &response(113, Err(HolonError::HolonNotFound("missing-holon".to_string()))),
    );
    write_fixture(
        &fixtures_dir,
        "response-err-tx-not-open.json",
        &response(
            114,
            Err(HolonError::TransactionNotOpen { tx_id: 41, state: "Committed".to_string() }),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-err-cross-tx-reference.json",
        &response(
            115,
            Err(HolonError::CrossTransactionReference {
                reference_kind: "Staged".to_string(),
                reference_id: uuid_b().to_string(),
                reference_tx: 41,
                context_tx: 99,
            }),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-err-validation.json",
        &response(
            116,
            Err(HolonError::ValidationError(ValidationError::PropertyError(
                "title is required".to_string(),
            ))),
        ),
    );
    write_fixture(
        &fixtures_dir,
        "response-ok-value-bytes.json",
        &response(117, Ok(MapResultWire::Value(BaseValue::BytesValue(MapBytes(vec![1, 2, 3]))))),
    );
    write_fixture(
        &fixtures_dir,
        "response-err-pvl-violation.json",
        &response(
            118,
            Err(HolonError::PvlViolation(PvlViolation::MalformedSmartLink {
                reason: PvlMalformedReason::MissingField(PvlField::RelationshipName),
            })),
        ),
    );
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../map-sdk/tests/fixtures")
}

fn write_fixture<T: Serialize>(fixtures_dir: &PathBuf, file_name: &str, value: &T) {
    let path = fixtures_dir.join(file_name);
    let json = serde_json::to_vec_pretty(value).expect("serialize fixture");
    fs::write(path, [json, b"\n".to_vec()].concat()).expect("write fixture");
}

fn request(request_id: i64, command: MapCommandWire, options: RequestOptions) -> MapIpcRequest {
    MapIpcRequest { request_id: RequestId::new(request_id), command, options }
}

fn response(request_id: i64, result: Result<MapResultWire, HolonError>) -> MapIpcResponse {
    MapIpcResponse { request_id: RequestId::new(request_id), result }
}

fn tx_command(tx: u64, action: TransactionActionWire) -> MapCommandWire {
    MapCommandWire::Transaction(TransactionCommandWire { tx_id: tx_id(tx), action })
}

fn holon_command(tx: u64, target: HolonReferenceWire, action: HolonActionWire) -> MapCommandWire {
    MapCommandWire::Holon(HolonCommandWire { tx_id: tx_id(tx), target, action })
}

fn default_options() -> RequestOptions {
    RequestOptions {
        marker_id: None,
        marker_label: None,
        snapshot_after: false,
        disable_undo: false,
    }
}

fn mutation_options(label: &str) -> RequestOptions {
    RequestOptions {
        marker_id: Some(MarkerId(map_string("marker-123"))),
        marker_label: Some(label.to_string()),
        snapshot_after: true,
        disable_undo: false,
    }
}

fn sample_content_set() -> ContentSet {
    ContentSet {
        files_to_load: vec![FileData {
            filename: "sample-loader-file.json".to_string(),
            raw_contents: r#"{"holons":[]}"#.to_string(),
        }],
    }
}

fn tx_id(value: u64) -> TxId {
    serde_json::from_value(json!(value)).expect("deserialize tx id")
}

fn map_string(value: &str) -> MapString {
    MapString(value.to_string())
}

fn property_name(value: &str) -> PropertyName {
    PropertyName(map_string(value))
}

fn relationship_name(value: &str) -> RelationshipName {
    RelationshipName(map_string(value))
}

fn local_id(bytes: &[u8]) -> LocalId {
    LocalId::from_bytes(bytes.to_vec())
}

fn local_holon_id(bytes: &[u8]) -> HolonId {
    HolonId::Local(local_id(bytes))
}

fn external_holon_id(space_bytes: &[u8], local_bytes: &[u8]) -> HolonId {
    HolonId::External(ExternalId {
        space_id: OutboundProxyId(local_id(space_bytes)),
        local_id: local_id(local_bytes),
    })
}

fn temporary_id(value: &str) -> TemporaryId {
    TemporaryId(Uuid::parse_str(value).expect("valid uuid"))
}

fn uuid_a() -> &'static str {
    "11111111-1111-1111-1111-111111111111"
}

fn uuid_b() -> &'static str {
    "22222222-2222-2222-2222-222222222222"
}

fn transient_reference_wire(tx: u64, id: &str) -> TransientReferenceWire {
    TransientReferenceWire::new(tx_id(tx), temporary_id(id))
}

fn staged_reference_wire(tx: u64, id: &str) -> StagedReferenceWire {
    StagedReferenceWire::new(tx_id(tx), temporary_id(id))
}

fn smart_reference_wire(
    tx: u64,
    holon_id: HolonId,
    smart_property_values: Option<PropertyMap>,
) -> SmartReferenceWire {
    let _ = tx;
    SmartReferenceWire::new(holon_id, smart_property_values)
}

fn transient_reference(tx: u64, id: &str) -> HolonReferenceWire {
    HolonReferenceWire::Transient(transient_reference_wire(tx, id))
}

fn staged_reference(tx: u64, id: &str) -> HolonReferenceWire {
    HolonReferenceWire::Staged(staged_reference_wire(tx, id))
}

fn smart_reference(
    tx: u64,
    holon_id: HolonId,
    smart_property_values: Option<PropertyMap>,
) -> HolonReferenceWire {
    HolonReferenceWire::Smart(smart_reference_wire(tx, holon_id, smart_property_values))
}

fn sample_property_map() -> PropertyMap {
    BTreeMap::from([
        (property_name("title"), BaseValue::StringValue(map_string("Fixture title"))),
        (property_name("published"), BaseValue::BooleanValue(MapBoolean(true))),
        (property_name("rank"), BaseValue::IntegerValue(MapInteger(3))),
        (property_name("status"), BaseValue::EnumValue(MapEnumValue(map_string("Active")))),
    ])
}

fn sample_collection() -> HolonCollectionWire {
    HolonCollectionWire {
        occurrence_ids: None,
        state: CollectionState::Staged,
        members: vec![
            staged_reference(41, uuid_b()),
            smart_reference(41, local_holon_id(&[121, 122, 123]), None),
        ],
        keyed_index: BTreeMap::from([(map_string("alpha"), 0usize), (map_string("beta"), 1usize)]),
    }
}

/// Legacy compatibility node payload used only inside retained old-world query
/// dance fixtures.
fn sample_node_collection() -> NodeCollectionWire {
    let leaf = NodeCollectionWire {
        members: vec![NodeWire {
            source_holon: smart_reference(41, local_holon_id(&[141, 142, 143]), None),
            relationships: None,
        }],
        query_spec: Some(QueryExpression::new(relationship_name("children"))),
    };

    NodeCollectionWire {
        members: vec![NodeWire {
            source_holon: staged_reference(41, uuid_b()),
            relationships: Some(QueryPathMapWire::new(BTreeMap::from([(
                relationship_name("children"),
                leaf,
            )]))),
        }],
        query_spec: Some(QueryExpression::new(relationship_name("children"))),
    }
}

/// Legacy compatibility dance request fixture exercising the retained
/// old-world dance ingress.
fn sample_dance_request() -> DanceRequestWire {
    DanceRequestWire {
        dance_name: map_string("legacy-query-compat"),
        dance_type: DanceTypeWire::QueryMethod(sample_node_collection()),
        body: RequestBodyWire::ParameterValues(sample_property_map()),
    }
}

/// Transitional dance-response fixture carrying a legacy query-shaped body.
fn sample_dance_response() -> DanceResponseWire {
    DanceResponseWire {
        status_code: ResponseStatusCode::OK,
        description: map_string("legacy compatibility dance completed"),
        error: None,
        body: ResponseBodyWire::NodeCollection(sample_node_collection()),
        descriptor: Some(smart_reference(41, local_holon_id(&[151, 152, 153]), None)),
    }
}
