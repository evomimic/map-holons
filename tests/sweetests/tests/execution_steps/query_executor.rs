//! Executor for `DanceTestStep::ExecuteQuery` (QRY1 #655 scaffold, QRY2 #715
//! operators, QRY4a #755 transient definitions and invocation bindings).
//!
//! Drives a `Query` definition — committed, or a transient graph that is never
//! staged — through the descriptor-backed Query
//! runtime, either directly (`QueryReference::begin_execution` / `run`) or
//! through the narrow `QueryDance` branch of `execute_dance_v2`
//! (`TransactionAction::DanceV2`), and asserts the step's expectation. Every
//! runtime record the runtime creates is transient; nothing here is staged or
//! committed.
//!
//! Focal space: both routes use the transaction's own `HolonSpace` anchor —
//! directly as a `FocalSpaceReference`, and on the Dance route as the
//! invocation's `AffordingHolon` (the adapter maps it to the same reference).
//!
//! Input: when the step supplies a collection, the harness creates one holon
//! described by `HolonCollection.HolonType` that declares the step's
//! `ElementType` and whose `CollectionMembers` are the resolved references
//! (`build_input_collection`) — the caller-side boundary from #655 — and the
//! runtime links `Input` to that same holon by identity. Every result collection
//! must in turn declare exactly one `ElementType`.
//!
//! Binding collections (QRY-C1): a `Bindings` expectation checks that every
//! result member is a `BindingRecord` whose `Bindings -> BoundHolon` entries
//! match, on both routes; the direct route also checks the final step's
//! `ResultBindingSchema`. A failed step must publish no schema.
//!
//! Projections (QRY4c): a `Projected` expectation checks that every result
//! member is a new transient holon described by the result's `ElementType` and
//! holding exactly the expected values, on both routes; the direct route also
//! checks which steps recorded a `GeneratedSchema` and that a generated output
//! type is a component of the final step's Schema. A failed step records a
//! `GeneratedSchema` only under `ErrorAfterGeneratedSchema`.
//!
//! Bindings: invocation-level parameter bindings go to `begin_execution` on the
//! direct route and to `QueryDanceRequest.RequestParameters` on the Dance
//! route. Their resolution is not implemented, so a nonempty list must be
//! refused before any runtime record exists.

use std::sync::Arc;

use holons_core::dances::DanceInvocation;
use holons_core::query_layer::query_core::{
    FocalSpaceReference, HolonCollectionReference, QueryExecution, QueryReference,
};
use holons_prelude::prelude::*;
use holons_test::{
    ProjectedType, QueryExpectation, QueryInputSpec, QueryRoute, ResolveBy, TestExecutionState,
    TestReference,
};
use map_commands_contract::{MapCommand, MapResult, TransactionAction, TransactionCommand};
use map_commands_runtime::{ExecutionPolicy, Runtime};
use tracing::info;
use type_names::{
    holon_type_descriptor_key, CoreHolonTypeName, QueryDanceRelationshipTypeName,
    QueryDanceTypeName, QueryHolonTypeName, QueryPropertyTypeName, QueryRelationshipTypeName,
};

const QUERY_DANCE_REQUEST_DESCRIPTOR_KEY: &str = "QueryDanceRequest.HolonType";
const DANCE_RESPONSE_KEY: &str = "dance-response";

pub async fn execute_query(
    state: &mut TestExecutionState,
    query: TestReference,
    input: QueryInputSpec,
    route: QueryRoute,
    bindings: Vec<TestReference>,
    expectation: QueryExpectation,
) {
    info!("--- TEST STEP: Execute query via {route:?} ---");
    let context = state.context();

    // A committed definition's token comes from `LookupSavedHolonByKey` (a
    // SmartReference); a transient definition's token resolves to the
    // TransientReference minted by its `NewHolon` step.
    let query_reference =
        state.resolve_execution_reference(&context, ResolveBy::Expected, &query).unwrap();
    let bindings =
        state.resolve_execution_references(&context, ResolveBy::Expected, &bindings).unwrap();
    let resolved_input = match &input {
        QueryInputSpec::None => ResolvedInput::None,
        QueryInputSpec::Collection { element_type, members } => ResolvedInput::Collection {
            element_type: holon_type_descriptor(&context, &MapString(element_type.clone())),
            members: state
                .resolve_execution_references(&context, ResolveBy::Expected, members)
                .unwrap(),
        },
        QueryInputSpec::SingleHolon(member) => ResolvedInput::SingleHolon(
            state.resolve_execution_reference(&context, ResolveBy::Expected, member).unwrap(),
        ),
    };
    let expected = ResolvedExpectation::resolve(state, &context, expectation);

    match route {
        QueryRoute::Direct => {
            execute_direct(&context, query_reference.clone(), resolved_input, bindings, expected)
        }
        QueryRoute::QueryDance => {
            let input = match resolved_input {
                ResolvedInput::None => None,
                ResolvedInput::Collection { element_type, members } => {
                    Some((element_type, members))
                }
                ResolvedInput::SingleHolon(_) => panic!(
                    "the single-holon convenience is direct-only; the Dance contract is \
                     collection-shaped"
                ),
            };
            execute_query_dance(
                state.runtime(),
                &context,
                query_reference.clone(),
                input,
                bindings,
                expected,
            )
            .await
        }
    }
}

/// The step's collection operand with fixture tokens resolved to references.
pub(crate) enum ResolvedInput {
    None,
    Collection { element_type: HolonReference, members: Vec<HolonReference> },
    SingleHolon(HolonReference),
}

/// The step expectation with fixture tokens resolved to references.
pub(crate) enum ResolvedExpectation {
    Members(Vec<HolonReference>),
    OwnsOfFocalSpace {
        must_include: Vec<HolonReference>,
    },
    Error(HolonErrorKind),
    Bindings {
        variables: Vec<(String, String)>,
        records: Vec<Vec<HolonReference>>,
    },
    Projected {
        element_type: ProjectedType,
        rows: Vec<Vec<(String, BaseValue)>>,
        generated_schemas: usize,
    },
    ErrorAfterGeneratedSchema(HolonErrorKind),
}

impl ResolvedExpectation {
    fn resolve(
        state: &TestExecutionState,
        context: &Arc<TransactionContext>,
        expectation: QueryExpectation,
    ) -> Self {
        let resolve = |tokens: &[TestReference]| {
            state.resolve_execution_references(context, ResolveBy::Expected, tokens).unwrap()
        };
        match expectation {
            QueryExpectation::Members(tokens) => Self::Members(resolve(&tokens)),
            QueryExpectation::OwnsOfFocalSpace { must_include } => {
                Self::OwnsOfFocalSpace { must_include: resolve(&must_include) }
            }
            QueryExpectation::Error(kind) => Self::Error(kind),
            QueryExpectation::Bindings { variables, records } => Self::Bindings {
                variables,
                records: records.iter().map(|record| resolve(record)).collect(),
            },
            QueryExpectation::Projected { element_type, rows, generated_schemas } => {
                Self::Projected { element_type, rows, generated_schemas }
            }
            QueryExpectation::ErrorAfterGeneratedSchema(kind) => {
                Self::ErrorAfterGeneratedSchema(kind)
            }
        }
    }

    fn expected_error(&self) -> Option<HolonErrorKind> {
        match self {
            Self::Error(kind) | Self::ErrorAfterGeneratedSchema(kind) => Some(*kind),
            _ => None,
        }
    }

    /// How many `GeneratedSchema` relationships the failed step records.
    fn failed_step_generated_schemas(&self) -> usize {
        usize::from(matches!(self, Self::ErrorAfterGeneratedSchema(_)))
    }
}

// ---------------------------------------------------------------------------
// Direct route
// ---------------------------------------------------------------------------

pub(crate) fn execute_direct(
    context: &Arc<TransactionContext>,
    query_reference: HolonReference,
    input: ResolvedInput,
    bindings: Vec<HolonReference>,
    expected: ResolvedExpectation,
) {
    let query = QueryReference::new(query_reference.clone())
        .expect("Query definition holon should wrap as a QueryReference");
    let root_expression =
        single_related(&query_reference, QueryRelationshipTypeName::RootExpression);
    let space = affording_space(context);
    let focal_space = FocalSpaceReference::new(space.clone())
        .expect("the transaction's space holon should wrap as a FocalSpaceReference");

    // The harness builds the collection holon for explicit inputs (the
    // caller-side boundary); the convenience builds its own singleton inside
    // QueryCore, so there is no harness-held holon to compare by identity there.
    let single_source = match &input {
        ResolvedInput::SingleHolon(source) => Some(source.clone()),
        _ => None,
    };
    // `SingleHolon` also yields no harness-held collection, so absence of one
    // does not by itself mean the execution records no `Input`. Only a genuine
    // `None` (a source root) must record none at all.
    let expects_absent_input = matches!(input, ResolvedInput::None);
    let input_collection: Option<HolonReference> = match input {
        ResolvedInput::None | ResolvedInput::SingleHolon(_) => None,
        ResolvedInput::Collection { element_type, members } => {
            let count = members.len();
            let collection: HolonReference =
                build_input_collection(context, element_type, members).into();
            assert_related_count(&collection, CoreRelationshipTypeName::CollectionMembers, count);
            Some(collection)
        }
    };
    let collection_input = input_collection.clone().map(|collection| {
        HolonCollectionReference::new(collection)
            .expect("harness collection holon should wrap as a HolonCollectionReference")
    });

    // begin_execution refuses bindings and enforces the root input contract
    // before any record exists. The single-holon convenience builds its input
    // collection first, so the record count is only comparable without it.
    let transients_before = context.lookup().transient_count().unwrap();
    let begun = match single_source.clone() {
        Some(source) => query.begin_execution_for_holon(context, focal_space, source, bindings),
        None => query.begin_execution(context, focal_space, collection_input, bindings),
    };
    let execution = match begun {
        Ok(execution) => execution,
        Err(error) => {
            let actual = HolonErrorKind::from(&error);
            assert_eq!(
                Some(actual),
                expected.expected_error(),
                "query (direct): begin_execution failed unexpectedly: {error:?}"
            );
            if single_source.is_none() {
                assert_eq!(
                    context.lookup().transient_count().unwrap(),
                    transients_before,
                    "a refused begin_execution creates no ExecutionInstance or \
                     QueryExpressionExecution record"
                );
            }
            info!("Success! begin_execution refused the invocation before creating records");
            return;
        }
    };
    assert_shape(
        &execution,
        &query_reference,
        &root_expression,
        &space,
        input_collection.as_ref(),
        expects_absent_input,
    );
    if let Some(source) = &single_source {
        assert_singleton_input(&execution, source);
    }
    assert_status(execution.instance().clone().into(), "Pending");
    assert_status(execution.root_execution().clone().into(), "Pending");

    // Keep a handle: `run` consumes the execution. The per-step records are
    // reached through the instance's `ExpressionExecutions`, since a chain
    // creates them as it goes.
    let instance: HolonReference = execution.instance().clone().into();

    match (execution.run(), expected) {
        (
            Ok(result),
            ResolvedExpectation::Error(kind) | ResolvedExpectation::ErrorAfterGeneratedSchema(kind),
        ) => panic!(
            "query (direct): expected {kind:?}, got a result with {} member(s)",
            collection_members(result.as_holon_reference()).len()
        ),
        (Ok(result), expected) => {
            assert_success(context, &instance, result.as_holon_reference(), expected);
        }
        (Err(error), expected) => {
            assert_failure(
                &instance,
                &error,
                expected.expected_error(),
                expected.failed_step_generated_schemas(),
                "direct",
            );
        }
    }

    info!("Success! direct query route matched the expectation");
}

fn assert_shape(
    execution: &QueryExecution,
    query_reference: &HolonReference,
    root_expression: &HolonReference,
    space: &HolonReference,
    input_collection: Option<&HolonReference>,
    expects_absent_input: bool,
) {
    let instance: HolonReference = execution.instance().clone().into();
    let root_execution: HolonReference = execution.root_execution().clone().into();

    assert_same_holon(
        &single_related(&instance, QueryRelationshipTypeName::ExecutesQuery),
        query_reference,
        "ExecutionInstance.ExecutesQuery",
    );
    assert_same_holon(
        &single_related(&instance, QueryRelationshipTypeName::FocalSpace),
        space,
        "ExecutionInstance.FocalSpace",
    );
    assert_same_holon(
        &single_related(&instance, QueryRelationshipTypeName::ExpressionExecutions),
        &root_execution,
        "ExecutionInstance.ExpressionExecutions",
    );
    assert_same_holon(
        &single_related(&root_execution, QueryRelationshipTypeName::ExecutesExpression),
        root_expression,
        "QueryExpressionExecution.ExecutesExpression",
    );

    // Identity: Input is the caller's collection holon, not a copy of it — or,
    // for a source root, absent entirely. The single-holon convenience is
    // neither: it builds its own singleton inside QueryCore, which
    // `assert_singleton_input` checks separately.
    if let Some(collection) = input_collection {
        let input = single_related(&root_execution, QueryRelationshipTypeName::Input);
        assert_same_holon(&input, collection, "QueryExpressionExecution.Input");
    } else if expects_absent_input {
        assert_related_count(&root_execution, QueryRelationshipTypeName::Input, 0);
    }
}

/// The single-holon convenience must record a one-member collection holon as
/// `Input` — never the source holon itself.
fn assert_singleton_input(execution: &QueryExecution, source: &HolonReference) {
    let root_execution: HolonReference = execution.root_execution().clone().into();
    let input = single_related(&root_execution, QueryRelationshipTypeName::Input);
    assert_ne!(
        input.reference_id_string(),
        source.reference_id_string(),
        "Input must be a collection holon, not the source holon"
    );
    assert_eq!(
        input.holon_descriptor().unwrap().header().type_name().unwrap().0,
        "HolonCollection",
        "the convenience wraps its source in a HolonCollection holon"
    );
    let members = related_members(&input, CoreRelationshipTypeName::CollectionMembers);
    assert_eq!(ids_of(&members), ids_of(&[source.clone()]), "singleton member is the source");
    assert_same_holon(
        &single_related(&input, CoreRelationshipTypeName::ElementType),
        &source.holon_descriptor().unwrap().holon().clone(),
        "the singleton declares its source's own type",
    );
}

// ---------------------------------------------------------------------------
// QueryDance route
// ---------------------------------------------------------------------------

pub(crate) async fn execute_query_dance(
    runtime: &Runtime,
    context: &Arc<TransactionContext>,
    query_reference: HolonReference,
    input: Option<(HolonReference, Vec<HolonReference>)>,
    bindings: Vec<HolonReference>,
    expected: ResolvedExpectation,
) {
    let invocation = query_dance_invocation(context, query_reference, input, bindings);

    let command = MapCommand::Transaction(TransactionCommand {
        context: context.clone(),
        action: TransactionAction::DanceV2 { invocation },
    });
    let result = runtime.execute_command(command, ExecutionPolicy::default()).await;

    match (result, expected) {
        (
            Ok(other),
            ResolvedExpectation::Error(kind) | ResolvedExpectation::ErrorAfterGeneratedSchema(kind),
        ) => panic!("query (QueryDance): expected {kind:?}, got {other:?}"),
        (Ok(MapResult::Reference(response)), expected) => {
            // The transient runtime records carry fixed keys and are not reachable
            // from the result holon (inverse links materialize only on commit), so
            // this route asserts through the response body alone; record shape and
            // status are covered by the direct route and the QueryCore unit tests,
            // and both routes share `begin_execution` / `run`.
            assert_eq!(
                response.key().unwrap(),
                Some(MapString(DANCE_RESPONSE_KEY.to_string())),
                "DanceV2 should return the dance-response holon"
            );
            let body = single_related(&response, CoreRelationshipTypeName::ResponseBody);
            assert_declares_one_element_type(&body);
            assert_result_members(context, &body, expected);
            info!("Success! QueryDance returned the result collection as the response body");
        }
        (Ok(other), _) => {
            panic!("query (QueryDance): expected MapResult::Reference, got {other:?}")
        }
        (Err(error), expected) => {
            let actual = HolonErrorKind::from(&error);
            assert_eq!(
                Some(actual),
                expected.expected_error(),
                "query (QueryDance): unexpected error {error:?}"
            );
            info!("Success! QueryDance propagated the expected error");
        }
    }
}

/// Builds the ordinary adapter request so boundary tests can vary its contract fields.
pub(crate) fn query_dance_invocation(
    context: &Arc<TransactionContext>,
    query_reference: HolonReference,
    input: Option<(HolonReference, Vec<HolonReference>)>,
    bindings: Vec<HolonReference>,
) -> DanceInvocation {
    // Request: RequestedQuery + (optionally) the InitialInput collection holon
    // and the RequestParameters bindings.
    let mut request =
        context.mutation().new_holon(Some(MapString("query-dance-request".to_string()))).unwrap();
    request
        .with_descriptor(
            resolve_core_descriptor(context, QUERY_DANCE_REQUEST_DESCRIPTOR_KEY).unwrap(),
        )
        .unwrap();
    request
        .add_related_holons(QueryDanceRelationshipTypeName::RequestedQuery, vec![query_reference])
        .unwrap();
    if let Some((element_type, members)) = input {
        let collection = build_input_collection(context, element_type, members);
        request
            .add_related_holons(
                QueryDanceRelationshipTypeName::InitialInput,
                vec![collection.into()],
            )
            .unwrap();
    }
    if !bindings.is_empty() {
        request
            .add_related_holons(QueryDanceRelationshipTypeName::RequestParameters, bindings)
            .unwrap();
    }

    // Invocation: DanceName + Request + AffordingHolon (a HolonSpace).
    let space = affording_space(context);
    let mut invocation = context
        .mutation()
        .new_holon(Some(MapString("query-dance-invocation".to_string())))
        .unwrap();
    invocation
        .with_descriptor(holon_type_descriptor(
            context,
            &CoreHolonTypeName::DanceInvocation.as_holon_name(),
        ))
        .unwrap();
    invocation
        .with_property_value(
            CorePropertyTypeName::DanceName,
            QueryDanceTypeName::QueryDance.as_dance_name().0,
        )
        .unwrap()
        .add_related_holons(CoreRelationshipTypeName::Request, vec![request.into()])
        .unwrap()
        .add_related_holons(CoreRelationshipTypeName::AffordingHolon, vec![space.clone()])
        .unwrap();
    DanceInvocation::new(invocation.into())
        .expect("transient invocation should wrap as a DanceInvocation")
}

// ---------------------------------------------------------------------------
// Shared outcome assertions
// ---------------------------------------------------------------------------

fn assert_success(
    context: &Arc<TransactionContext>,
    instance: &HolonReference,
    result: &HolonReference,
    expected: ResolvedExpectation,
) {
    assert_status(instance.clone(), "Complete");

    // One record per executed step, in chain order (`ExpressionExecutions` is
    // ordered). A single-step execution is just a chain of length one.
    let steps = related_members(instance, QueryRelationshipTypeName::ExpressionExecutions);
    assert!(!steps.is_empty(), "a successful execution records at least one step");
    for step in &steps {
        assert_status(step.clone(), "Complete");
        assert_declares_one_element_type(&single_related(step, QueryRelationshipTypeName::Result));
    }

    // Each non-root step consumes its predecessor's Result holon by identity.
    for pair in steps.windows(2) {
        assert_same_holon(
            &single_related(&pair[1], QueryRelationshipTypeName::Input),
            &single_related(&pair[0], QueryRelationshipTypeName::Result),
            "non-root QueryExpressionExecution.Input",
        );
    }

    // The value returned is the final step's Result, and the instance records it.
    let last_step = steps.last().expect("checked non-empty");
    assert_same_holon(
        &single_related(last_step, QueryRelationshipTypeName::Result),
        result,
        "final QueryExpressionExecution.Result",
    );
    assert_same_holon(
        &single_related(instance, QueryRelationshipTypeName::ExecutionResult),
        result,
        "ExecutionInstance.ExecutionResult",
    );
    if let ResolvedExpectation::Bindings { variables, .. } = &expected {
        assert_binding_schema(context, last_step, variables);
    }
    if let ResolvedExpectation::Projected { element_type, generated_schemas, .. } = &expected {
        assert_generated_schemas(&steps, result, element_type, *generated_schemas);
    }
    assert_result_members(context, result, expected);
}

/// Exactly `expected` steps recorded a `GeneratedSchema`; a generated output type
/// is a component of the last recorded Schema; and the final step publishes no
/// binding schema.
fn assert_generated_schemas(
    steps: &[HolonReference],
    result: &HolonReference,
    element_type: &ProjectedType,
    expected: usize,
) {
    let recording: Vec<&HolonReference> = steps
        .iter()
        .filter(|step| {
            !related_members(step, QueryRelationshipTypeName::GeneratedSchema).is_empty()
        })
        .collect();
    assert_eq!(recording.len(), expected, "steps recording a GeneratedSchema");
    let last_step = steps.last().expect("a successful execution has steps");
    assert_related_count(last_step, QueryRelationshipTypeName::ResultBindingSchema, 0);
    if let ProjectedType::Generated { .. } = element_type {
        // Expressions after the last generating Project keep its element type.
        let generating = recording.last().expect("a generated type has a recording step");
        let output_type = single_related(result, CoreRelationshipTypeName::ElementType);
        assert!(
            single_related(&output_type, CoreRelationshipTypeName::ComponentOf)
                == single_related(generating, QueryRelationshipTypeName::GeneratedSchema),
            "the generated output type is a component of the last recorded GeneratedSchema"
        );
    }
}

/// The final step publishes a schema whose variables are `variables`, in order,
/// each declared at the named holon type.
fn assert_binding_schema(
    context: &Arc<TransactionContext>,
    step: &HolonReference,
    variables: &[(String, String)],
) {
    let schema = single_related(step, QueryRelationshipTypeName::ResultBindingSchema);
    let declared = related_members(&schema, QueryRelationshipTypeName::BindingVariables);
    assert_eq!(declared.len(), variables.len(), "binding schema variable count");
    for (variable, (name, type_name)) in declared.iter().zip(variables) {
        assert_eq!(&variable_name(variable), name, "binding schema variable order");
        assert_same_holon(
            &single_related(variable, QueryRelationshipTypeName::VariableType),
            &holon_type_descriptor(context, &MapString(type_name.clone())),
            &format!("declared type of variable {name}"),
        );
    }
}

fn variable_name(holon: &HolonReference) -> String {
    match holon.property_value(QueryPropertyTypeName::VariableName).unwrap() {
        Some(BaseValue::StringValue(name)) => name.0,
        other => panic!("VariableName should be a string, found {other:?}"),
    }
}

fn assert_result_members(
    context: &Arc<TransactionContext>,
    result: &HolonReference,
    expected: ResolvedExpectation,
) {
    let members = collection_members(result);
    match expected {
        ResolvedExpectation::Members(expected_members) => {
            assert_eq!(
                ids_of(&members),
                ids_of(&expected_members),
                "result members should match the expectation in order"
            );
        }
        ResolvedExpectation::OwnsOfFocalSpace { must_include } => {
            // Oracle: the host's own view of the space's Owns relationship. The
            // conductor is not reachable from an execution step, so this checks
            // that the runtime neither reorders nor dedupes what storage returned
            // and that the committed fixture holons are present.
            let space = affording_space(context);
            let owns = related_members(&space, CoreRelationshipTypeName::Owns);
            assert!(!members.is_empty(), "SeedHolons over a populated space is not empty");
            assert_eq!(ids_of(&members), ids_of(&owns), "SeedHolons result must be Owns in order");
            let member_ids = ids_of(&members);
            for required in must_include {
                let id = required.holon_id().unwrap();
                assert!(member_ids.contains(&id), "SeedHolons result must include {id:?}");
            }
        }
        ResolvedExpectation::Bindings { variables, records } => {
            assert_same_holon(
                &single_related(result, CoreRelationshipTypeName::ElementType),
                &holon_type_descriptor(context, &QueryHolonTypeName::BindingRecord.as_holon_name()),
                "a binding collection's ElementType",
            );
            assert_eq!(members.len(), records.len(), "binding record count");
            for (record, expected_bound) in members.iter().zip(&records) {
                assert_eq!(
                    record.holon_descriptor().unwrap().header().type_name().unwrap().0,
                    "BindingRecord",
                    "every binding collection member is a BindingRecord"
                );
                let entries = related_members(record, QueryRelationshipTypeName::Bindings);
                let names: Vec<String> = entries.iter().map(variable_name).collect();
                let expected_names: Vec<String> =
                    variables.iter().map(|(name, _)| name.clone()).collect();
                assert_eq!(names, expected_names, "record entries follow the schema order");
                let bound: Vec<HolonReference> = entries
                    .iter()
                    .map(|entry| single_related(entry, QueryRelationshipTypeName::BoundHolon))
                    .collect();
                assert_eq!(ids_of(&bound), ids_of(expected_bound), "record bindings");
            }
        }
        ResolvedExpectation::Projected { element_type, rows, .. } => {
            let output_type = single_related(result, CoreRelationshipTypeName::ElementType);
            match &element_type {
                ProjectedType::Generated { type_name } => {
                    assert!(
                        matches!(output_type, HolonReference::Transient(_)),
                        "a generated output type is transient"
                    );
                    assert_eq!(&output_type_name(&output_type), type_name, "output TypeName");
                }
                ProjectedType::Existing(key) => assert_eq!(
                    output_type.holon_id().unwrap(),
                    resolve_core_descriptor(context, key).unwrap().holon_id().unwrap(),
                    "the projection reuses {key}"
                ),
            }
            assert_eq!(members.len(), rows.len(), "projected occurrence count");
            for (position, (member, expected_row)) in members.iter().zip(&rows).enumerate() {
                assert!(
                    matches!(member, HolonReference::Transient(_)),
                    "projected occurrence {position} is a new transient holon"
                );
                assert!(
                    members[..position].iter().all(|earlier| earlier != member),
                    "projected occurrence {position} has its own identity"
                );
                assert!(
                    single_related(member, CoreRelationshipTypeName::DescribedBy) == output_type,
                    "projected occurrence {position} is described by the result's ElementType"
                );
                assert_eq!(
                    member.key().unwrap(),
                    None,
                    "projected occurrence {position} is keyless"
                );
                let mut actual: Vec<(String, BaseValue)> = member
                    .into_model()
                    .unwrap()
                    .property_map
                    .into_iter()
                    .map(|(name, value)| (name.to_string(), value))
                    .collect();
                actual.sort_by(|left, right| left.0.cmp(&right.0));
                let mut expected_row = expected_row.clone();
                expected_row.sort_by(|left, right| left.0.cmp(&right.0));
                assert_eq!(actual, expected_row, "projected occurrence {position} values");
            }
        }
        ResolvedExpectation::Error(kind) | ResolvedExpectation::ErrorAfterGeneratedSchema(kind) => {
            panic!("expected {kind:?}, got a successful result")
        }
    }
}

/// The local `TypeName` of a descriptor holon.
fn output_type_name(descriptor: &HolonReference) -> String {
    match descriptor.property_value(CorePropertyTypeName::TypeName).unwrap() {
        Some(BaseValue::StringValue(name)) => name.0,
        other => panic!("TypeName should be a string, found {other:?}"),
    }
}

fn assert_failure(
    instance: &HolonReference,
    error: &HolonError,
    expected_kind: Option<HolonErrorKind>,
    generated_schemas: usize,
    route: &str,
) {
    let actual = HolonErrorKind::from(error);
    assert_eq!(Some(actual), expected_kind, "query ({route}): unexpected error {error:?}");
    assert_status(instance.clone(), "Failed");
    assert_related_count(instance, QueryRelationshipTypeName::ExecutionResult, 0);

    // Only the step that failed is Failed; steps that legitimately completed
    // earlier in the chain keep their Complete status.
    let steps = related_members(instance, QueryRelationshipTypeName::ExpressionExecutions);
    if let Some(failed_step) = steps.last() {
        assert_status(failed_step.clone(), "Failed");
        assert_related_count(failed_step, QueryRelationshipTypeName::Result, 0);
        assert_related_count(failed_step, QueryRelationshipTypeName::ResultBindingSchema, 0);
        assert_related_count(
            failed_step,
            QueryRelationshipTypeName::GeneratedSchema,
            generated_schemas,
        );
    }
}

/// Creates the caller-side explicit input: a transient holon described by
/// `HolonCollection.HolonType` that declares `element_type` and whose
/// `CollectionMembers` are `members`.
fn build_input_collection(
    context: &Arc<TransactionContext>,
    element_type: HolonReference,
    members: Vec<HolonReference>,
) -> TransientReference {
    let mut collection = context
        .mutation()
        .new_holon(Some(MapString("harness-input-collection".to_string())))
        .unwrap();
    collection
        .with_descriptor(holon_type_descriptor(
            context,
            &CoreHolonTypeName::HolonCollection.as_holon_name(),
        ))
        .unwrap();
    collection
        .add_related_holons(CoreRelationshipTypeName::ElementType, vec![element_type])
        .unwrap();
    if !members.is_empty() {
        collection
            .add_related_holons(CoreRelationshipTypeName::CollectionMembers, members)
            .unwrap();
    }
    collection
}

/// The loaded descriptor of the canonical holon type `type_name`.
fn holon_type_descriptor(
    context: &Arc<TransactionContext>,
    type_name: &MapString,
) -> HolonReference {
    resolve_core_descriptor(context, &holon_type_descriptor_key(type_name).0)
        .unwrap_or_else(|error| panic!("{type_name} descriptor should be loaded: {error:?}"))
}

/// Every collection the runtime produces declares exactly one `ElementType`.
fn assert_declares_one_element_type(collection: &HolonReference) {
    assert_related_count(collection, CoreRelationshipTypeName::ElementType, 1);
}

/// The holon affording `QueryDance` (`DanceAffordedBy -> HolonSpace.HolonType`)
/// and the direct route's focal space: the transaction's own HolonSpace anchor.
fn affording_space(context: &Arc<TransactionContext>) -> HolonReference {
    context
        .get_space_holon()
        .expect("space holon lookup should succeed")
        .expect("transaction should have a HolonSpace anchor")
}

// ---------------------------------------------------------------------------
// Assertion helpers
// ---------------------------------------------------------------------------

fn related_members<T: ToRelationshipName>(holon: &HolonReference, name: T) -> Vec<HolonReference> {
    holon.related_holons(name).unwrap().read().unwrap().get_members().clone()
}

fn collection_members(collection: &HolonReference) -> Vec<HolonReference> {
    related_members(collection, CoreRelationshipTypeName::CollectionMembers)
}

fn ids_of(members: &[HolonReference]) -> Vec<HolonId> {
    members.iter().map(|member| member.holon_id().unwrap()).collect()
}

fn single_related<T: ToRelationshipName + std::fmt::Debug + Clone>(
    holon: &HolonReference,
    name: T,
) -> HolonReference {
    let members = related_members(holon, name.clone());
    assert_eq!(members.len(), 1, "expected exactly one {name:?} member");
    members[0].clone()
}

fn assert_related_count<T: ToRelationshipName + std::fmt::Debug + Clone>(
    holon: &HolonReference,
    name: T,
    expected: usize,
) {
    assert_eq!(related_members(holon, name.clone()).len(), expected, "unexpected {name:?} count");
}

/// Compares exact identity; the abbreviated `reference_id_string` cannot tell
/// distinct keyless transients apart.
fn assert_same_holon(actual: &HolonReference, expected: &HolonReference, what: &str) {
    assert_eq!(
        actual.full_reference_id_string(),
        expected.full_reference_id_string(),
        "{what} should reference the expected holon"
    );
}

fn assert_status(record: HolonReference, expected: &str) {
    let value = record.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap();
    let found = match value {
        Some(BaseValue::EnumValue(value)) => value.0 .0,
        Some(BaseValue::StringValue(value)) => value.0,
        other => panic!("ExecutionStatus should be an enum value, found {other:?}"),
    };
    assert_eq!(found, expected, "unexpected ExecutionStatus on {}", record.summarize().unwrap());
}
