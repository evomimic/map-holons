//! QueryCore — descriptor-backed Query runtime (QRY1 scaffold, QRY2 navigation,
//! QRY4a ordering and pagination, QRY4b identity-based Distinct, QRY-F1
//! predicate filtering, QRY-C1 binding records, QRY4c projection).
//!
//! This module is the internal direct-execution seam for a reusable `Query`
//! definition. It owns the definition/runtime boundary:
//!
//! - typed entries over holons whose type is `Query`, `HolonCollection`, or
//!   `HolonSpace` ([`QueryReference`], [`HolonCollectionReference`],
//!   [`FocalSpaceReference`]);
//! - transient `ExecutionInstance` and root `QueryExpressionExecution` records
//!   linked to the definition, the invocation's focal space, and the optional
//!   caller-supplied input;
//! - `Pending -> Running -> Complete | Failed` status progression;
//! - execution of the root expression and each `Next` successor in turn —
//!   `SeedHolons` (root only), `Expand`, `Filter`, `OrderBy`, `Distinct`, `Skip`,
//!   `Limit`, `Bind`, `ExtendBindings` (successor only), and `Project` — with
//!   `HolonError::NotImplemented` for every other concrete kind.
//!
//! Type admission and dispatch use descriptor identity through the shared
//! inheritance facilities: a holon is admitted, and an expression dispatched,
//! when its descriptor is the canonical type's descriptor or extends it. An
//! extension type therefore behaves as its supported ancestor, while an
//! unrelated descriptor that merely shares a type name does not.
//!
//! Focal space is invocation context, not definition state: it is recorded only
//! on the transient `ExecutionInstance`. Nothing is ever written onto the
//! reusable Query or QueryExpression definitions, which may themselves be
//! transient: a caller can author and run a query graph without staging or
//! committing it. Separate invocation parameter bindings are not supported yet
//! (QRY6): a nonempty binding list is refused before any runtime record exists.
//! The legacy `query.rs` compatibility surface is untouched and lives beside
//! this module.
//!
//! Input contract: the schema leaves `QueryExpressionExecution.Input` optional
//! because the abstract `QueryExpression` cannot know whether its root is a
//! source or a transform. The runtime enforces the operator-specific rule in
//! [`QueryReference::begin_execution`]: a root `SeedHolons` accepts no input (a
//! supplied collection is a contract error, not an ignored operand); a root
//! transform (`Expand`, `Filter`, `OrderBy`, `Distinct`, `Skip`, `Limit`, `Bind`,
//! `Project`) requires exactly one `HolonCollectionReference`; a root `ExtendBindings` is
//! `InvalidParameter` with or without one, because a root has no input binding
//! scope to extend. When present, the
//! caller's collection holon is linked as `Input` by identity; it is never copied.
//!
//! Declared type: every operand and result collection declares exactly one
//! `ElementType`, checked on the caller's input before any runtime record
//! exists. Selectors resolve against that declared type, never against the
//! members' own descriptors, so they are validated even for empty input. Each
//! step's result declares its output type: `SeedHolons` the focal space's
//! `Owns` target type, `Expand` the target type of the relationship it
//! navigates, `Filter`, `OrderBy`, `Distinct`, `Skip`, and `Limit` their
//! input type, `Bind` and `ExtendBindings` `BindingRecord`, and `Project` the
//! output type it reuses or generates (see [`super::projection`]).
//! The engine trusts member conformance to the declared type; establishing it
//! belongs to the data lifecycle, not to query execution.
//!
//! Generated schemas: a step that generates descriptors for its output contract
//! (today only `Project`) records their transient `Schema` as `GeneratedSchema`
//! once construction and preparation complete, before any member is
//! materialized. A later member failure leaves it recorded on the `Failed`
//! step, which still has no `Result`; a step reusing an existing contract
//! records none.
//!
//! Read boundary: navigation resolves the requested relationship once, against
//! the input's declared type (declared or inverse navigation), and then reads
//! it through each source member's ordinary `related_holons` operation, so
//! relationship-cache eligibility, TTL, and any explicit caller freshness
//! requirement govern reuse. The read preserves member order and duplicate
//! occurrences, and the collection's keyed index is never used to deduplicate.
//!
//! Predicate contract: `Filter.Predicate`, `SeedHolons.SeedPredicate`, and
//! `Expand.ExpansionPredicate` use one shared evaluator. Each predicate is
//! validated against the declared type of the collection it filters before any
//! member is read, so an invalid predicate fails even for empty input. An
//! attachment means expansion followed by filtering, applied once. An
//! attachment on any other expression kind is a placement error, and two
//! attachments of one kind are `MultipleRelatedHolons`; neither is ever
//! answered with unfiltered members. Unsupported predicate forms and operators
//! fail with `HolonError::NotImplemented`. `ExtendBindings.ExpansionPredicate`
//! follows the same contract as Expand's, against the target variable's type.
//!
//! Binding scope (see [`super::bindings`]): `Bind` and `ExtendBindings` publish
//! a new `ResultBindingSchema`; `Filter`, `OrderBy`, `Distinct`, `Skip`, and
//! `Limit` publish their input schema by identity; every other kind, `Project`
//! included, publishes none, which ends binding scope. A schema is published together with its
//! step's `Result`, so a failed step records neither, and it is recorded even
//! for empty input. Only a predecessor supplies a step's input schema: a root
//! never has one, so a caller-supplied collection of `BindingRecord`s cannot
//! import a binding scope. Within scope, an unqualified selector or expansion
//! resolves on `BindingRecord`'s effective declared surface, like any other
//! element type: inherited `Key` and `DescribedBy` are available, and a name
//! `BindingRecord` does not declare fails as undeclared. A selector qualified by
//! `SourceBindingName` (see [`super::selector`]) selects a bound variable's
//! property, and only `Filter` and `OrderBy` receive the scope that makes it
//! valid; attached predicates, including `ExtendBindings`' target-local one,
//! never do.

use std::collections::HashSet;
use std::sync::Arc;

use base_types::{BaseValue, MapEnumValue, MapString};
use core_types::{HolonError, RelationshipName};
use type_names::{
    holon_type_descriptor_key, CoreHolonTypeName, CoreRelationshipTypeName, QueryHolonTypeName,
    QueryPropertyTypeName, QueryRelationshipTypeName, ToRelationshipName,
};

use super::bindings::{self, BindingSchema};
use super::predicate::{self, ResolvedPredicate};
use super::{distinct, element_type, order_by, pagination, projection};
use crate::core_shared_objects::transactions::TransactionContext;
use crate::descriptors::accessor_helpers::{
    optional_single_related, related_members, require_single_related,
};
use crate::descriptors::{
    classify_holon_type, require_holon_type, resolve_core_descriptor, Descriptor, HolonDescriptor,
};
use crate::reference_layer::{
    DefinitionIdentity, HolonReference, ReadableHolon, TransientReference, WritableHolon,
};

/// Keys of the transient runtime records created per invocation.
const EXECUTION_INSTANCE_KEY: &str = "execution-instance";
const QUERY_EXPRESSION_EXECUTION_KEY: &str = "query-expression-execution";
const QUERY_RESULT_KEY: &str = "query-result";
const QUERY_INPUT_COLLECTION_KEY: &str = "query-input-collection";

/// Typed entry over a saved or staged holon whose type is `Query`.
#[derive(Debug, Clone)]
pub struct QueryReference(HolonReference);

/// Typed entry over a holon whose type is `HolonCollection`.
///
/// The collection holon is supplied by the caller (or produced by an operator)
/// and linked by identity; this wrapper only proves its kind at the QueryCore
/// boundary.
#[derive(Debug, Clone)]
pub struct HolonCollectionReference(HolonReference);

/// Typed entry over a holon whose type is `HolonSpace`, supplied by the caller
/// as the invocation's focal space.
#[derive(Debug, Clone)]
pub struct FocalSpaceReference(HolonReference);

impl HolonCollectionReference {
    /// Wraps a holon reference after verifying its type is `HolonCollection`.
    pub fn new(reference: HolonReference) -> Result<Self, HolonError> {
        require_holon_type(&reference, &CoreHolonTypeName::HolonCollection.as_holon_name())?;
        Ok(Self(reference))
    }

    /// Returns the underlying collection holon reference.
    pub fn as_holon_reference(&self) -> &HolonReference {
        &self.0
    }

    /// The collection's declared element type: its single `ElementType`.
    pub fn element_type(&self) -> Result<HolonDescriptor, HolonError> {
        element_type::declared_element_type(&self.0)
    }

    /// Inflates the runtime member view of this collection holon.
    ///
    /// Only operators that iterate call this; the holon itself stays the
    /// identity carrier across every boundary. Members come back in authored
    /// order with duplicate occurrences intact.
    pub fn members(&self) -> Result<Vec<HolonReference>, HolonError> {
        related_members(&self.0, CoreRelationshipTypeName::CollectionMembers)
    }
}

impl FocalSpaceReference {
    /// Wraps a holon reference after verifying its type is `HolonSpace`.
    pub fn new(reference: HolonReference) -> Result<Self, HolonError> {
        require_holon_type(&reference, &CoreHolonTypeName::HolonSpace.as_holon_name())?;
        Ok(Self(reference))
    }

    /// Returns the underlying space holon reference.
    pub fn as_holon_reference(&self) -> &HolonReference {
        &self.0
    }
}

impl QueryReference {
    /// Wraps a holon reference after verifying its type is `Query`.
    pub fn new(reference: HolonReference) -> Result<Self, HolonError> {
        require_holon_type(&reference, &QueryHolonTypeName::Query.as_holon_name())?;
        Ok(Self(reference))
    }

    /// Creates the transient runtime records for one invocation without running it.
    ///
    /// `focal_space` is the invocation context, recorded on the `ExecutionInstance`
    /// only. `input` is the caller's explicit collection holon, linked as `Input`
    /// by identity when the root expression takes one (see the module docs for the
    /// per-kind contract); it must declare exactly one `ElementType`. `bindings`
    /// are invocation-level `QueryParameterBinding` references. Their resolution
    /// is not implemented (QRY6), so a nonempty list is refused with
    /// `HolonError::NotImplemented` as the first operation — before root/input
    /// validation and before any runtime record is created. This is the single
    /// refusal point: the single-holon helper and the QueryDance adapter forward
    /// their bindings here. An empty list proceeds. Both records start `Pending`.
    pub fn begin_execution(
        &self,
        context: &Arc<TransactionContext>,
        focal_space: FocalSpaceReference,
        input: Option<HolonCollectionReference>,
        bindings: Vec<HolonReference>,
    ) -> Result<QueryExecution, HolonError> {
        if !bindings.is_empty() {
            return Err(HolonError::NotImplemented(format!(
                "query invocation parameter bindings ({} supplied)",
                bindings.len()
            )));
        }
        let root_expression =
            require_single_related(&self.0, QueryRelationshipTypeName::RootExpression)?;
        let root_kind = ExpressionKind::classify(&root_expression)?;
        let input = root_kind.validate_root_input(&root_expression, input)?;
        if let Some(input) = &input {
            input.element_type()?;
        }

        let mut instance = new_runtime_record(
            context,
            EXECUTION_INSTANCE_KEY,
            QueryHolonTypeName::ExecutionInstance,
        )?;
        instance
            .add_related_holons(QueryRelationshipTypeName::ExecutesQuery, vec![self.0.clone()])?
            .add_related_holons(QueryRelationshipTypeName::FocalSpace, vec![focal_space.0])?;

        let mut root_execution = new_runtime_record(
            context,
            &format!("{QUERY_EXPRESSION_EXECUTION_KEY}-0"),
            QueryHolonTypeName::QueryExpressionExecution,
        )?;
        root_execution.add_related_holons(
            QueryRelationshipTypeName::ExecutesExpression,
            vec![root_expression.clone()],
        )?;
        if let Some(input) = input {
            root_execution.add_related_holons(QueryRelationshipTypeName::Input, vec![input.0])?;
        }

        instance.add_related_holons(
            QueryRelationshipTypeName::ExpressionExecutions,
            vec![root_execution.clone().into()],
        )?;

        Ok(QueryExecution {
            instance,
            executions: vec![root_execution],
            active_step: None,
            root_expression,
            root_kind,
        })
    }
}

/// Explicit direct-invocation convenience for a single source holon.
///
/// Normalizes `source` into a transient singleton `HolonCollection` holon and
/// delegates to the canonical collection-reference path, so QueryCore and every
/// expression continue to consume collection references only. The singleton's
/// declared `ElementType` is the source's own describing descriptor: with one
/// known source, that type is the collection's contract. Deliberately not a
/// `From<HolonReference>` conversion and not available on the Dance route: the
/// wire/schema contract stays collection-shaped.
impl QueryReference {
    pub fn begin_execution_for_holon(
        &self,
        context: &Arc<TransactionContext>,
        focal_space: FocalSpaceReference,
        source: HolonReference,
        bindings: Vec<HolonReference>,
    ) -> Result<QueryExecution, HolonError> {
        if !bindings.is_empty() {
            // Delegate the refusal before any holon exists.
            return self.begin_execution(context, focal_space, None, bindings);
        }
        let element_type = source.holon_descriptor()?;
        let collection =
            new_collection_holon(context, QUERY_INPUT_COLLECTION_KEY, vec![source], &element_type)?;
        let input = HolonCollectionReference(collection.into());
        self.begin_execution(context, focal_space, Some(input), bindings)
    }
}

/// Transient runtime state for one Query invocation.
#[derive(Debug)]
pub struct QueryExecution {
    instance: TransientReference,
    /// One record per executed step, in chain order. The root is `executions[0]`;
    /// later entries are created as the `Next` walk reaches them.
    executions: Vec<TransientReference>,
    /// Index of the step currently executing, cleared once it completes. A
    /// failure is charged to this step only; an error raised between steps
    /// (reading `Next`, the cycle check) fails the instance alone.
    active_step: Option<usize>,
    root_expression: HolonReference,
    root_kind: ExpressionKind,
}

impl QueryExecution {
    /// The transient `ExecutionInstance` record.
    pub fn instance(&self) -> &TransientReference {
        &self.instance
    }

    /// The transient root `QueryExpressionExecution` record.
    pub fn root_execution(&self) -> &TransientReference {
        &self.executions[0]
    }

    /// The transient `QueryExpressionExecution` records in chain order.
    pub fn executions(&self) -> &[TransientReference] {
        &self.executions
    }

    /// Executes the root expression and each `Next` successor in turn.
    ///
    /// Every record progresses to `Running` as its step begins. On success each
    /// step's members are materialized into a transient `HolonCollection` holon
    /// declaring the step's output `ElementType`, linked as that step's
    /// `Result`; the step becomes `Complete`, and the holon becomes the next
    /// step's `Input` by identity. The final step's result is also linked as
    /// `ExecutionInstance.ExecutionResult` and returned. On any failure the
    /// instance becomes `Failed`, no `ExecutionResult` is recorded, later steps
    /// are never created, and the error propagates unchanged. A step that was
    /// executing when the error occurred becomes `Failed` with no `Result`; a
    /// step that already completed keeps `Complete` and its `Result`, even when
    /// the error comes from continuing past it (an unreadable `Next`, a cycle).
    pub fn run(mut self) -> Result<HolonCollectionReference, HolonError> {
        set_status(&mut self.instance, ExecutionStatus::Running)?;

        match self.execute_chain() {
            Ok(result) => {
                set_status(&mut self.instance, ExecutionStatus::Complete)?;
                Ok(result)
            }
            Err(error) => {
                // Only the step that was executing fails; completed steps keep
                // the `Complete` they legitimately reached.
                if let Some(step) = self.active_step {
                    set_status(&mut self.executions[step], ExecutionStatus::Failed)?;
                }
                set_status(&mut self.instance, ExecutionStatus::Failed)?;
                Err(error)
            }
        }
    }

    fn execute_chain(&mut self) -> Result<HolonCollectionReference, HolonError> {
        let context = self.instance.bound_context();
        let mut expression = self.root_expression.clone();
        // `Next` cardinality permits a cycle (`A -Next-> B -Next-> A` satisfies
        // both `Next` and `Previous` as ZeroOrOne), which no schema or commit
        // check rejects. Terminate on the repeated expression rather than
        // looping forever; this is not a result-size guard — fan-out across a
        // chain is expected until the predicate/operator track lands. Visits are
        // keyed by definition identity: diagnostic reference strings abbreviate
        // temporary ids, so distinct keyless expressions would collide.
        let mut visited: HashSet<DefinitionIdentity> = HashSet::new();
        visited.insert(DefinitionIdentity::for_reference(&expression, &context)?);
        // The predecessor's published schema; a root never has one.
        let mut input_schema: Option<BindingSchema> = None;

        loop {
            let step = self.executions.len() - 1;
            self.active_step = Some(step);
            set_status(&mut self.executions[step], ExecutionStatus::Running)?;
            // The root was classified by `begin_execution`. A successor is
            // classified only once its own record exists, so a failure here is
            // charged to it rather than to its completed predecessor.
            let kind = if step == 0 {
                self.root_kind.clone()
            } else {
                ExpressionKind::classify(&expression)?
            };

            // Position is a contract violation independent of any predicate, so
            // it is reported first.
            if matches!(kind, ExpressionKind::SeedHolons) && step > 0 {
                return Err(HolonError::InvalidParameter(
                    "SeedHolons is a source expression and must be the root".to_string(),
                ));
            }
            // Every step is checked, not just the root: a misplaced predicate on
            // a chained successor must not pass through unfiltered either.
            reject_misplaced_predicates(&expression, &kind)?;

            let (members, element_type, result_schema) = match &kind {
                ExpressionKind::SeedHolons => {
                    let (members, element_type) =
                        seed_holons(&self.instance.clone().into(), &expression)?;
                    (members, element_type, None)
                }
                ExpressionKind::Expand => {
                    let (members, element_type) = expand(
                        &self.step_input(step)?,
                        &expansion_name(&expression)?,
                        &expression,
                    )?;
                    (members, element_type, None)
                }
                // The predicate is validated against the declared type before
                // any member is read, so it fails even for an empty collection.
                // Only the predecessor's binding schema lets a leaf select a
                // bound variable.
                ExpressionKind::Filter => {
                    let input = self.step_input(step)?;
                    let element_type = input.element_type()?;
                    let definition =
                        require_single_related(&expression, QueryRelationshipTypeName::Predicate)?;
                    let predicate = match &input_schema {
                        Some(scope) => {
                            predicate::validate_in_scope(&definition, &element_type, scope)?
                        }
                        None => predicate::validate(&definition, &element_type)?,
                    };
                    (predicate::filter(&input.members()?, &predicate)?, element_type, input_schema)
                }
                // Specs and their selectors are resolved against the declared
                // type, or a bound variable's declared type within binding
                // scope, before any member is read, so an invalid spec fails
                // even for an empty collection.
                ExpressionKind::OrderBy => {
                    let input = self.step_input(step)?;
                    let element_type = input.element_type()?;
                    let members = order_by::order_by(
                        &expression,
                        &element_type,
                        input_schema.as_ref(),
                        &input.members()?,
                    )?;
                    (members, element_type, input_schema)
                }
                // Parameter-free: no argument to validate before reading input.
                ExpressionKind::Distinct => {
                    let input = self.step_input(step)?;
                    (distinct::distinct(&input.members()?), input.element_type()?, input_schema)
                }
                // The count is read before the input, so an invalid count fails
                // even for an empty collection.
                ExpressionKind::Skip => {
                    let count =
                        pagination::read_count(&expression, QueryPropertyTypeName::SkipCount)?;
                    let input = self.step_input(step)?;
                    (
                        pagination::skip(&input.members()?, count),
                        input.element_type()?,
                        input_schema,
                    )
                }
                ExpressionKind::Limit => {
                    let count =
                        pagination::read_count(&expression, QueryPropertyTypeName::LimitCount)?;
                    let input = self.step_input(step)?;
                    (
                        pagination::limit(&input.members()?, count),
                        input.element_type()?,
                        input_schema,
                    )
                }
                ExpressionKind::Bind => {
                    let (members, element_type, schema) =
                        bindings::bind(&context, &self.step_input(step)?, &expression)?;
                    (members, element_type, Some(schema))
                }
                ExpressionKind::ExtendBindings => {
                    let (members, element_type, schema) = bindings::extend_bindings(
                        &context,
                        &self.step_input(step)?,
                        input_schema.as_ref(),
                        &expression,
                    )?;
                    (members, element_type, Some(schema))
                }
                // The definition and output contract are resolved before any member
                // is read. A generated Schema is recorded as soon as it is complete
                // and stays recorded if materialization then fails; the step still
                // publishes no Result. No binding schema follows: Project ends scope.
                ExpressionKind::Project => {
                    let input = self.step_input(step)?;
                    let projection = projection::resolve_definition(
                        &context,
                        &expression,
                        &input.element_type()?,
                    )?;
                    let contract = projection::build_output_contract(
                        &context,
                        &self.executions[step].clone().into(),
                        &projection,
                    )?;
                    if let Some(schema) = contract.generated_schema() {
                        self.executions[step].add_related_holons(
                            QueryRelationshipTypeName::GeneratedSchema,
                            vec![schema.clone()],
                        )?;
                    }
                    let members = projection::materialize(
                        &context,
                        &input.members()?,
                        &projection,
                        &contract,
                    )?;
                    (members, contract.output_type(), None)
                }
                ExpressionKind::Unsupported(type_name) => {
                    return Err(HolonError::NotImplemented(format!(
                        "QueryExpression execution: {type_name}"
                    )))
                }
            };

            let result = new_collection_holon(
                &context,
                &format!("{QUERY_RESULT_KEY}-{step}"),
                members,
                &element_type,
            )?;
            let result_reference: HolonReference = result.into();
            self.executions[step].add_related_holons(
                QueryRelationshipTypeName::Result,
                vec![result_reference.clone()],
            )?;
            if let Some(schema) = &result_schema {
                self.executions[step].add_related_holons(
                    QueryRelationshipTypeName::ResultBindingSchema,
                    vec![schema.holon().clone()],
                )?;
            }
            set_status(&mut self.executions[step], ExecutionStatus::Complete)?;
            input_schema = result_schema;
            self.active_step = None;

            // Continuation errors from here to the next iteration concern the
            // expression graph, not an operator: they fail the instance only.
            let Some(next) = optional_single_related(&expression, QueryRelationshipTypeName::Next)?
            else {
                self.instance.add_related_holons(
                    QueryRelationshipTypeName::ExecutionResult,
                    vec![result_reference.clone()],
                )?;
                return Ok(HolonCollectionReference(result_reference));
            };
            if !visited.insert(DefinitionIdentity::for_reference(&next, &context)?) {
                return Err(HolonError::InvalidParameter(format!(
                    "QueryExpression chain revisits {} through Next; the expression graph is cyclic",
                    next.summarize()?
                )));
            }

            let mut record = new_runtime_record(
                &context,
                &format!("{QUERY_EXPRESSION_EXECUTION_KEY}-{}", step + 1),
                QueryHolonTypeName::QueryExpressionExecution,
            )?;
            record
                .add_related_holons(
                    QueryRelationshipTypeName::ExecutesExpression,
                    vec![next.clone()],
                )?
                .add_related_holons(QueryRelationshipTypeName::Input, vec![result_reference])?;
            self.instance.add_related_holons(
                QueryRelationshipTypeName::ExpressionExecutions,
                vec![record.clone().into()],
            )?;
            self.executions.push(record);
            expression = next;
        }
    }

    /// The `Input` collection of a transform step. Root: the caller's
    /// collection. Non-root: the predecessor's result, linked when this record
    /// was created.
    fn step_input(&self, step: usize) -> Result<HolonCollectionReference, HolonError> {
        Ok(HolonCollectionReference(require_single_related(
            &self.executions[step].clone().into(),
            QueryRelationshipTypeName::Input,
        )?))
    }
}

/// Concrete expression kinds the runtime recognizes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExpressionKind {
    SeedHolons,
    Expand,
    Filter,
    OrderBy,
    Distinct,
    Skip,
    Limit,
    Bind,
    ExtendBindings,
    Project,
    Unsupported(String),
}

impl ExpressionKind {
    /// Classifies `expression` by the nearest supported expression type in its
    /// descriptor lineage, so an extension of a supported kind executes as that
    /// kind. Any other type is `Unsupported` and reaches the `NotImplemented`
    /// boundary at run time.
    fn classify(expression: &HolonReference) -> Result<Self, HolonError> {
        let supported = [
            (QueryHolonTypeName::SeedHolons, Self::SeedHolons),
            (QueryHolonTypeName::Expand, Self::Expand),
            (QueryHolonTypeName::Filter, Self::Filter),
            (QueryHolonTypeName::OrderBy, Self::OrderBy),
            (QueryHolonTypeName::Distinct, Self::Distinct),
            (QueryHolonTypeName::Skip, Self::Skip),
            (QueryHolonTypeName::Limit, Self::Limit),
            (QueryHolonTypeName::Bind, Self::Bind),
            (QueryHolonTypeName::ExtendBindings, Self::ExtendBindings),
            (QueryHolonTypeName::Project, Self::Project),
        ]
        .map(|(type_name, kind)| (type_name.as_holon_name(), kind));
        match classify_holon_type(expression, &supported)? {
            Some(kind) => Ok(kind),
            None => Ok(Self::Unsupported(expression.holon_descriptor()?.header().type_name()?.0)),
        }
    }

    /// Applies the root input contract: a source takes no collection operand, a
    /// transform requires one, `ExtendBindings` cannot be a root at all, and an
    /// unrecognized kind passes the operand through unchanged so it still
    /// reaches the `NotImplemented` boundary at run time.
    fn validate_root_input(
        &self,
        expression: &HolonReference,
        input: Option<HolonCollectionReference>,
    ) -> Result<Option<HolonCollectionReference>, HolonError> {
        match (self, input) {
            (Self::SeedHolons, Some(_)) => Err(HolonError::InvalidParameter(
                "SeedHolons is a source expression and accepts no input collection".to_string(),
            )),
            (Self::ExtendBindings, _) => Err(HolonError::InvalidParameter(format!(
                "ExtendBindings {} is successor-only: a root has no input binding schema",
                expression.summarize()?
            ))),
            (
                Self::Expand
                | Self::Filter
                | Self::OrderBy
                | Self::Distinct
                | Self::Skip
                | Self::Limit
                | Self::Bind
                | Self::Project,
                None,
            ) => Err(HolonError::MissingRequiredRelationship {
                relationship: QueryRelationshipTypeName::Input.to_relationship_name().to_string(),
                descriptor: expression.summarize()?,
            }),
            (_, input) => Ok(input),
        }
    }
}

/// `SeedHolons`: expands the focal space recorded on the execution instance over
/// its `Owns` relationship. `Owns` is resolved through the space's descriptor
/// first, so an unsupported or ambiguous name surfaces as the descriptor's own
/// error rather than as an empty result; its target type is the result's
/// declared `ElementType`. No narrower type is inferred from the owned holons.
///
/// An attached `SeedPredicate` is validated against that target type before the
/// owned holons are read, then filters them.
fn seed_holons(
    instance: &HolonReference,
    expression: &HolonReference,
) -> Result<(Vec<HolonReference>, HolonDescriptor), HolonError> {
    let focal_space = require_single_related(instance, QueryRelationshipTypeName::FocalSpace)?;
    let owns = CoreRelationshipTypeName::Owns.to_relationship_name();
    let element_type =
        element_type::expansion_target_type(&focal_space.holon_descriptor()?, &owns)?;
    let predicate =
        attached_predicate(expression, QueryRelationshipTypeName::SeedPredicate, &element_type)?;
    let members = related_members(&focal_space, owns)?;
    Ok((apply_attached_predicate(members, predicate.as_ref())?, element_type))
}

/// Refuses a predicate attached at a point its expression kind does not own.
///
/// Transient and staged definitions may carry undeclared attachments. Saved
/// definitions are navigated only over their effective declared contract; an
/// attachment absent from that contract is not a relationship to probe.
fn reject_misplaced_predicates(
    expression: &HolonReference,
    kind: &ExpressionKind,
) -> Result<(), HolonError> {
    let declared = if expression.is_saved() {
        Some(
            expression
                .effective_descriptor()?
                .declared_relationships()?
                .into_iter()
                .map(|relationship| relationship.base_relationship_name())
                .collect::<Result<HashSet<_>, _>>()?,
        )
    } else {
        None
    };
    for (relationship, owners) in [
        (QueryRelationshipTypeName::SeedPredicate, &[ExpressionKind::SeedHolons][..]),
        (
            QueryRelationshipTypeName::ExpansionPredicate,
            &[ExpressionKind::Expand, ExpressionKind::ExtendBindings][..],
        ),
    ] {
        if owners.contains(kind) {
            continue;
        }
        if declared
            .as_ref()
            .is_some_and(|names| !names.contains(&relationship.clone().to_relationship_name()))
        {
            continue;
        }
        if !related_members(expression, relationship.clone())?.is_empty() {
            let owners =
                owners.iter().map(|owner| format!("{owner:?}")).collect::<Vec<_>>().join(" or ");
            return Err(HolonError::InvalidParameter(format!(
                "{} is attached to {}, which is not a {owners} expression",
                relationship.to_relationship_name(),
                expression.summarize()?
            )));
        }
    }
    Ok(())
}

/// Validates the predicate attached over `relationship`, if any, against the
/// declared type of the members it will filter. Several attachments are a
/// `MultipleRelatedHolons` error.
///
/// Attached predicates filter ordinary candidates, never binding records, so
/// they are validated without binding scope and refuse qualified leaves.
fn attached_predicate(
    expression: &HolonReference,
    relationship: QueryRelationshipTypeName,
    element_type: &HolonDescriptor,
) -> Result<Option<ResolvedPredicate>, HolonError> {
    optional_single_related(expression, relationship)?
        .map(|predicate| predicate::validate(&predicate, element_type))
        .transpose()
}

fn apply_attached_predicate(
    members: Vec<HolonReference>,
    predicate: Option<&ResolvedPredicate>,
) -> Result<Vec<HolonReference>, HolonError> {
    match predicate {
        Some(predicate) => predicate::filter(&members, predicate),
        None => Ok(members),
    }
}

/// `Expand`: navigates every member of `input` over `relationship_name`.
///
/// The name is resolved once, against the input's declared `ElementType`, so
/// declared and inverse navigation are both available and the descriptor's
/// errors (`DescriptorDeclarationNotFound`, `AmbiguousRelationshipTraversal`,
/// `UnsupportedStagedTraversal`) propagate unchanged — even for empty input. The
/// resolved relationship's target type is the result's declared `ElementType`.
/// Results append in source-traversal order then storage order; a member with
/// no targets contributes nothing and is not an error.
///
/// An attached `ExpansionPredicate` is validated against the target type before
/// any member is navigated, then filters the navigated targets.
fn expand(
    input: &HolonCollectionReference,
    relationship_name: &RelationshipName,
    expression: &HolonReference,
) -> Result<(Vec<HolonReference>, HolonDescriptor), HolonError> {
    let element_type =
        element_type::expansion_target_type(&input.element_type()?, relationship_name)?;
    let predicate = attached_predicate(
        expression,
        QueryRelationshipTypeName::ExpansionPredicate,
        &element_type,
    )?;
    let mut members = Vec::new();
    for source in input.members()? {
        members.extend(related_members(&source, relationship_name)?);
    }
    Ok((apply_attached_predicate(members, predicate.as_ref())?, element_type))
}

/// Reads the relationship name an `Expand` definition navigates.
fn expansion_name(expression: &HolonReference) -> Result<RelationshipName, HolonError> {
    match expression.property_value(QueryPropertyTypeName::ExpansionRelationshipName)? {
        Some(BaseValue::StringValue(name)) => Ok(RelationshipName(name)),
        Some(other) => {
            Err(HolonError::UnexpectedValueType(format!("{other:?}"), "String".to_string()))
        }
        None => Err(HolonError::EmptyField(
            QueryPropertyTypeName::ExpansionRelationshipName.as_property_name().to_string(),
        )),
    }
}

/// Materializes `members` as a transient `HolonCollection` holon declaring
/// `element_type`, appended in the given order (duplicates retained).
fn new_collection_holon(
    context: &Arc<TransactionContext>,
    key: &str,
    members: Vec<HolonReference>,
    element_type: &HolonDescriptor,
) -> Result<TransientReference, HolonError> {
    let mut collection = context.mutation().new_holon(Some(MapString(key.to_string())))?;
    collection.with_descriptor(resolve_core_descriptor(
        context,
        &holon_type_descriptor_key(&CoreHolonTypeName::HolonCollection.as_holon_name()).0,
    )?)?;
    collection.add_related_holons(
        CoreRelationshipTypeName::ElementType,
        vec![element_type.holon().clone()],
    )?;
    collection.prepare_relationship_occurrence_identity(
        &CoreRelationshipTypeName::CollectionMembers.to_relationship_name(),
    )?;
    if !members.is_empty() {
        collection.add_related_holons(CoreRelationshipTypeName::CollectionMembers, members)?;
    }
    Ok(collection)
}

/// Lifecycle states the runtime records, mirrored from `QueryExecutionStatus.MapEnumValueType`.
#[derive(Debug, Clone, Copy)]
enum ExecutionStatus {
    Pending,
    Running,
    Complete,
    Failed,
}

impl ExecutionStatus {
    fn as_enum_value(self) -> MapEnumValue {
        let variant = match self {
            Self::Pending => "Pending",
            Self::Running => "Running",
            Self::Complete => "Complete",
            Self::Failed => "Failed",
        };
        MapEnumValue(MapString(variant.to_string()))
    }
}

fn new_runtime_record(
    context: &Arc<TransactionContext>,
    key: &str,
    record_type: QueryHolonTypeName,
) -> Result<TransientReference, HolonError> {
    let mut record = context.mutation().new_holon(Some(MapString(key.to_string())))?;
    record.with_descriptor(resolve_core_descriptor(
        context,
        &holon_type_descriptor_key(&record_type.as_holon_name()).0,
    )?)?;
    set_status(&mut record, ExecutionStatus::Pending)?;
    Ok(record)
}

fn set_status(record: &mut TransientReference, status: ExecutionStatus) -> Result<(), HolonError> {
    record.with_property_value(QueryPropertyTypeName::ExecutionStatus, status.as_enum_value())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use base_types::{BaseValue, MapBoolean, MapInteger};
    use core_types::{HolonId, LocalId, PropertyMap};
    use type_names::{
        CoreOperatorTypeName, CorePropertyTypeName, QueryHolonTypeName as Q, ToPropertyName,
    };

    use super::*;
    use crate::core_shared_objects::holon::SavedHolon;
    use crate::descriptors::test_support::{
        build_context, build_context_with_relationship_contracts, core_operator,
        new_descriptor_holon, new_holon_type_descriptor, new_property_descriptor_holon,
        new_test_holon,
    };

    /// Stages the canonical `<type_name>.HolonType` descriptor, optionally
    /// extending `parent`, so identity-based admission can resolve it by key.
    fn stage_canonical(
        context: &Arc<TransactionContext>,
        type_name: &str,
        parent: Option<&HolonReference>,
    ) -> HolonReference {
        let mut descriptor =
            new_holon_type_descriptor(context, &format!("{type_name}.HolonType"), type_name)
                .unwrap();
        if let Some(parent) = parent {
            descriptor
                .add_related_holons(CoreRelationshipTypeName::Extends, vec![parent.clone()])
                .unwrap();
        }
        context.mutation().stage_new_holon(descriptor).unwrap().into()
    }

    /// A transient holon described by `descriptor`.
    fn instance_of(
        context: &Arc<TransactionContext>,
        key: &str,
        descriptor: HolonReference,
    ) -> HolonReference {
        let mut holon = new_test_holon(context, key).unwrap();
        holon.with_descriptor(descriptor).unwrap();
        holon.into()
    }

    // ---- QRY1 constructor guards -------------------------------------------

    #[test]
    fn query_reference_rejects_non_query_descriptor() {
        let context = build_context();
        stage_canonical(&context, "Query", None);
        let not_query = stage_canonical(&context, "NotAQuery", None);

        let error =
            QueryReference::new(instance_of(&context, "some-holon", not_query)).unwrap_err();
        assert!(
            matches!(&error, HolonError::WrongDescriptorKind { expected, found, .. }
                if expected == "Query" && found == "NotAQuery"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn holon_collection_reference_rejects_non_collection_descriptor() {
        let context = build_context();
        stage_canonical(&context, "HolonCollection", None);
        let not_collection = stage_canonical(&context, "NotACollection", None);

        let error =
            HolonCollectionReference::new(instance_of(&context, "some-holon", not_collection))
                .unwrap_err();
        assert!(
            matches!(&error, HolonError::WrongDescriptorKind { expected, found, .. }
                if expected == "HolonCollection" && found == "NotACollection"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn new_query_memberships_have_fresh_ids_including_empty_results() -> Result<(), HolonError> {
        let context = build_context();
        stage_canonical(&context, "HolonCollection", None);
        let element_type = HolonDescriptor::from_holon(stage_canonical(&context, "Element", None));
        let target: HolonReference = context.mutation().new_holon(None)?.into();
        let members = vec![target.clone(), target];
        let first = new_collection_holon(&context, "first", members.clone(), &element_type)?;
        let second = new_collection_holon(&context, "second", members.clone(), &element_type)?;
        let first =
            first.related_holons(CoreRelationshipTypeName::CollectionMembers)?.snapshot()?;
        let second =
            second.related_holons(CoreRelationshipTypeName::CollectionMembers)?.snapshot()?;
        assert_eq!(first.get_members(), &members);
        assert_eq!(second.get_members(), &members);
        assert_ne!(first.occurrence_ids(), second.occurrence_ids());
        assert_ne!(first.occurrence_ids().unwrap()[0], first.occurrence_ids().unwrap()[1]);
        let empty = new_collection_holon(&context, "empty", Vec::new(), &element_type)?;
        assert_eq!(
            empty
                .related_holons(CoreRelationshipTypeName::CollectionMembers)?
                .read()?
                .occurrence_ids(),
            Some([].as_slice())
        );
        Ok(())
    }

    #[test]
    fn holon_collection_reference_accepts_collection_descriptor() {
        let context = build_context();
        let collection_type = stage_canonical(&context, "HolonCollection", None);

        assert!(HolonCollectionReference::new(instance_of(
            &context,
            "a-collection",
            collection_type
        ))
        .is_ok());
    }

    #[test]
    fn query_reference_accepts_query_descriptor() {
        let context = build_context();
        let query_type = stage_canonical(&context, "Query", None);

        assert!(QueryReference::new(instance_of(&context, "a-query", query_type)).is_ok());
    }

    #[test]
    fn query_reference_accepts_an_extension_of_query() {
        let context = build_context();
        let query_type = stage_canonical(&context, "Query", None);
        let saved_search = stage_canonical(&context, "SavedSearch", Some(&query_type));

        assert!(QueryReference::new(instance_of(&context, "a-search", saved_search)).is_ok());
    }

    #[test]
    fn query_reference_rejects_a_same_named_unrelated_descriptor() {
        let context = build_context();
        stage_canonical(&context, "Query", None);
        // Named `Query`, but not the canonical descriptor and not extending it.
        let impostor = new_holon_type_descriptor(&context, "Impostor.Query", "Query").unwrap();

        let error =
            QueryReference::new(instance_of(&context, "impostor", impostor.into())).unwrap_err();
        assert!(
            matches!(&error, HolonError::WrongDescriptorKind { expected, .. } if expected == "Query"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn focal_space_reference_rejects_non_space_descriptor() {
        let context = build_context();
        stage_canonical(&context, "HolonSpace", None);
        let not_space = stage_canonical(&context, "NotASpace", None);

        let error =
            FocalSpaceReference::new(instance_of(&context, "some-holon", not_space)).unwrap_err();
        assert!(
            matches!(&error, HolonError::WrongDescriptorKind { expected, found, .. }
                if expected == "HolonSpace" && found == "NotASpace"),
            "unexpected error: {error:?}"
        );
    }

    // ---- QRY2 execution fixture ---------------------------------------------
    //
    // Saved graph (ids are LocalId byte values):
    //   1  space            DescribedBy -> 2 ; Owns -> [10, 11, 12, 11]  (duplicate on purpose)
    //   2  HolonSpace type  SourceOf   -> [3]  (materialized inverse index)
    //   3  Owns inverse     Extends    -> [4] ; TargetType -> 8
    //   4  InverseRelationshipType
    //   5  ExecutionInstance.HolonType, 6 QueryExpressionExecution.HolonType,
    //   7  HolonCollection.HolonType   (resolved by key for the runtime records)
    //   8  HolonType root   (the Owns target type: SeedHolons' declared ElementType)
    //   10, 11, 12  owned holons, described as Books: 10 AuthoredBy -> [24],
    //               11 -> [29], 12 -> none. Seeds are declared as the root type,
    //               so AuthoredBy is reachable only from a Book-typed collection.
    //
    // Expand graph — a declared name licensed on the source type and an inverse
    // name reached through the target type's materialized SourceOf index:
    //   20 book-a   DescribedBy -> 21 ; AuthoredBy -> [24, 29]
    //   27 book-b   DescribedBy -> 21 ; AuthoredBy -> [24]
    //   28 book-c   DescribedBy -> 21 ; (no AuthoredBy occurrence — legal empty)
    //   21 BookType      InstanceRelationships -> [22]
    //   22 AuthoredBy declared   Extends -> [23] ; TargetType -> 25
    //   23 DeclaredRelationshipType
    //   24 person-1  DescribedBy -> 25 ; AuthorOf -> [20, 27]
    //   29 person-2  DescribedBy -> 25
    //   25 PersonType     SourceOf -> [26]
    //   26 AuthorOf inverse       Extends -> [4] ; TargetType -> 21
    //
    // Correlated graph — a third type reached from Person:
    //   25 PersonType     InstanceRelationships -> [41]
    //   41 LivesIn declared       Extends -> [23] ; TargetType -> 40
    //   40 CityType
    //   24 person-1  LivesIn -> [42 paris, 43 lyon] ; 29 person-2 LivesIn -> [44 rome]
    // Definitions (Query, SeedHolons, Expand, …) are transient, described by
    // canonical `<TypeName>.HolonType` descriptors staged on first use: the
    // runtime admits and classifies by descriptor identity.

    const BOOK: u8 = 21;
    const PERSON: u8 = 25;
    const CITY: u8 = 40;
    const HOLON_TYPE_ROOT: u8 = 8;

    fn id(value: u8) -> HolonId {
        HolonId::Local(LocalId(vec![value; 39]))
    }

    fn properties(values: &[(&str, &str)]) -> PropertyMap {
        values
            .iter()
            .map(|(name, value)| {
                (name.to_property_name(), BaseValue::StringValue(MapString((*value).to_owned())))
            })
            .collect()
    }

    /// Like [`properties`], plus boolean entries. A declared `RelationshipType`
    /// descriptor must carry `IsDefinitional`: the cache-policy classifier reads
    /// it to choose between `Reuse` and an age-bounded policy, so a declared name
    /// read through the ordinary relationship path fails without it.
    ///
    /// Values here mirror the real descriptor being modelled, not
    /// `descriptors::test_support`'s generic `false`. `AuthoredBy` is
    /// `IsDefinitional: true` in `generated/json-imports/test/`, so the fixture
    /// exercises the same `Reuse` policy production does. Do not "normalize" it
    /// to `false`: that silently moves these tests onto the `Fresh` path and
    /// leaves declared-relationship cache reuse untested.
    fn properties_with_flags(values: &[(&str, &str)], flags: &[(&str, bool)]) -> PropertyMap {
        let mut map = properties(values);
        for (name, value) in flags {
            map.insert(name.to_property_name(), BaseValue::BooleanValue(MapBoolean(*value)));
        }
        map
    }

    fn rel(source: u8, name: CoreRelationshipTypeName) -> (HolonId, RelationshipName) {
        (id(source), name.to_relationship_name())
    }

    fn named(source: u8, name: &str) -> (HolonId, RelationshipName) {
        (id(source), RelationshipName(MapString(name.to_string())))
    }

    fn authored_by(source: u8) -> (HolonId, RelationshipName) {
        named(source, "AuthoredBy")
    }

    fn author_of(source: u8) -> (HolonId, RelationshipName) {
        named(source, "AuthorOf")
    }

    struct Fixture {
        context: Arc<TransactionContext>,
        space: HolonReference,
    }

    fn build_fixture() -> Fixture {
        let snapshots = [
            (1, properties(&[("Key", "space")])),
            (2, properties(&[("Key", "HolonSpace.HolonType"), ("TypeName", "HolonSpace")])),
            (3, properties(&[("Key", "Owns.Inverse"), ("TypeName", "Owns")])),
            (
                4,
                properties(&[
                    ("Key", "InverseRelationshipType.RelationshipType"),
                    ("TypeName", "InverseRelationshipType"),
                ]),
            ),
            (
                5,
                properties(&[
                    ("Key", "ExecutionInstance.HolonType"),
                    ("TypeName", "ExecutionInstance"),
                ]),
            ),
            (
                6,
                properties(&[
                    ("Key", "QueryExpressionExecution.HolonType"),
                    ("TypeName", "QueryExpressionExecution"),
                ]),
            ),
            (
                7,
                properties(&[
                    ("Key", "HolonCollection.HolonType"),
                    ("TypeName", "HolonCollection"),
                ]),
            ),
            (8, properties(&[("Key", "HolonType.TypeDescriptor"), ("TypeName", "HolonType")])),
            (10, properties(&[("Key", "owned-a")])),
            (11, properties(&[("Key", "owned-b")])),
            (12, properties(&[("Key", "owned-c")])),
            (20, properties(&[("Key", "book-a")])),
            (21, properties(&[("Key", "Book.HolonType"), ("TypeName", "Book")])),
            (
                22,
                properties_with_flags(
                    &[("Key", "AuthoredBy.Declared"), ("TypeName", "AuthoredBy")],
                    &[("IsDefinitional", true)],
                ),
            ),
            (
                23,
                properties(&[
                    ("Key", "DeclaredRelationshipType.RelationshipType"),
                    ("TypeName", "DeclaredRelationshipType"),
                ]),
            ),
            (24, properties(&[("Key", "person-1")])),
            (25, properties(&[("Key", "Person.HolonType"), ("TypeName", "Person")])),
            (26, properties(&[("Key", "AuthorOf.Inverse"), ("TypeName", "AuthorOf")])),
            (27, properties(&[("Key", "book-b")])),
            (28, properties(&[("Key", "book-c")])),
            (30, properties(&[("Key", "book-d")])),
            (29, properties(&[("Key", "person-2")])),
            (40, properties(&[("Key", "City.HolonType"), ("TypeName", "City")])),
            (
                41,
                properties_with_flags(
                    &[("Key", "LivesIn.Declared"), ("TypeName", "LivesIn")],
                    &[("IsDefinitional", true)],
                ),
            ),
            (42, properties(&[("Key", "city-paris")])),
            (43, properties(&[("Key", "city-lyon")])),
            (44, properties(&[("Key", "city-rome")])),
        ]
        .into_iter()
        .map(|(value, properties)| {
            SavedHolon::new(LocalId(vec![value; 39]), properties, None, MapInteger(1))
        })
        .collect();
        let relationships = HashMap::from([
            (rel(1, CoreRelationshipTypeName::DescribedBy), vec![id(2)]),
            (rel(1, CoreRelationshipTypeName::Owns), vec![id(10), id(11), id(12), id(11)]),
            (rel(2, CoreRelationshipTypeName::SourceOf), vec![id(3)]),
            (rel(3, CoreRelationshipTypeName::Extends), vec![id(4)]),
            (rel(3, CoreRelationshipTypeName::TargetType), vec![id(HOLON_TYPE_ROOT)]),
            // Owned holons are Books, but Seeds declare only the root type.
            (rel(10, CoreRelationshipTypeName::DescribedBy), vec![id(21)]),
            (rel(11, CoreRelationshipTypeName::DescribedBy), vec![id(21)]),
            (rel(12, CoreRelationshipTypeName::DescribedBy), vec![id(21)]),
            (authored_by(10), vec![id(24)]),
            (authored_by(11), vec![id(29)]),
            // Expand: declared AuthoredBy licensed on BookType
            (rel(20, CoreRelationshipTypeName::DescribedBy), vec![id(21)]),
            (rel(27, CoreRelationshipTypeName::DescribedBy), vec![id(21)]),
            (rel(28, CoreRelationshipTypeName::DescribedBy), vec![id(21)]),
            (rel(30, CoreRelationshipTypeName::DescribedBy), vec![id(21)]),
            (rel(21, CoreRelationshipTypeName::InstanceRelationships), vec![id(22)]),
            (rel(22, CoreRelationshipTypeName::Extends), vec![id(23)]),
            (rel(22, CoreRelationshipTypeName::TargetType), vec![id(PERSON)]),
            (authored_by(20), vec![id(24), id(29)]),
            (authored_by(27), vec![id(24)]),
            // book-d repeats person-1: a duplicate *within one* membership entry, so a
            // second read served from the cache must reproduce it in place.
            (authored_by(30), vec![id(24), id(29), id(24)]),
            // Expand: inverse AuthorOf reached through PersonType's SourceOf index
            (rel(24, CoreRelationshipTypeName::DescribedBy), vec![id(25)]),
            (rel(29, CoreRelationshipTypeName::DescribedBy), vec![id(25)]),
            (rel(25, CoreRelationshipTypeName::SourceOf), vec![id(26)]),
            (rel(26, CoreRelationshipTypeName::Extends), vec![id(4)]),
            (rel(26, CoreRelationshipTypeName::TargetType), vec![id(BOOK)]),
            (author_of(24), vec![id(20), id(27)]),
            // Correlated: LivesIn declared on PersonType, targeting CityType
            (rel(25, CoreRelationshipTypeName::InstanceRelationships), vec![id(41)]),
            (rel(41, CoreRelationshipTypeName::Extends), vec![id(23)]),
            (rel(41, CoreRelationshipTypeName::TargetType), vec![id(CITY)]),
            (rel(42, CoreRelationshipTypeName::DescribedBy), vec![id(CITY)]),
            (rel(43, CoreRelationshipTypeName::DescribedBy), vec![id(CITY)]),
            (rel(44, CoreRelationshipTypeName::DescribedBy), vec![id(CITY)]),
            (named(24, "LivesIn"), vec![id(42), id(43)]),
            (named(29, "LivesIn"), vec![id(44)]),
        ]);
        let context = build_context_with_relationship_contracts(
            snapshots,
            relationships,
            HashMap::new(),
            [id(1), id(10), id(11), id(12), id(20), id(24), id(27), id(28), id(29), id(30)]
                .into_iter()
                .collect(),
        );
        let space = HolonReference::smart_from_id(context.space_read_handle(), id(1));
        Fixture { context, space }
    }

    impl Fixture {
        fn focal_space(&self) -> FocalSpaceReference {
            FocalSpaceReference::new(self.space.clone()).expect("saved space is a HolonSpace")
        }

        /// The canonical `<type_name>.HolonType` descriptor: the fixture's saved
        /// one when it has it, otherwise staged on first use and shared after.
        fn type_descriptor(&self, type_name: &str) -> HolonReference {
            match resolve_core_descriptor(&self.context, &format!("{type_name}.HolonType")) {
                Ok(descriptor) => descriptor,
                Err(HolonError::HolonNotFound(_)) => {
                    stage_canonical(&self.context, type_name, None)
                }
                Err(error) => panic!("resolving {type_name}: {error:?}"),
            }
        }

        /// A transient holon described by the canonical `type_name` descriptor.
        fn described(&self, key: &str, type_name: &str) -> TransientReference {
            let mut holon = new_test_holon(&self.context, key).unwrap();
            holon.with_descriptor(self.type_descriptor(type_name)).unwrap();
            holon
        }

        /// A transient holon whose type is the canonical Query Schema type `kind`.
        fn described_as(&self, key: &str, kind: Q) -> TransientReference {
            self.described(key, &kind.as_holon_name().0)
        }

        /// A transient `PropertySelector` storing `property_name` when given, and
        /// qualified by `variable` when given.
        fn selector(
            &self,
            property_name: Option<BaseValue>,
            variable: Option<&str>,
        ) -> HolonReference {
            let mut selector = self.described_as("selector", Q::PropertySelector);
            if let Some(name) = property_name {
                selector.with_property_value(QueryPropertyTypeName::PropertyName, name).unwrap();
            }
            if let Some(variable) = variable {
                selector
                    .with_property_value(QueryPropertyTypeName::SourceBindingName, variable)
                    .unwrap();
            }
            selector.into()
        }

        /// A comparison leaf applying the saved operator `operator` to the
        /// property its selector names, qualified by `variable` when given.
        fn comparison_on(
            &self,
            property: &str,
            variable: Option<&str>,
            operator: HolonReference,
        ) -> HolonReference {
            let mut leaf = self.described_as("comparison", Q::ComparisonPredicate);
            leaf.add_related_holons(
                QueryRelationshipTypeName::Selector,
                vec![self.selector(Some(text(property)), variable)],
            )
            .unwrap()
            .add_related_holons(QueryRelationshipTypeName::Operator, vec![operator])
            .unwrap();
            leaf.into()
        }

        fn query_with_root(&self, root: &TransientReference) -> QueryReference {
            let mut query = self.described_as("query", Q::Query);
            query
                .add_related_holons(QueryRelationshipTypeName::RootExpression, vec![root.into()])
                .unwrap();
            QueryReference::new(query.into()).unwrap()
        }

        /// An empty collection declaring `Book` as its element type.
        fn collection(&self, key: &str) -> HolonCollectionReference {
            self.collection_of(key, BOOK, &[])
        }

        /// A saved holon in the fixture graph.
        fn saved(&self, value: u8) -> HolonReference {
            HolonReference::smart_from_id(self.context.space_read_handle(), id(value))
        }

        /// A collection holon declaring `element_type` whose members are the
        /// given holons, in order.
        fn typed_collection(
            &self,
            key: &str,
            element_type: HolonReference,
            members: Vec<HolonReference>,
        ) -> HolonCollectionReference {
            let mut holon = self.described(key, "HolonCollection");
            holon
                .add_related_holons(CoreRelationshipTypeName::ElementType, vec![element_type])
                .unwrap();
            if !members.is_empty() {
                holon
                    .add_related_holons(CoreRelationshipTypeName::CollectionMembers, members)
                    .unwrap();
            }
            HolonCollectionReference::new(holon.into()).unwrap()
        }

        /// A collection declaring the saved type `element_type` whose members are
        /// the given saved holons, in order.
        fn collection_of(
            &self,
            key: &str,
            element_type: u8,
            members: &[u8],
        ) -> HolonCollectionReference {
            let members = members.iter().map(|value| self.saved(*value)).collect();
            self.typed_collection(key, self.saved(element_type), members)
        }

        /// An `Expand` definition navigating `relationship_name`.
        fn expand(&self, key: &str, relationship_name: &str) -> TransientReference {
            navigating(self.described_as(key, Q::Expand), relationship_name)
        }

        /// A keyless `Expand` definition navigating `relationship_name`. Keyless
        /// transients share one abbreviated diagnostic id, so distinct ones are
        /// told apart only by exact identity.
        fn keyless_expand(&self, relationship_name: &str) -> TransientReference {
            let mut expression = self.context.mutation().new_holon(None).unwrap();
            expression.with_descriptor(self.type_descriptor(&Q::Expand.as_holon_name().0)).unwrap();
            navigating(expression, relationship_name)
        }
    }

    /// Sets the relationship an `Expand` definition navigates.
    fn navigating(
        mut expression: TransientReference,
        relationship_name: &str,
    ) -> TransientReference {
        expression
            .with_property_value(
                QueryPropertyTypeName::ExpansionRelationshipName,
                MapString(relationship_name.to_string()),
            )
            .unwrap();
        expression
    }

    /// The declared element type of a result or input collection holon.
    fn element_type_of(collection: &HolonReference) -> HolonReference {
        require_single_related(collection, CoreRelationshipTypeName::ElementType).unwrap()
    }

    fn status_of(record: &TransientReference) -> String {
        match record.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap() {
            Some(BaseValue::EnumValue(value)) => value.0 .0,
            other => panic!("unexpected status value: {other:?}"),
        }
    }

    fn ids_of(members: &[HolonReference]) -> Vec<HolonId> {
        members.iter().map(|member| member.holon_id().unwrap()).collect()
    }

    #[test]
    fn saved_reads_distinguish_undeclared_from_empty_relationships() {
        let fixture = build_fixture();
        assert!(related_members(&fixture.saved(28), "AuthoredBy").unwrap().is_empty());
        assert!(matches!(
            related_members(&fixture.saved(28), "SeedPredicate"),
            Err(HolonError::DescriptorDeclarationNotFound { name, .. }) if name == "SeedPredicate"
        ));
        reject_misplaced_predicates(
            &fixture.saved(28),
            &ExpressionKind::Unsupported("Book".into()),
        )
        .expect("the placement check must not navigate undeclared saved relationships");
    }

    #[test]
    fn seed_holons_root_expands_owns_in_order_with_duplicates() {
        let fixture = build_fixture();
        let seed = fixture.described_as("seed", Q::SeedHolons);
        let query = fixture.query_with_root(&seed);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .expect("SeedHolons root begins without input");
        let instance: HolonReference = execution.instance().clone().into();
        let root_execution: HolonReference = execution.root_execution().clone().into();
        assert_eq!(status_of(execution.instance()), "Pending");
        assert_eq!(
            ids_of(&related_members(&instance, QueryRelationshipTypeName::FocalSpace).unwrap()),
            vec![id(1)],
            "focal space is recorded on the instance"
        );
        assert!(
            related_members(&root_execution, QueryRelationshipTypeName::Input).unwrap().is_empty(),
            "a source root records no Input"
        );

        let result = execution.run().expect("SeedHolons executes");

        let members = related_members(
            result.as_holon_reference(),
            CoreRelationshipTypeName::CollectionMembers,
        )
        .unwrap();
        assert_eq!(ids_of(&members), vec![id(10), id(11), id(12), id(11)]);
        assert_eq!(
            element_type_of(result.as_holon_reference()),
            fixture.saved(HOLON_TYPE_ROOT),
            "Seeds declare the Owns target type, not a type inferred from the owned Books"
        );
        let recorded_result =
            require_single_related(&root_execution, QueryRelationshipTypeName::Result).unwrap();
        assert_eq!(
            recorded_result.summarize().unwrap(),
            result.as_holon_reference().summarize().unwrap(),
            "Result links the returned collection holon by identity"
        );
        let execution_result =
            require_single_related(&instance, QueryRelationshipTypeName::ExecutionResult).unwrap();
        assert_eq!(
            execution_result.summarize().unwrap(),
            result.as_holon_reference().summarize().unwrap()
        );
        assert_eq!(
            instance.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value()))
        );
        assert_eq!(
            root_execution.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value()))
        );
        // The definitions carry no runtime state.
        assert!(related_members(&query.0, QueryRelationshipTypeName::FocalSpace)
            .unwrap()
            .is_empty());
        assert!(seed.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap().is_none());
    }

    #[test]
    fn seed_holons_rejects_supplied_input() {
        let fixture = build_fixture();
        let seed = fixture.described_as("seed", Q::SeedHolons);
        let query = fixture.query_with_root(&seed);

        let error = query
            .begin_execution(
                &fixture.context,
                fixture.focal_space(),
                Some(fixture.collection("caller-input")),
                Vec::new(),
            )
            .unwrap_err();
        assert!(matches!(error, HolonError::InvalidParameter(_)), "unexpected error: {error:?}");
    }

    #[test]
    fn expand_root_requires_input() {
        let fixture = build_fixture();
        let expand = fixture.described_as("expand", Q::Expand);
        let query = fixture.query_with_root(&expand);

        let error = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap_err();
        assert!(
            matches!(&error, HolonError::MissingRequiredRelationship { relationship, .. }
                if relationship == "Input"),
            "unexpected error: {error:?}"
        );
    }

    /// Links `expression -Next-> next`.
    fn chain(expression: &mut TransientReference, next: &TransientReference) {
        expression.add_related_holons(QueryRelationshipTypeName::Next, vec![next.into()]).unwrap();
    }

    #[test]
    fn next_chain_threads_each_result_into_the_successor_input() {
        let fixture = build_fixture();
        // Expand(AuthoredBy) -> Expand(AuthorOf) over Books [10, 11, 12, 11]:
        // 12 has no author and 11 appears twice, so the duplicate propagates.
        let mut first = fixture.expand("first", "AuthoredBy");
        let second = fixture.expand("second", "AuthorOf");
        chain(&mut first, &second);
        let query = fixture.query_with_root(&first);
        let input = fixture.collection_of("chain-input", BOOK, &[10, 11, 12, 11]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        let result = execution.run().unwrap();

        // Two records, in chain order, both Complete.
        let records =
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        assert_eq!(records.len(), 2, "one record per step");
        for record in &records {
            assert_eq!(
                record.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
                Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value()))
            );
        }

        // The successor consumes its predecessor's Result holon by identity.
        let first_result =
            require_single_related(&records[0], QueryRelationshipTypeName::Result).unwrap();
        let second_input =
            require_single_related(&records[1], QueryRelationshipTypeName::Input).unwrap();
        assert_eq!(
            second_input.reference_id_string(),
            first_result.reference_id_string(),
            "non-root Input IS the predecessor's Result holon"
        );

        // ExecutionResult is the last step's result, not the first's.
        let second_result =
            require_single_related(&records[1], QueryRelationshipTypeName::Result).unwrap();
        let execution_result =
            require_single_related(&instance, QueryRelationshipTypeName::ExecutionResult).unwrap();
        assert_eq!(execution_result.reference_id_string(), second_result.reference_id_string());
        assert_eq!(
            result.as_holon_reference().reference_id_string(),
            second_result.reference_id_string()
        );

        let first_members =
            related_members(&first_result, CoreRelationshipTypeName::CollectionMembers).unwrap();
        assert_eq!(
            ids_of(&first_members),
            vec![id(24), id(29), id(29)],
            "10 -> person-1, 11 -> person-2, 12 -> none, 11 again -> person-2"
        );
        let members = related_members(
            result.as_holon_reference(),
            CoreRelationshipTypeName::CollectionMembers,
        )
        .unwrap();
        assert_eq!(
            ids_of(&members),
            vec![id(20), id(27)],
            "person-1 -> [book-a, book-b]; person-2 has no AuthorOf occurrence"
        );
    }

    #[test]
    fn seed_holons_then_a_relationship_undeclared_on_the_root_type_fails() {
        let fixture = build_fixture();
        // Every owned holon is a Book, but Seeds declare the Owns target type,
        // which does not expose AuthoredBy. No narrower type is inferred.
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        let expand = fixture.expand("expand", "AuthoredBy");
        chain(&mut seed, &expand);
        let query = fixture.query_with_root(&seed);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. }
                if name == "AuthoredBy"),
            "unexpected error: {error:?}"
        );
        let records = step_records(&instance);
        assert_eq!(records.len(), 2);
        assert_step(&records[0], ExecutionStatus::Complete, true);
        assert_step(&records[1], ExecutionStatus::Failed, false);
    }

    #[test]
    fn next_chain_runs_three_steps() {
        let fixture = build_fixture();
        // Expand(AuthoredBy) -> Expand(AuthorOf) -> Expand(AuthoredBy):
        // book-a's authors, their books, then those books' authors.
        let mut first = fixture.expand("first", "AuthoredBy");
        let mut second = fixture.expand("second", "AuthorOf");
        let third = fixture.expand("third", "AuthoredBy");
        chain(&mut second, &third);
        chain(&mut first, &second);
        let query = fixture.query_with_root(&first);
        let input = fixture.collection_of("chain-input", BOOK, &[20]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        let result = execution.run().unwrap();

        assert_eq!(
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions)
                .unwrap()
                .len(),
            3
        );
        // [person-1, person-2] -> person-1 authors [book-a, book-b], person-2
        // has no AuthorOf occurrence -> [person-1, person-2, person-1].
        let members = related_members(
            result.as_holon_reference(),
            CoreRelationshipTypeName::CollectionMembers,
        )
        .unwrap();
        assert_eq!(ids_of(&members), vec![id(24), id(29), id(24)]);
    }

    #[test]
    fn seed_holons_off_root_is_a_contract_error() {
        let fixture = build_fixture();
        let mut expand = fixture.expand("expand", "AuthoredBy");
        let seed = fixture.described_as("seed", Q::SeedHolons);
        chain(&mut expand, &seed);
        let query = fixture.query_with_root(&expand);
        let input = fixture.collection_of("chain-input", BOOK, &[20]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance = execution.instance().clone();

        let error = execution.run().unwrap_err();
        assert!(matches!(error, HolonError::InvalidParameter(_)), "unexpected error: {error:?}");
        assert_eq!(status_of(&instance), "Failed");
        assert!(related_members(
            &HolonReference::from(instance),
            QueryRelationshipTypeName::ExecutionResult
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn mid_chain_failure_keeps_earlier_steps_complete_and_records_no_result() {
        let fixture = build_fixture();
        let mut first = fixture.expand("first", "AuthoredBy");
        let second = fixture.expand("second", "NoSuchRelationship");
        chain(&mut first, &second);
        let query = fixture.query_with_root(&first);
        let input = fixture.collection_of("chain-input", BOOK, &[20]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. }
                if name == "NoSuchRelationship"),
            "unexpected error: {error:?}"
        );

        let records =
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        assert_eq!(records.len(), 2, "the failing step exists; no step after it was created");
        assert_eq!(
            records[0].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value())),
            "a step that legitimately completed keeps Complete"
        );
        assert_eq!(
            records[1].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Failed.as_enum_value()))
        );
        assert!(related_members(&records[1], QueryRelationshipTypeName::Result)
            .unwrap()
            .is_empty());
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn unsupported_predicate_on_a_chained_successor_is_not_implemented() {
        let fixture = build_fixture();
        // The root carries no predicate and would succeed on its own; only the
        // successor carries one, of a form with no evaluator. A root-only check
        // would run the whole chain and return a result that silently ignored it.
        let mut first = fixture.expand("first", "AuthoredBy");
        let mut second = fixture.expand("second", "AuthorOf");
        let predicate = fixture.described("predicate", "QueryPredicate");
        second
            .add_related_holons(
                QueryRelationshipTypeName::ExpansionPredicate,
                vec![predicate.into()],
            )
            .unwrap();
        chain(&mut first, &second);
        let query = fixture.query_with_root(&first);
        let input = fixture.collection_of("chain-input", BOOK, &[20]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::NotImplemented(detail)
                if detail.contains("QueryPredicate")),
            "a predicate on a chained successor is refused, not ignored: {error:?}"
        );

        let records =
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        assert_eq!(records.len(), 2, "the refused step exists; no step after it was created");
        assert_eq!(
            records[0].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value())),
            "the predicate-free root step still completed"
        );
        assert_eq!(
            records[1].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Failed.as_enum_value()))
        );
        assert!(related_members(&records[1], QueryRelationshipTypeName::Result)
            .unwrap()
            .is_empty());
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn cyclic_next_chain_terminates_with_a_contract_error() {
        let fixture = build_fixture();
        let first = fixture.expand("first", "AuthoredBy");
        let second = fixture.expand("second", "AuthorOf");
        assert_cyclic_chain_terminates(&fixture, first, second);
    }

    #[test]
    fn keyless_cyclic_next_chain_terminates_with_a_contract_error() {
        let fixture = build_fixture();
        let first = fixture.keyless_expand("AuthoredBy");
        let second = fixture.keyless_expand("AuthorOf");
        assert_cyclic_chain_terminates(&fixture, first, second);
    }

    #[test]
    fn keyless_next_chain_runs_to_completion() {
        let fixture = build_fixture();
        // Distinct keyless expressions print the same abbreviated reference id;
        // the cycle guard must not mistake the successor for a revisit.
        let mut first = fixture.keyless_expand("AuthoredBy");
        let second = fixture.keyless_expand("AuthorOf");
        assert_eq!(first.reference_id_string(), second.reference_id_string());
        chain(&mut first, &second);
        let query = fixture.query_with_root(&first);
        let input = fixture.collection_of("chain-input", BOOK, &[20]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        execution.run().unwrap();

        assert_eq!(
            instance.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value()))
        );
        let records =
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        assert_eq!(records.len(), 2, "one record per step");
        for record in &records {
            assert_eq!(
                record.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
                Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value()))
            );
        }
        assert_eq!(
            related_members(&instance, QueryRelationshipTypeName::ExecutionResult).unwrap().len(),
            1
        );
    }

    /// Links `first -Next-> second -Next-> first` and checks that execution stops
    /// at the revisit with a contract error, keeping both completed step records.
    fn assert_cyclic_chain_terminates(
        fixture: &Fixture,
        mut first: TransientReference,
        mut second: TransientReference,
    ) {
        // `Next`/`Previous` are both ZeroOrOne, so A -> B -> A is structurally
        // legal; the walk must terminate rather than loop forever.
        chain(&mut second, &first);
        chain(&mut first, &second);
        let query = fixture.query_with_root(&first);
        let input = fixture.collection_of("chain-input", BOOK, &[20]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::InvalidParameter(message) if message.contains("cyclic")),
            "unexpected error: {error:?}"
        );
        assert_eq!(
            instance.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Failed.as_enum_value()))
        );
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());

        // Both steps ran to completion before the walk found B -> A. The cycle is
        // a fault of the expression graph, not of either step, so neither is
        // retroactively failed and each keeps the Result it produced.
        let records =
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        assert_eq!(records.len(), 2, "no record is created for the revisited expression");
        for record in &records {
            assert_eq!(
                record.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
                Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value()))
            );
            assert_eq!(
                related_members(record, QueryRelationshipTypeName::Result).unwrap().len(),
                1
            );
        }
    }

    #[test]
    fn successor_classification_failure_fails_the_successor_not_its_predecessor() {
        let fixture = build_fixture();
        // The successor has no descriptor, so it cannot be classified. That is a
        // fault of the successor: it gets a record, and that record fails.
        let mut first = fixture.expand("first", "AuthoredBy");
        let undescribed = new_test_holon(&fixture.context, "undescribed").unwrap();
        chain(&mut first, &undescribed);
        let query = fixture.query_with_root(&first);
        let input = fixture.collection_of("chain-input", BOOK, &[20]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();

        execution.run().unwrap_err();

        let records =
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        assert_eq!(records.len(), 2, "the successor's record exists before it is classified");
        assert_eq!(
            records[0].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value())),
            "the predecessor completed and is not blamed"
        );
        assert_eq!(
            related_members(&records[0], QueryRelationshipTypeName::Result).unwrap().len(),
            1
        );
        assert_eq!(
            records[1].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Failed.as_enum_value()))
        );
        assert!(related_members(&records[1], QueryRelationshipTypeName::Result)
            .unwrap()
            .is_empty());
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn unsupported_seed_predicate_form_is_not_implemented() {
        let fixture = build_fixture();
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        let predicate = fixture.described("predicate", "QueryPredicate");
        seed.add_related_holons(QueryRelationshipTypeName::SeedPredicate, vec![predicate.into()])
            .unwrap();
        let query = fixture.query_with_root(&seed);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap();
        let instance = execution.instance().clone();
        let root_execution = execution.root_execution().clone();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::NotImplemented(detail) if detail.contains("QueryPredicate")),
            "a predicate form with no evaluator is refused, not silently ignored: {error:?}"
        );
        assert_eq!(status_of(&instance), "Failed");
        assert_eq!(status_of(&root_execution), "Failed");
        assert!(
            related_members(
                &HolonReference::from(root_execution),
                QueryRelationshipTypeName::Result
            )
            .unwrap()
            .is_empty(),
            "a refused execution records no Result"
        );
        assert!(related_members(
            &HolonReference::from(instance),
            QueryRelationshipTypeName::ExecutionResult
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn predicate_on_the_wrong_operator_is_a_placement_error() {
        let fixture = build_fixture();
        // Ill-formed per schema (`SeedPredicate` belongs to `SeedHolons`), but
        // constructible on a transient definition. A kind-keyed check would read
        // only `ExpansionPredicate` here and return an unfiltered result.
        let mut expand = fixture.expand("expand", "AuthoredBy");
        let predicate = fixture.described("predicate", "QueryPredicate");
        expand
            .add_related_holons(QueryRelationshipTypeName::SeedPredicate, vec![predicate.into()])
            .unwrap();
        let query = fixture.query_with_root(&expand);
        let input = fixture.collection_of("expand-input", BOOK, &[20]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance = execution.instance().clone();
        let root_execution = execution.root_execution().clone();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::InvalidParameter(detail) if detail.contains("SeedPredicate")),
            "a predicate on either attachment point is checked, whatever the kind: {error:?}"
        );
        assert_eq!(status_of(&instance), "Failed");
        assert_eq!(status_of(&root_execution), "Failed");
        assert!(related_members(
            &HolonReference::from(root_execution),
            QueryRelationshipTypeName::Result
        )
        .unwrap()
        .is_empty());
        assert!(related_members(
            &HolonReference::from(instance),
            QueryRelationshipTypeName::ExecutionResult
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn two_attached_predicates_are_multiple_related_holons() {
        let fixture = build_fixture();
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        let first = fixture.described("predicate-1", "QueryPredicate");
        let second = fixture.described("predicate-2", "QueryPredicate");
        seed.add_related_holons(
            QueryRelationshipTypeName::SeedPredicate,
            vec![first.into(), second.into()],
        )
        .unwrap();
        let query = fixture.query_with_root(&seed);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap();
        let instance = execution.instance().clone();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::MultipleRelatedHolons { relationship, count: 2, .. }
                if relationship == "SeedPredicate"),
            "an attachment point holds at most one predicate: {error:?}"
        );
        assert_eq!(status_of(&instance), "Failed");
    }

    #[test]
    fn repeated_expansion_preserves_order_and_duplicates() {
        let fixture = build_fixture();

        // Inverse name: resolution finds no declared descriptor, so policy falls
        // back to `Fresh` and each read refetches.
        let owns = CoreRelationshipTypeName::Owns.to_relationship_name();
        let first = related_members(&fixture.space, &owns).unwrap();
        let second = related_members(&fixture.space, &owns).unwrap();
        assert_eq!(ids_of(&first), vec![id(10), id(11), id(12), id(11)]);
        assert_eq!(ids_of(&second), ids_of(&first), "the refetched read agrees member for member");

        // Declared name marked `IsDefinitional`: policy is `Reuse`, so the entry is
        // retained and the second read is served from the cache. This is the path
        // the bypass used to skip, and `book-d`'s membership repeats `person-1`, so
        // it exercises order *and* an in-entry duplicate surviving the sealed view.
        let authored_by = RelationshipName(MapString("AuthoredBy".to_string()));
        let book_d = fixture.saved(30);
        let first = related_members(&book_d, &authored_by).unwrap();
        let second = related_members(&book_d, &authored_by).unwrap();
        assert_eq!(ids_of(&first), vec![id(24), id(29), id(24)]);
        assert_eq!(ids_of(&second), ids_of(&first), "the cached read agrees member for member");
    }

    #[test]
    fn unsupported_expression_still_not_implemented() {
        let fixture = build_fixture();
        let unknown = fixture.described("unknown", "UnimplementedQueryExpression");
        let query = fixture.query_with_root(&unknown);

        let execution = query
            .begin_execution(
                &fixture.context,
                fixture.focal_space(),
                Some(fixture.collection("caller-input")),
                Vec::new(),
            )
            .expect("unknown kinds pass the operand through to the run-time boundary");
        let instance = execution.instance().clone();

        let error = execution.run().unwrap_err();
        assert!(matches!(error, HolonError::NotImplemented(_)), "unexpected error: {error:?}");
        assert_eq!(status_of(&instance), "Failed");
    }

    /// Runs an `Expand` root over `sources` and returns the result members.
    fn run_expand(
        fixture: &Fixture,
        relationship_name: &str,
        element_type: u8,
        sources: &[u8],
    ) -> Result<Vec<HolonReference>, HolonError> {
        let expand = fixture.expand("expand", relationship_name);
        let query = fixture.query_with_root(&expand);
        let input = fixture.collection_of("expand-input", element_type, sources);
        let execution = query.begin_execution(
            &fixture.context,
            fixture.focal_space(),
            Some(input),
            Vec::new(),
        )?;
        let result = execution.run()?;
        related_members(result.as_holon_reference(), CoreRelationshipTypeName::CollectionMembers)
    }

    #[test]
    fn expand_declared_name_preserves_source_and_target_order() {
        let fixture = build_fixture();
        // book-a -> [person-1, person-2], book-b -> [person-1], book-c -> none.
        let members = run_expand(&fixture, "AuthoredBy", BOOK, &[20, 27, 28]).unwrap();
        assert_eq!(
            ids_of(&members),
            vec![id(24), id(29), id(24)],
            "source order then storage order, duplicates retained, empty contributes nothing"
        );
    }

    #[test]
    fn expand_inverse_name_resolves_through_descriptor() {
        let fixture = build_fixture();
        let members = run_expand(&fixture, "AuthorOf", PERSON, &[24]).unwrap();
        assert_eq!(ids_of(&members), vec![id(20), id(27)]);
    }

    #[test]
    fn expand_over_an_empty_input_is_an_empty_result() {
        let fixture = build_fixture();
        assert!(run_expand(&fixture, "AuthoredBy", BOOK, &[]).unwrap().is_empty());
    }

    #[test]
    fn expand_unknown_name_propagates_descriptor_error() {
        let fixture = build_fixture();
        let expand = fixture.expand("expand", "NoSuchRelationship");
        let query = fixture.query_with_root(&expand);
        let input = fixture.collection_of("expand-input", BOOK, &[20]);
        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance = execution.instance().clone();
        let root_execution = execution.root_execution().clone();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. }
                if name == "NoSuchRelationship"),
            "unexpected error: {error:?}"
        );
        assert_eq!(status_of(&instance), "Failed");
        assert_eq!(status_of(&root_execution), "Failed");
        assert!(related_members(
            &HolonReference::from(root_execution),
            QueryRelationshipTypeName::Result
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn expand_unsaved_endpoint_propagates_unsupported_staged_traversal() {
        let fixture = build_fixture();
        // A collection declared as an unsaved type: its descriptor has no
        // materialized SourceOf index, so inverse discovery is not answerable yet.
        let unsaved_type = fixture.type_descriptor("UnsavedType");
        let member = instance_of(&fixture.context, "unsaved-member", unsaved_type.clone());
        let input = fixture.typed_collection("expand-input", unsaved_type, vec![member]);
        let expand = fixture.expand("expand", "AuthorOf");
        let query = fixture.query_with_root(&expand);
        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(error, HolonError::UnsupportedStagedTraversal { .. }),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn expand_without_a_relationship_name_is_an_empty_field() {
        let fixture = build_fixture();
        // `ExpansionRelationshipName` is schema-required, but a definition can
        // reach the runtime without it; fail on the definition, not the data.
        let expand = fixture.described_as("expand", Q::Expand);
        let query = fixture.query_with_root(&expand);
        let input = fixture.collection_of("expand-input", BOOK, &[20]);
        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();

        let error = execution.run().unwrap_err();
        assert!(matches!(error, HolonError::EmptyField(_)), "unexpected error: {error:?}");
    }

    #[test]
    fn single_holon_convenience_wraps_a_transient_singleton_collection() {
        let fixture = build_fixture();
        let expand = fixture.expand("expand", "AuthoredBy");
        let query = fixture.query_with_root(&expand);

        let execution = query
            .begin_execution_for_holon(
                &fixture.context,
                fixture.focal_space(),
                fixture.saved(20),
                Vec::new(),
            )
            .unwrap();
        let root_execution: HolonReference = execution.root_execution().clone().into();

        // Input is a HolonCollection holon holding the source, never the source itself.
        let input =
            require_single_related(&root_execution, QueryRelationshipTypeName::Input).unwrap();
        require_holon_type(&input, &CoreHolonTypeName::HolonCollection.as_holon_name())
            .expect("the convenience wraps its source in a collection holon");
        assert_eq!(
            element_type_of(&input),
            fixture.saved(BOOK),
            "the singleton declares its source's own type"
        );
        let input_members =
            related_members(&input, CoreRelationshipTypeName::CollectionMembers).unwrap();
        assert_eq!(ids_of(&input_members), vec![id(20)]);

        let result = execution.run().unwrap();
        let members = related_members(
            result.as_holon_reference(),
            CoreRelationshipTypeName::CollectionMembers,
        )
        .unwrap();
        assert_eq!(ids_of(&members), vec![id(24), id(29)]);
    }

    #[test]
    fn unsupported_expansion_predicate_form_is_not_implemented() {
        let fixture = build_fixture();
        let predicate = fixture.described("predicate", "QueryPredicate");
        let mut expand = fixture.expand("expand", "AuthoredBy");
        expand
            .add_related_holons(
                QueryRelationshipTypeName::ExpansionPredicate,
                vec![predicate.into()],
            )
            .unwrap();
        let query = fixture.query_with_root(&expand);
        let input = fixture.collection_of("expand-input", BOOK, &[20, 27]);

        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance = execution.instance().clone();
        let root_execution = execution.root_execution().clone();

        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::NotImplemented(detail)
                if detail.contains("QueryPredicate")),
            "a predicate form with no evaluator is refused, not silently ignored: {error:?}"
        );
        assert_eq!(status_of(&instance), "Failed");
        assert_eq!(status_of(&root_execution), "Failed");
        assert!(
            related_members(
                &HolonReference::from(root_execution),
                QueryRelationshipTypeName::Result
            )
            .unwrap()
            .is_empty(),
            "a refused execution records no Result"
        );
        assert!(related_members(
            &HolonReference::from(instance),
            QueryRelationshipTypeName::ExecutionResult
        )
        .unwrap()
        .is_empty());
    }

    #[test]
    fn execution_status_enum_values_match_schema_variants() {
        let expected = [
            (ExecutionStatus::Pending, "Pending"),
            (ExecutionStatus::Running, "Running"),
            (ExecutionStatus::Complete, "Complete"),
            (ExecutionStatus::Failed, "Failed"),
        ];
        for (status, variant) in expected {
            assert_eq!(status.as_enum_value().0 .0, variant);
        }
    }

    // ---- QRY4a pagination and invocation bindings --------------------------

    impl Fixture {
        /// A `Skip` or `Limit` definition; `count` of `None` leaves it unset.
        fn paginate(&self, key: &str, kind: Q, count: Option<i64>) -> TransientReference {
            let property = match kind {
                Q::Skip => QueryPropertyTypeName::SkipCount,
                Q::Limit => QueryPropertyTypeName::LimitCount,
                ref other => panic!("not a pagination kind: {other:?}"),
            };
            let mut expression = self.described_as(key, kind);
            if let Some(count) = count {
                expression.with_property_value(property, MapInteger(count)).unwrap();
            }
            expression
        }
    }

    /// Runs `root` over a collection of the given saved holons and returns the
    /// execution instance plus the result members.
    fn run_over(
        fixture: &Fixture,
        root: &TransientReference,
        sources: &[u8],
    ) -> (HolonReference, Result<Vec<HolonReference>, HolonError>) {
        let query = fixture.query_with_root(root);
        let input = fixture.collection_of("paging-input", BOOK, sources);
        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        let members = execution.run().and_then(|result| {
            related_members(
                result.as_holon_reference(),
                CoreRelationshipTypeName::CollectionMembers,
            )
        });
        (instance, members)
    }

    #[test]
    fn expand_skip_limit_chain_pages_the_expanded_sequence() {
        let fixture = build_fixture();
        // Expand(AuthoredBy) over [20, 30] is [24, 29, 24, 29, 24]; Skip 1 then
        // Limit 3 keeps [29, 24, 29] — order and duplicates preserved.
        let mut expand = fixture.expand("expand", "AuthoredBy");
        let mut skip = fixture.paginate("skip", Q::Skip, Some(1));
        let limit = fixture.paginate("limit", Q::Limit, Some(3));
        chain(&mut expand, &skip);
        chain(&mut skip, &limit);

        let (instance, members) = run_over(&fixture, &expand, &[20, 30]);
        assert_eq!(ids_of(&members.unwrap()), vec![id(29), id(24), id(29)]);

        let records =
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        assert_eq!(records.len(), 3, "one record per step");
        for pair in records.windows(2) {
            let result =
                require_single_related(&pair[0], QueryRelationshipTypeName::Result).unwrap();
            let input = require_single_related(&pair[1], QueryRelationshipTypeName::Input).unwrap();
            assert_eq!(input.reference_id_string(), result.reference_id_string());
        }
        for record in &records {
            assert_eq!(
                record.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
                Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value()))
            );
        }
    }

    #[test]
    fn authored_order_decides_the_page() {
        let fixture = build_fixture();
        // Limit 2 then Skip 1 over [10, 11, 12, 11] keeps [11]; the reverse
        // order (Skip 1 then Limit 2) keeps [11, 12].
        let mut limit = fixture.paginate("limit", Q::Limit, Some(2));
        let skip = fixture.paginate("skip", Q::Skip, Some(1));
        chain(&mut limit, &skip);
        let (_, members) = run_over(&fixture, &limit, &[10, 11, 12, 11]);
        assert_eq!(ids_of(&members.unwrap()), vec![id(11)]);

        let fixture = build_fixture();
        let mut skip = fixture.paginate("skip", Q::Skip, Some(1));
        let limit = fixture.paginate("limit", Q::Limit, Some(2));
        chain(&mut skip, &limit);
        let (_, members) = run_over(&fixture, &skip, &[10, 11, 12, 11]);
        assert_eq!(ids_of(&members.unwrap()), vec![id(11), id(12)]);
    }

    #[test]
    fn pagination_count_boundaries() {
        let sources = [10, 11, 12, 11];
        let cases: [(Q, i64, Vec<u8>); 6] = [
            (Q::Skip, 0, vec![10, 11, 12, 11]),
            (Q::Skip, 4, vec![]),
            (Q::Skip, i64::MAX, vec![]),
            (Q::Limit, 0, vec![]),
            (Q::Limit, 4, vec![10, 11, 12, 11]),
            (Q::Limit, i64::MAX, vec![10, 11, 12, 11]),
        ];
        for (kind, count, expected) in cases {
            let fixture = build_fixture();
            let label = format!("{kind:?} {count}");
            let root = fixture.paginate("page", kind, Some(count));
            let (_, members) = run_over(&fixture, &root, &sources);
            let expected: Vec<HolonId> = expected.into_iter().map(id).collect();
            assert_eq!(ids_of(&members.unwrap()), expected, "{label}");
        }
    }

    #[test]
    fn pagination_roots_require_input() {
        for kind in [Q::Skip, Q::Limit] {
            let fixture = build_fixture();
            let type_name = kind.as_holon_name();
            let root = fixture.paginate("page", kind, Some(1));
            let query = fixture.query_with_root(&root);
            let error = query
                .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
                .unwrap_err();
            assert!(
                matches!(&error, HolonError::MissingRequiredRelationship { relationship, .. }
                    if relationship == "Input"),
                "{type_name}: unexpected error: {error:?}"
            );
        }
    }

    #[test]
    fn invalid_counts_fail_even_on_empty_input() {
        let cases = [
            (Q::Skip, None, "missing"),
            (Q::Limit, None, "missing"),
            (Q::Skip, Some(-1), "negative"),
            (Q::Limit, Some(-1), "negative"),
        ];
        for (kind, count, label) in cases {
            let fixture = build_fixture();
            let type_name = kind.as_holon_name();
            let root = fixture.paginate("page", kind, count);
            let (instance, members) = run_over(&fixture, &root, &[]);
            let error = members.unwrap_err();
            match label {
                "missing" => assert!(
                    matches!(&error, HolonError::EmptyField(name)
                        if name == &format!("{type_name}Count")),
                    "{type_name} {label}: unexpected error: {error:?}"
                ),
                _ => assert!(
                    matches!(error, HolonError::InvalidParameter(_)),
                    "{type_name} {label}: unexpected error: {error:?}"
                ),
            }
            let records =
                related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions)
                    .unwrap();
            assert_eq!(
                records[0].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
                Some(BaseValue::EnumValue(ExecutionStatus::Failed.as_enum_value()))
            );
            assert!(related_members(&records[0], QueryRelationshipTypeName::Result)
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn a_count_is_required_only_by_its_own_kind() {
        let fixture = build_fixture();
        // A Skip carrying LimitCount (and no SkipCount) still lacks SkipCount;
        // an Expand needs neither count.
        let mut expand = fixture.expand("expand", "AuthoredBy");
        let mut skip = fixture.described_as("skip", Q::Skip);
        skip.with_property_value(QueryPropertyTypeName::LimitCount, MapInteger(1)).unwrap();
        chain(&mut expand, &skip);

        let (instance, members) = run_over(&fixture, &expand, &[20]);
        let error = members.unwrap_err();
        assert!(
            matches!(&error, HolonError::EmptyField(name) if name == "SkipCount"),
            "unexpected error: {error:?}"
        );
        let records =
            related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Complete.as_enum_value())),
            "the Expand that needs no count completes"
        );
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
    }

    /// No runtime record exists under the fixed record keys.
    fn assert_no_runtime_records(fixture: &Fixture) {
        for key in
            [EXECUTION_INSTANCE_KEY.to_string(), format!("{QUERY_EXPRESSION_EXECUTION_KEY}-0")]
        {
            assert!(
                fixture
                    .context
                    .lookup()
                    .get_transient_holon_by_base_key(&MapString(key.clone()))
                    .is_err(),
                "{key} must not be created for a refused invocation"
            );
        }
    }

    #[test]
    fn nonempty_bindings_are_refused_before_any_validation_or_record() {
        let fixture = build_fixture();
        // An Expand root with no input would otherwise fail root-input
        // validation; the binding refusal must come first.
        let expand = fixture.expand("expand", "AuthoredBy");
        let query = fixture.query_with_root(&expand);
        let before = fixture.context.lookup().transient_count().unwrap();

        let error = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, vec![fixture.saved(10)])
            .unwrap_err();
        assert!(matches!(error, HolonError::NotImplemented(_)), "unexpected error: {error:?}");
        assert_eq!(
            fixture.context.lookup().transient_count().unwrap(),
            before,
            "a refused invocation creates no transient holon at all"
        );
        assert_no_runtime_records(&fixture);
    }

    /// `owner` with `variable` stored as its one selector's `SourceBindingName`.
    /// The selector is changed in place and the owner returned.
    fn qualify(owner: HolonReference, variable: &str) -> HolonReference {
        let selector = require_single_related(&owner, QueryRelationshipTypeName::Selector).unwrap();
        let HolonReference::Transient(mut selector) = selector else {
            unreachable!("test selectors are transient")
        };
        selector.with_property_value(QueryPropertyTypeName::SourceBindingName, variable).unwrap();
        owner
    }

    /// An `OrderBy` definition relating `spec_count` spec holons.
    fn order_by_with_specs(fixture: &Fixture, spec_count: usize) -> TransientReference {
        let mut expression = fixture.described_as("order-by", Q::OrderBy);
        let specs: Vec<HolonReference> = (0..spec_count)
            .map(|index| fixture.described(&format!("spec-{index}"), "OrderBySpec").into())
            .collect();
        if !specs.is_empty() {
            expression.add_related_holons(QueryRelationshipTypeName::OrderBySpecs, specs).unwrap();
        }
        expression
    }

    #[test]
    fn order_by_spec_count_is_validated_even_for_empty_input() {
        for spec_count in [0, 6] {
            let fixture = build_fixture();
            let root = order_by_with_specs(&fixture, spec_count);
            let (instance, members) = run_over(&fixture, &root, &[]);
            let error = members.unwrap_err();
            assert!(
                matches!(error, HolonError::InvalidParameter(_)),
                "{spec_count} specs: unexpected error: {error:?}"
            );
            let records =
                related_members(&instance, QueryRelationshipTypeName::ExpressionExecutions)
                    .unwrap();
            assert_eq!(
                records[0].property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
                Some(BaseValue::EnumValue(ExecutionStatus::Failed.as_enum_value()))
            );
            assert!(related_members(&records[0], QueryRelationshipTypeName::Result)
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn order_by_root_requires_input() {
        let fixture = build_fixture();
        let root = order_by_with_specs(&fixture, 1);
        let query = fixture.query_with_root(&root);
        let error = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap_err();
        assert!(
            matches!(&error, HolonError::MissingRequiredRelationship { relationship, .. }
                if relationship == "Input"),
            "unexpected error: {error:?}"
        );
    }

    // ---- OrderBy name selection over transient descriptors -----------------

    /// Transient descriptors for OrderBy: value types with afforded operators,
    /// a spec type extending the canonical `OrderBySpec`, and member types that
    /// declare properties through their own `PropertyType` descriptors.
    struct SortWorld {
        fixture: Fixture,
        spec_type: HolonReference,
        string_type: TransientReference,
        integer_type: TransientReference,
        boolean_type: TransientReference,
    }

    impl SortWorld {
        fn new() -> Self {
            Self::with_sort_direction(|_| {})
        }

        /// Builds the world, letting a test adjust the `SortDirection` property
        /// descriptor (its default) before the spec type declares it.
        fn with_sort_direction(adjust: impl FnOnce(&mut TransientReference)) -> Self {
            Self::build(adjust, true)
        }

        /// Builds a world whose `OrderBySpec` type declares `PropertyName` and
        /// `NullPlacement` but no `SortDirection`.
        fn without_sort_direction() -> Self {
            Self::build(|_| {}, false)
        }

        fn build(
            adjust: impl FnOnce(&mut TransientReference),
            declare_sort_direction: bool,
        ) -> Self {
            let fixture = build_fixture();
            let context = fixture.context.clone();
            let equals =
                core_operator(&context, CoreOperatorTypeName::EqualsOperator, None).unwrap();
            let less_than =
                core_operator(&context, CoreOperatorTypeName::LessThanOperator, None).unwrap();
            let value_type = |key: &str, kind: &str, operators: &[&HolonReference]| {
                let anchor_key = match kind {
                    "MapEnumValueType" => "MapEnumValueType.EnumValueType".to_owned(),
                    _ => format!("{kind}.ValueType"),
                };
                let anchor = match context
                    .lookup()
                    .get_staged_holon_by_base_key(&MapString(anchor_key.clone()))
                {
                    Ok(anchor) => anchor,
                    Err(HolonError::HolonNotFound(_)) => {
                        let mut anchor =
                            new_descriptor_holon(&context, &anchor_key, kind, "Value").unwrap();
                        anchor
                            .with_property_value(
                                CorePropertyTypeName::DefinesInstanceTypeKind,
                                true,
                            )
                            .unwrap();
                        context.mutation().stage_new_holon(anchor).unwrap()
                    }
                    Err(error) => panic!("anchor lookup failed: {error}"),
                };
                let mut holon = new_descriptor_holon(&context, key, kind, "Value").unwrap();
                holon
                    .with_property_value(CorePropertyTypeName::DefinesInstanceTypeKind, false)
                    .unwrap();
                holon
                    .add_related_holons(CoreRelationshipTypeName::Extends, vec![anchor.into()])
                    .unwrap();
                if !operators.is_empty() {
                    holon
                        .add_related_holons(
                            CoreRelationshipTypeName::AffordsOperator,
                            operators.iter().map(|operator| (*operator).clone()).collect(),
                        )
                        .unwrap();
                }
                holon
            };
            let string_type = value_type("string-type", "StringValueType", &[&equals, &less_than]);
            let integer_type =
                value_type("integer-type", "IntegerValueType", &[&equals, &less_than]);
            let boolean_type = value_type("boolean-type", "BooleanValueType", &[&equals]);

            let enum_type = |key: &str, variants: &[&str]| -> HolonReference {
                let mut holon = value_type(key, "MapEnumValueType", &[&equals]);
                let variants: Vec<HolonReference> = variants
                    .iter()
                    .map(|variant| {
                        new_descriptor_holon(
                            &context,
                            &format!("{key}.{variant}"),
                            variant,
                            "Value",
                        )
                        .unwrap()
                        .into()
                    })
                    .collect();
                holon.add_related_holons(CoreRelationshipTypeName::Variants, variants).unwrap();
                holon.into()
            };
            let mut sort_direction = new_property_descriptor_holon(
                &context,
                "SortDirection.PropertyType",
                "SortDirection",
                true,
                enum_type("sort-direction-type", &["Ascending", "Descending"]),
            )
            .unwrap();
            sort_direction
                .with_property_value(CorePropertyTypeName::DefaultValue, "Ascending")
                .unwrap();
            adjust(&mut sort_direction);
            let mut null_placement = new_property_descriptor_holon(
                &context,
                "NullPlacement.PropertyType",
                "NullPlacement",
                true,
                enum_type("null-placement-type", &["Missing-First", "Missing-Last"]),
            )
            .unwrap();
            null_placement
                .with_property_value(CorePropertyTypeName::DefaultValue, "Missing-Last")
                .unwrap();
            // The world's spec type extends the canonical OrderBySpec, so specs
            // are admitted through the shared inheritance-aware type check.
            let canonical_spec_type = fixture.type_descriptor("OrderBySpec");
            let mut spec_type =
                new_holon_type_descriptor(&context, "SortWorldSpec.HolonType", "SortWorldSpec")
                    .unwrap();
            let mut declarations: Vec<HolonReference> = vec![null_placement.into()];
            if declare_sort_direction {
                declarations.insert(0, sort_direction.into());
            }
            spec_type
                .add_related_holons(CoreRelationshipTypeName::InstanceProperties, declarations)
                .unwrap()
                .add_related_holons(CoreRelationshipTypeName::Extends, vec![canonical_spec_type])
                .unwrap();
            let spec_type: HolonReference = spec_type.into();

            Self { fixture, spec_type, string_type, integer_type, boolean_type }
        }

        /// A member holon type declaring `(property name, required, value type)`
        /// properties, each through its own `PropertyType` descriptor.
        fn member_type(
            &self,
            type_name: &str,
            properties: &[(&str, bool, &TransientReference)],
        ) -> HolonReference {
            self.subtype(type_name, None, properties)
        }

        /// Like [`Self::member_type`], extending `parent` when given.
        fn subtype(
            &self,
            type_name: &str,
            parent: Option<&HolonReference>,
            properties: &[(&str, bool, &TransientReference)],
        ) -> HolonReference {
            let context = &self.fixture.context;
            let declarations: Vec<HolonReference> = properties
                .iter()
                .map(|(name, required, value_type)| {
                    new_property_descriptor_holon(
                        context,
                        &format!("{type_name}.{name}.PropertyType"),
                        name,
                        *required,
                        (*value_type).clone().into(),
                    )
                    .unwrap()
                    .into()
                })
                .collect();
            let mut holon_type =
                new_holon_type_descriptor(context, &format!("{type_name}.HolonType"), type_name)
                    .unwrap();
            holon_type
                .add_related_holons(CoreRelationshipTypeName::InstanceProperties, declarations)
                .unwrap();
            if let Some(parent) = parent {
                holon_type
                    .add_related_holons(CoreRelationshipTypeName::Extends, vec![parent.clone()])
                    .unwrap();
            }
            holon_type.into()
        }

        /// A member of `holon_type` with the given stored property values.
        fn member(
            &self,
            key: &str,
            holon_type: &HolonReference,
            values: &[(&str, BaseValue)],
        ) -> HolonReference {
            let mut holon = new_test_holon(&self.fixture.context, key).unwrap();
            holon.with_descriptor(holon_type.clone()).unwrap();
            for (name, value) in values {
                holon.with_property_value(*name, value.clone()).unwrap();
            }
            holon.into()
        }

        /// An `OrderBySpec` with one selector; the selector's `PropertyName` and
        /// each enum argument are stored only when given.
        fn spec(
            &self,
            key: &str,
            property_name: Option<BaseValue>,
            direction: Option<&str>,
            placement: Option<&str>,
        ) -> HolonReference {
            let mut spec = new_test_holon(&self.fixture.context, key).unwrap();
            // These query fixtures exercise read-only effective defaults, including
            // malformed defaults; descriptor authoring must leave omissions explicit.
            spec.add_related_holons(
                CoreRelationshipTypeName::DescribedBy,
                vec![self.spec_type.clone()],
            )
            .unwrap();
            spec.add_related_holons(
                QueryRelationshipTypeName::Selector,
                vec![self.fixture.selector(property_name, None)],
            )
            .unwrap();
            for (property, variant) in [
                (QueryPropertyTypeName::SortDirection, direction),
                (QueryPropertyTypeName::NullPlacement, placement),
            ] {
                if let Some(variant) = variant {
                    spec.with_property_value(
                        property,
                        MapEnumValue(MapString(variant.to_string())),
                    )
                    .unwrap();
                }
            }
            spec.into()
        }

        fn order_by(&self, specs: Vec<HolonReference>) -> TransientReference {
            let mut expression = self.fixture.described_as("order-by", Q::OrderBy);
            expression.add_related_holons(QueryRelationshipTypeName::OrderBySpecs, specs).unwrap();
            expression
        }

        /// Runs `root` over a collection declared as `element_type` holding
        /// `members` (any phase) and returns the instance and the result members.
        fn run(
            &self,
            root: &TransientReference,
            element_type: &HolonReference,
            members: &[HolonReference],
        ) -> (HolonReference, Result<Vec<HolonReference>, HolonError>) {
            let query = self.fixture.query_with_root(root);
            let input =
                self.fixture.typed_collection("sort-input", element_type.clone(), members.to_vec());
            let execution = query
                .begin_execution(
                    &self.fixture.context,
                    self.fixture.focal_space(),
                    Some(input),
                    Vec::new(),
                )
                .unwrap();
            let instance: HolonReference = execution.instance().clone().into();
            let members = execution.run().and_then(|result| {
                related_members(
                    result.as_holon_reference(),
                    CoreRelationshipTypeName::CollectionMembers,
                )
            });
            (instance, members)
        }
    }

    fn text(value: &str) -> BaseValue {
        BaseValue::StringValue(MapString(value.to_string()))
    }

    fn number(value: i64) -> BaseValue {
        BaseValue::IntegerValue(MapInteger(value))
    }

    fn refs_of(members: &[HolonReference]) -> Vec<String> {
        members.iter().map(HolonReference::reference_id_string).collect()
    }

    /// The step failed with no Result, the instance has no ExecutionResult.
    fn assert_failed_without_result(instance: &HolonReference) {
        let records =
            related_members(instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap();
        let step = records.last().unwrap();
        assert_eq!(
            step.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            Some(BaseValue::EnumValue(ExecutionStatus::Failed.as_enum_value()))
        );
        assert!(related_members(step, QueryRelationshipTypeName::Result).unwrap().is_empty());
        assert!(related_members(instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn subtype_members_sort_by_a_selector_inherited_from_the_declared_type() {
        let world = SortWorld::new();
        let work = world.member_type("Work", &[("Title", true, &world.string_type)]);
        let book = world.subtype("Book", Some(&work), &[]);
        let film = world.subtype("Film", Some(&work), &[]);
        let members = [
            world.member("book-c", &book, &[("Title", text("Charlie"))]),
            world.member("film-a", &film, &[("Title", text("Alpha"))]),
            world.member("book-b", &book, &[("Title", text("Bravo"))]),
            world.member("film-b", &film, &[("Title", text("Bravo"))]),
        ];
        let root = world.order_by(vec![world.spec("spec", Some(text("Title")), None, None)]);

        let (_, sorted) = world.run(&root, &work, &members);
        let expected = [&members[1], &members[2], &members[3], &members[0]];
        assert_eq!(
            refs_of(&sorted.unwrap()),
            expected.iter().map(|member| member.reference_id_string()).collect::<Vec<_>>(),
            "Title resolves once on the declared Work type; ties keep input order"
        );
    }

    #[test]
    fn a_subtype_only_selector_is_rejected_even_when_every_member_declares_it() {
        let world = SortWorld::new();
        let work = world.member_type("Work", &[("Title", true, &world.string_type)]);
        let book = world.subtype("Book", Some(&work), &[("Pages", false, &world.integer_type)]);
        let root = world.order_by(vec![world.spec("spec", Some(text("Pages")), None, None)]);

        for members in [vec![], vec![world.member("book", &book, &[("Pages", number(3))])]] {
            let (instance, sorted) = world.run(&root, &work, &members);
            let error = sorted.unwrap_err();
            assert!(
                matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. }
                    if name == "Pages"),
                "{} member(s): unexpected error: {error:?}",
                members.len()
            );
            assert_failed_without_result(&instance);
        }
    }

    #[test]
    fn an_undeclared_selector_fails_even_for_empty_input() {
        let world = SortWorld::new();
        let book = world.member_type("Book", &[("Title", true, &world.string_type)]);
        let root = world.order_by(vec![world.spec("spec", Some(text("Nope")), None, None)]);

        let (instance, sorted) = world.run(&root, &book, &[]);
        let error = sorted.unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. } if name == "Nope"),
            "unexpected error: {error:?}"
        );
        assert_failed_without_result(&instance);
    }

    #[test]
    fn requiredness_comes_from_the_declared_element_type() {
        let world = SortWorld::new();
        let optional = world.member_type("Film", &[("Title", false, &world.string_type)]);
        let required = world.member_type("Book", &[("Title", true, &world.string_type)]);
        let root = world.order_by(vec![world.spec("spec", Some(text("Title")), None, None)]);

        // Declared optional: an absent Title is a missing value, placed last.
        let titled = world.member("titled", &optional, &[("Title", text("Bravo"))]);
        let untitled = world.member("untitled", &optional, &[]);
        let (_, sorted) = world.run(&root, &optional, &[untitled.clone(), titled.clone()]);
        assert_eq!(refs_of(&sorted.unwrap()), refs_of(&[titled, untitled.clone()]));

        // Declared required: the same absent value fails, whatever the member's
        // own descriptor says.
        let (instance, sorted) = world.run(&root, &required, &[untitled]);
        let error = sorted.unwrap_err();
        assert!(
            matches!(&error, HolonError::EmptyField(name) if name == "Title"),
            "unexpected error: {error:?}"
        );
        assert_failed_without_result(&instance);
    }

    #[test]
    fn member_failures_apply_to_every_occurrence_and_every_key() {
        let world = SortWorld::new();
        let book = world.member_type(
            "Book",
            &[("Title", true, &world.string_type), ("Pages", false, &world.integer_type)],
        );
        let pages_then_title = || {
            world.order_by(vec![
                world.spec("pages", Some(text("Pages")), None, None),
                world.spec("title", Some(text("Title")), None, None),
            ])
        };
        let cases: [(&str, Vec<HolonReference>, HolonErrorKindProbe); 4] = [
            (
                "malformed value on a key that does not decide the order",
                vec![
                    world.member("one", &book, &[("Title", text("A")), ("Pages", number(1))]),
                    world.member("two", &book, &[("Title", number(7)), ("Pages", number(2))]),
                ],
                HolonErrorKindProbe::ValueKindMismatch,
            ),
            (
                "malformed singleton",
                vec![world.member("only", &book, &[("Title", number(7))])],
                HolonErrorKindProbe::ValueKindMismatch,
            ),
            (
                "absent required value on a non-deciding key",
                vec![
                    world.member("one", &book, &[("Title", text("A")), ("Pages", number(1))]),
                    world.member("two", &book, &[("Pages", number(2))]),
                ],
                HolonErrorKindProbe::EmptyField,
            ),
            (
                "absent required singleton",
                vec![world.member("only", &book, &[])],
                HolonErrorKindProbe::EmptyField,
            ),
        ];
        for (label, members, expected) in cases {
            let (instance, sorted) = world.run(&pages_then_title(), &book, &members);
            let error = sorted.unwrap_err();
            assert!(expected.matches(&error), "{label}: unexpected error: {error:?}");
            assert_failed_without_result(&instance);
        }

        let undeclared = world.order_by(vec![world.spec("spec", Some(text("Nope")), None, None)]);
        let (instance, sorted) =
            world.run(&undeclared, &book, &[world.member("only", &book, &[("Title", text("A"))])]);
        let error = sorted.unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. } if name == "Nope"),
            "unexpected error: {error:?}"
        );
        assert_failed_without_result(&instance);
    }

    /// Error kinds the member-failure cases expect.
    enum HolonErrorKindProbe {
        ValueKindMismatch,
        EmptyField,
    }

    impl HolonErrorKindProbe {
        fn matches(&self, error: &HolonError) -> bool {
            match self {
                Self::ValueKindMismatch => matches!(error, HolonError::ValueKindMismatch { .. }),
                Self::EmptyField => matches!(error, HolonError::EmptyField(_)),
            }
        }
    }

    #[test]
    fn unsupported_domains_fail_even_for_empty_input() {
        let world = SortWorld::new();
        let book = world.member_type("Book", &[("Flag", false, &world.boolean_type)]);
        let root = world.order_by(vec![world.spec("spec", Some(text("Flag")), None, None)]);

        for members in [vec![], vec![world.member("book", &book, &[])]] {
            let (instance, sorted) = world.run(&root, &book, &members);
            let error = sorted.unwrap_err();
            assert!(
                matches!(error, HolonError::UnsupportedOperator { .. }),
                "{} member(s): unexpected error: {error:?}",
                members.len()
            );
            assert_failed_without_result(&instance);
        }
    }

    #[test]
    fn property_name_must_be_a_present_string_even_for_empty_input() {
        let world = SortWorld::new();
        let book = world.member_type("Book", &[("Title", true, &world.string_type)]);
        for (label, property_name) in [("missing", None), ("integer", Some(number(3)))] {
            let root = world.order_by(vec![world.spec("spec", property_name, None, None)]);
            let (instance, sorted) = world.run(&root, &book, &[]);
            let error = sorted.unwrap_err();
            match label {
                "missing" => assert!(
                    matches!(&error, HolonError::EmptyField(name) if name.starts_with("PropertyName (")),
                    "{label}: unexpected error: {error:?}"
                ),
                _ => assert!(
                    matches!(error, HolonError::UnexpectedValueType(..)),
                    "{label}: unexpected error: {error:?}"
                ),
            }
            assert_failed_without_result(&instance);
        }
    }

    #[test]
    fn five_specs_are_accepted() {
        let world = SortWorld::new();
        let book = world.member_type(
            "Book",
            &[("Title", true, &world.string_type), ("Pages", false, &world.integer_type)],
        );
        let specs = ["Pages", "Title", "Pages", "Title", "Pages"]
            .iter()
            .enumerate()
            .map(|(index, name)| world.spec(&format!("spec-{index}"), Some(text(name)), None, None))
            .collect();
        let root = world.order_by(specs);
        let members = [
            world.member("two", &book, &[("Title", text("B")), ("Pages", number(2))]),
            world.member("one", &book, &[("Title", text("A")), ("Pages", number(1))]),
        ];
        let (_, sorted) = world.run(&root, &book, &members);
        assert_eq!(refs_of(&sorted.unwrap()), refs_of(&[members[1].clone(), members[0].clone()]));
    }

    #[test]
    fn enum_default_failures_are_explicit_and_leave_the_spec_unchanged() {
        // An invalid descriptor default, and a descriptor with no default.
        let invalid_default = SortWorld::with_sort_direction(|property| {
            property.with_property_value(CorePropertyTypeName::DefaultValue, "Sideways").unwrap();
        });
        let no_default = SortWorld::with_sort_direction(|property| {
            property.remove_property_value(CorePropertyTypeName::DefaultValue).unwrap();
        });
        for (label, world) in [("invalid default", invalid_default), ("no default", no_default)] {
            let spec = world.spec("spec", Some(text("Title")), None, None);
            let before = spec.into_model().unwrap();
            let root = world.order_by(vec![spec.clone()]);
            let book = world.member_type("Book", &[("Title", true, &world.string_type)]);
            let (instance, sorted) = world.run(&root, &book, &[]);
            let error = sorted.unwrap_err();
            match label {
                "invalid default" => assert!(
                    matches!(error, HolonError::EnumVariantNotInSchema { .. }),
                    "{label}: unexpected error: {error:?}"
                ),
                _ => assert!(
                    matches!(&error, HolonError::EmptyField(name) if name == "SortDirection"),
                    "{label}: unexpected error: {error:?}"
                ),
            }
            assert_failed_without_result(&instance);
            assert_eq!(spec.into_model().unwrap(), before, "{label}: the spec is unchanged");
        }
    }

    #[test]
    fn explicit_enum_values_bypass_a_broken_default_lookup() {
        // Two Extends parents and no local DefaultValue: any default lookup fails.
        let world = SortWorld::with_sort_direction(|property| {
            property.remove_property_value(CorePropertyTypeName::DefaultValue).unwrap();
            let context = property.bound_context();
            let parents: Vec<HolonReference> = ["parent-a", "parent-b"]
                .iter()
                .map(|key| new_descriptor_holon(&context, key, key, "Property").unwrap().into())
                .collect();
            property.add_related_holons(CoreRelationshipTypeName::Extends, parents).unwrap();
        });
        let book = world.member_type("Book", &[("Title", true, &world.string_type)]);
        let members = [
            world.member("a", &book, &[("Title", text("A"))]),
            world.member("b", &book, &[("Title", text("B"))]),
        ];

        let explicit = world.order_by(vec![world.spec(
            "valid",
            Some(text("Title")),
            Some("Descending"),
            None,
        )]);
        let (_, sorted) = world.run(&explicit, &book, &members);
        assert_eq!(refs_of(&sorted.unwrap()), refs_of(&[members[1].clone(), members[0].clone()]));

        let invalid = world.order_by(vec![world.spec(
            "invalid",
            Some(text("Title")),
            Some("Sideways"),
            None,
        )]);
        let (_, sorted) = world.run(&invalid, &book, &members);
        let error = sorted.unwrap_err();
        assert!(
            matches!(error, HolonError::EnumVariantNotInSchema { .. }),
            "an invalid explicit value fails on its own, not through the default lookup: {error:?}"
        );

        let omitted = world.order_by(vec![world.spec("omitted", Some(text("Title")), None, None)]);
        let (_, sorted) = world.run(&omitted, &book, &members);
        assert!(sorted.is_err(), "only an absent value reaches the broken lookup");
    }

    #[test]
    fn a_missing_spec_declaration_propagates_the_descriptor_error() {
        // The spec type declares NullPlacement but no SortDirection, so
        // resolution reads the spec's valid selector and fails on the
        // undeclared SortDirection rather than defaulting to Ascending.
        let world = SortWorld::without_sort_direction();
        let root =
            world.order_by(vec![world.spec("undirected-spec", Some(text("Title")), None, None)]);

        // Sortable members, so only the missing declaration can fail the run.
        let book = world.member_type("Book", &[("Title", true, &world.string_type)]);
        let members = [
            world.member("b", &book, &[("Title", text("B"))]),
            world.member("a", &book, &[("Title", text("A"))]),
        ];
        let (instance, sorted) = world.run(&root, &book, &members);
        let error = sorted.unwrap_err();
        assert!(
            matches!(
                &error,
                HolonError::DescriptorDeclarationNotFound { kind, name, .. }
                    if kind == "property" && name == "SortDirection"
            ),
            "expected the undeclared SortDirection, got {error:?}"
        );
        assert_failed_without_result(&instance);
    }

    #[test]
    fn single_holon_convenience_delegates_binding_refusal() {
        let fixture = build_fixture();
        let expand = fixture.expand("expand", "AuthoredBy");
        let query = fixture.query_with_root(&expand);

        let error = query
            .begin_execution_for_holon(
                &fixture.context,
                fixture.focal_space(),
                fixture.saved(20),
                vec![fixture.saved(10)],
            )
            .unwrap_err();
        assert!(matches!(error, HolonError::NotImplemented(_)), "unexpected error: {error:?}");
        assert_no_runtime_records(&fixture);
    }

    // ---- QRY4b identity-based Distinct ---------------------------------------

    fn step_records(instance: &HolonReference) -> Vec<HolonReference> {
        related_members(instance, QueryRelationshipTypeName::ExpressionExecutions).unwrap()
    }

    fn status_value(status: ExecutionStatus) -> Option<BaseValue> {
        Some(BaseValue::EnumValue(status.as_enum_value()))
    }

    fn assert_step(record: &HolonReference, status: ExecutionStatus, has_result: bool) {
        assert_eq!(
            record.property_value(QueryPropertyTypeName::ExecutionStatus).unwrap(),
            status_value(status)
        );
        let results = related_members(record, QueryRelationshipTypeName::Result).unwrap();
        assert_eq!(results.len(), usize::from(has_result));
    }

    #[test]
    fn distinct_root_requires_input() {
        let fixture = build_fixture();
        let root = fixture.described_as("distinct", Q::Distinct);
        let query = fixture.query_with_root(&root);
        let error = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap_err();
        assert!(
            matches!(&error, HolonError::MissingRequiredRelationship { relationship, .. }
                if relationship == "Input"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn distinct_keeps_the_first_occurrence_of_each_saved_identity() {
        let fixture = build_fixture();
        let root = fixture.described_as("distinct", Q::Distinct);
        let before = root.into_model().unwrap();

        let (instance, members) = run_over(&fixture, &root, &[10, 11, 10, 12, 11]);
        let members = members.unwrap();
        assert_eq!(ids_of(&members), vec![id(10), id(11), id(12)]);
        assert_eq!(members, vec![fixture.saved(10), fixture.saved(11), fixture.saved(12)]);
        assert_step(&step_records(&instance)[0], ExecutionStatus::Complete, true);
        assert_eq!(root.into_model().unwrap(), before, "the definition is unchanged");
    }

    #[test]
    fn distinct_always_publishes_a_new_result_collection() {
        for sources in [&[][..], &[10, 11, 12][..]] {
            let fixture = build_fixture();
            let root = fixture.described_as("distinct", Q::Distinct);
            let query = fixture.query_with_root(&root);
            let input = fixture.collection_of("distinct-input", BOOK, sources);
            let input_holon = input.as_holon_reference().clone();
            let execution = query
                .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
                .unwrap();
            let result = execution.run().unwrap();

            assert_ne!(result.as_holon_reference(), &input_holon, "{sources:?}: never the input");
            let members = result.members().unwrap();
            assert_eq!(
                ids_of(&members),
                sources.iter().map(|value| id(*value)).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn distinct_keeps_different_identities_with_equal_values() {
        let world = SortWorld::new();
        let book = world.member_type("Book", &[("Title", true, &world.string_type)]);
        let first = world.member("first", &book, &[("Title", text("Same"))]);
        let second = world.member("second", &book, &[("Title", text("Same"))]);
        let root = world.fixture.described_as("distinct", Q::Distinct);

        let (_, members) = world.run(
            &root,
            &book,
            &[first.clone(), second.clone(), first.clone(), second.clone()],
        );
        assert_eq!(members.unwrap(), vec![first, second]);
    }

    #[test]
    fn distinct_treats_each_reference_phase_as_its_own_identity() {
        let world = SortWorld::new();
        let context = &world.fixture.context;
        let transient = new_test_holon(context, "lineage").unwrap();
        let staged: HolonReference =
            context.mutation().stage_new_holon(transient.clone()).unwrap().into();
        let transient: HolonReference = transient.into();
        let root = world.fixture.described_as("distinct", Q::Distinct);
        // Undescribed members: the engine trusts the declared type, not the members.
        let thing = world.member_type("Thing", &[]);

        let (_, members) = world.run(
            &root,
            &thing,
            &[transient.clone(), staged.clone(), transient.clone(), staged.clone()],
        );
        assert_eq!(members.unwrap(), vec![transient, staged]);
    }

    #[test]
    fn distinct_position_in_the_chain_decides_the_survivors() {
        // Expand(AuthoredBy) over [20, 30] is [24, 29, 24, 29, 24].
        let cases: [(&[(Q, Option<i64>)], Vec<u8>); 5] = [
            (&[(Q::Distinct, None)], vec![24, 29]),
            (&[(Q::Skip, Some(1)), (Q::Distinct, None)], vec![29, 24]),
            (&[(Q::Distinct, None), (Q::Skip, Some(1))], vec![29]),
            (&[(Q::Limit, Some(1)), (Q::Distinct, None)], vec![24]),
            (&[(Q::Distinct, None), (Q::Limit, Some(1))], vec![24]),
        ];
        for (steps, expected) in cases {
            let fixture = build_fixture();
            let mut expand = fixture.expand("expand", "AuthoredBy");
            let mut tail: Vec<TransientReference> = steps
                .iter()
                .enumerate()
                .map(|(index, (kind, count))| {
                    let key = format!("step-{index}");
                    match kind {
                        Q::Distinct => fixture.described_as(&key, Q::Distinct),
                        _ => fixture.paginate(&key, kind.clone(), *count),
                    }
                })
                .collect();
            for index in (1..tail.len()).rev() {
                let next = tail[index].clone();
                chain(&mut tail[index - 1], &next);
            }
            chain(&mut expand, &tail[0]);

            let (_, members) = run_over(&fixture, &expand, &[20, 30]);
            assert_eq!(
                ids_of(&members.unwrap()),
                expected.iter().map(|value| id(*value)).collect::<Vec<_>>(),
                "Expand -> {steps:?}"
            );
        }
    }

    #[test]
    fn distinct_after_order_by_keeps_the_sorted_order_and_never_sorts_itself() {
        let world = SortWorld::new();
        let book = world.member_type("Book", &[("Title", true, &world.string_type)]);
        let [a, b, c] = ["A", "B", "C"]
            .map(|title| world.member(&format!("book-{title}"), &book, &[("Title", text(title))]));
        let input = [c.clone(), a.clone(), c.clone(), b.clone(), a.clone()];

        let mut order_by = world.order_by(vec![world.spec(
            "title",
            Some(text("Title")),
            Some("Descending"),
            None,
        )]);
        let distinct = world.fixture.described_as("distinct", Q::Distinct);
        chain(&mut order_by, &distinct);
        let (_, sorted) = world.run(&order_by, &book, &input);
        assert_eq!(sorted.unwrap(), vec![c.clone(), b.clone(), a.clone()]);

        let unsorted = world.fixture.described_as("unsorted", Q::Distinct);
        let (_, members) = world.run(&unsorted, &book, &input);
        assert_eq!(members.unwrap(), vec![c, a, b], "input order, not sort order");
    }

    #[test]
    fn a_predicate_attached_to_distinct_fails_that_step() {
        let fixture = build_fixture();
        let mut expand = fixture.expand("expand", "AuthoredBy");
        let mut distinct = fixture.described_as("distinct", Q::Distinct);
        let predicate = fixture.described("predicate", "QueryPredicate");
        distinct
            .add_related_holons(QueryRelationshipTypeName::SeedPredicate, vec![predicate.into()])
            .unwrap();
        chain(&mut expand, &distinct);

        let (instance, members) = run_over(&fixture, &expand, &[20]);
        let error = members.unwrap_err();
        assert!(
            matches!(&error, HolonError::InvalidParameter(detail) if detail.contains("SeedPredicate")),
            "unexpected error: {error:?}"
        );
        let records = step_records(&instance);
        assert_eq!(records.len(), 2);
        assert_step(&records[0], ExecutionStatus::Complete, true);
        assert_step(&records[1], ExecutionStatus::Failed, false);
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_failing_successor_leaves_distinct_complete() {
        let fixture = build_fixture();
        let mut distinct = fixture.described_as("distinct", Q::Distinct);
        let skip = fixture.paginate("skip", Q::Skip, None);
        chain(&mut distinct, &skip);

        let (instance, members) = run_over(&fixture, &distinct, &[10, 10]);
        assert!(
            matches!(members.unwrap_err(), HolonError::EmptyField(name) if name == "SkipCount")
        );
        let records = step_records(&instance);
        assert_step(&records[0], ExecutionStatus::Complete, true);
        assert_step(&records[1], ExecutionStatus::Failed, false);
    }

    // ---- QRY-F1 declared element type and extension dispatch ----------------

    #[test]
    fn caller_input_must_declare_exactly_one_element_type() {
        let fixture = build_fixture();
        let expand = fixture.expand("expand", "AuthoredBy");
        let query = fixture.query_with_root(&expand);

        let untyped = fixture.described("untyped-input", "HolonCollection");
        let error = query
            .begin_execution(
                &fixture.context,
                fixture.focal_space(),
                Some(HolonCollectionReference::new(untyped.into()).unwrap()),
                Vec::new(),
            )
            .unwrap_err();
        assert!(
            matches!(&error, HolonError::MissingRequiredRelationship { relationship, .. }
                if relationship == "ElementType"),
            "unexpected error: {error:?}"
        );
        assert_no_runtime_records(&fixture);

        let mut ambiguous = fixture.described("ambiguous-input", "HolonCollection");
        ambiguous
            .add_related_holons(
                CoreRelationshipTypeName::ElementType,
                vec![fixture.saved(BOOK), fixture.saved(PERSON)],
            )
            .unwrap();
        let error = query
            .begin_execution(
                &fixture.context,
                fixture.focal_space(),
                Some(HolonCollectionReference::new(ambiguous.into()).unwrap()),
                Vec::new(),
            )
            .unwrap_err();
        assert!(
            matches!(&error, HolonError::MultipleRelatedHolons { relationship, count: 2, .. }
                if relationship == "ElementType"),
            "unexpected error: {error:?}"
        );
        assert_no_runtime_records(&fixture);
    }

    #[test]
    fn each_step_declares_its_output_element_type() {
        let fixture = build_fixture();
        // Expand(AuthoredBy) -> Distinct -> Skip -> Limit -> Expand(AuthorOf):
        // navigation derives its target type; the others preserve their input's.
        let mut to_authors = fixture.expand("to-authors", "AuthoredBy");
        let mut distinct = fixture.described_as("distinct", Q::Distinct);
        let mut skip = fixture.paginate("skip", Q::Skip, Some(0));
        let mut limit = fixture.paginate("limit", Q::Limit, Some(10));
        let to_books = fixture.expand("to-books", "AuthorOf");
        chain(&mut limit, &to_books);
        chain(&mut skip, &limit);
        chain(&mut distinct, &skip);
        chain(&mut to_authors, &distinct);

        let (instance, members) = run_over(&fixture, &to_authors, &[20, 27]);
        assert_eq!(ids_of(&members.unwrap()), vec![id(20), id(27)]);
        let declared: Vec<HolonReference> = step_records(&instance)
            .iter()
            .map(|record| {
                element_type_of(
                    &require_single_related(record, QueryRelationshipTypeName::Result).unwrap(),
                )
            })
            .collect();
        let person = fixture.saved(PERSON);
        let book = fixture.saved(BOOK);
        assert_eq!(declared, vec![person.clone(), person.clone(), person.clone(), person, book]);
    }

    #[test]
    fn order_by_preserves_the_declared_element_type() {
        let world = SortWorld::new();
        let work = world.member_type("Work", &[("Title", true, &world.string_type)]);
        let root = world.order_by(vec![world.spec("spec", Some(text("Title")), None, None)]);
        let query = world.fixture.query_with_root(&root);
        let input = world.fixture.typed_collection(
            "sort-input",
            work.clone(),
            vec![world.member("only", &work, &[("Title", text("A"))])],
        );

        let result = query
            .begin_execution(
                &world.fixture.context,
                world.fixture.focal_space(),
                Some(input),
                Vec::new(),
            )
            .unwrap()
            .run()
            .unwrap();
        assert_eq!(element_type_of(result.as_holon_reference()), work);
    }

    #[test]
    fn expand_resolves_against_the_declared_type_even_for_empty_input() {
        let fixture = build_fixture();
        // Empty Book input still derives the AuthoredBy target type …
        let expand = fixture.expand("expand", "AuthoredBy");
        let query = fixture.query_with_root(&expand);
        let result = query
            .begin_execution(
                &fixture.context,
                fixture.focal_space(),
                Some(fixture.collection_of("empty-books", BOOK, &[])),
                Vec::new(),
            )
            .unwrap()
            .run()
            .unwrap();
        assert!(result.members().unwrap().is_empty());
        assert_eq!(element_type_of(result.as_holon_reference()), fixture.saved(PERSON));

        // … and a relationship Book does not expose fails without any member.
        let error = run_expand(&fixture, "AuthorOf", BOOK, &[]).unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. }
                if name == "AuthorOf"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn members_are_not_checked_against_the_declared_type() {
        let fixture = build_fixture();
        // A Person inside a Book-declared collection: conformance belongs to the
        // data lifecycle, so the engine neither scans nor rejects it.
        let root = fixture.described_as("distinct", Q::Distinct);
        let (_, members) = run_over(&fixture, &root, &[20, 24, 20]);
        assert_eq!(ids_of(&members.unwrap()), vec![id(20), id(24)]);
    }

    #[test]
    fn an_extension_of_a_supported_expression_executes_as_that_kind() {
        let fixture = build_fixture();
        let skip_type = fixture.type_descriptor("Skip");
        let paged_skip = stage_canonical(&fixture.context, "PagedSkip", Some(&skip_type));
        let mut root = new_test_holon(&fixture.context, "paged-skip").unwrap();
        root.with_descriptor(paged_skip).unwrap();
        root.with_property_value(QueryPropertyTypeName::SkipCount, MapInteger(1)).unwrap();

        let (_, members) = run_over(&fixture, &root, &[10, 11, 12]);
        assert_eq!(ids_of(&members.unwrap()), vec![id(11), id(12)]);
    }

    #[test]
    fn a_same_named_unrelated_expression_is_not_implemented() {
        let fixture = build_fixture();
        fixture.type_descriptor("Skip");
        // Named `Skip`, but neither the canonical descriptor nor an extension of it.
        let impostor =
            new_holon_type_descriptor(&fixture.context, "Impostor.Skip", "Skip").unwrap();
        let mut root = new_test_holon(&fixture.context, "impostor").unwrap();
        root.with_descriptor(impostor.into()).unwrap();
        root.with_property_value(QueryPropertyTypeName::SkipCount, MapInteger(1)).unwrap();

        let (instance, members) = run_over(&fixture, &root, &[10, 11, 12]);
        assert!(
            matches!(members.unwrap_err(), HolonError::NotImplemented(_)),
            "an unrelated type is not dispatched by name"
        );
        assert_step(&step_records(&instance)[0], ExecutionStatus::Failed, false);
    }

    // ---- QRY-F1 predicate filtering ------------------------------------------

    use crate::query_layer::predicate_test_support::{token, PredicateWorld};

    /// A predicate world sharing the execution fixture's transaction.
    fn predicate_world(fixture: &Fixture) -> PredicateWorld {
        PredicateWorld::new(fixture.context.clone())
    }

    /// A `Filter` applying `predicate`.
    fn filter_of(fixture: &Fixture, key: &str, predicate: HolonReference) -> TransientReference {
        let mut filter = fixture.described_as(key, Q::Filter);
        filter.add_related_holons(QueryRelationshipTypeName::Predicate, vec![predicate]).unwrap();
        filter
    }

    /// Runs `root` over a collection declared as `element_type` holding `members`.
    fn run_typed(
        fixture: &Fixture,
        root: &TransientReference,
        element_type: &HolonReference,
        members: &[HolonReference],
    ) -> (HolonReference, Result<HolonCollectionReference, HolonError>) {
        let query = fixture.query_with_root(root);
        let input =
            fixture.typed_collection("filter-input", element_type.clone(), members.to_vec());
        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), Some(input), Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        (instance, execution.run())
    }

    fn result_members(result: &HolonCollectionReference) -> Vec<HolonReference> {
        result.members().unwrap()
    }

    #[test]
    fn scalar_literal_rejection_precedes_empty_filter_input() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        world.string_bound(&world.map_string, "TightQueryLiteral", 3);
        let predicate = world.contains("Title", "long");
        let filter = filter_of(&fixture, "filter", predicate.clone());
        let definition = filter.into_model().unwrap();
        let predicate_definition = predicate.into_model().unwrap();
        let (_, result) = run_typed(&fixture, &filter, &world.book, &[]);
        assert!(matches!(result, Err(HolonError::ValueConstraintViolation { .. })), "{result:?}");
        assert_eq!(filter.into_model().unwrap(), definition);
        assert_eq!(predicate.into_model().unwrap(), predicate_definition);
    }

    #[test]
    fn filter_root_retains_matching_occurrences_and_the_declared_type() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let a = world.member("a", &world.book, &[("Title", text("Map of Straße"))]);
        let b = world.member("b", &world.book, &[("Title", text("Atlas"))]);
        let c = world.member("c", &world.book, &[("Title", text("STRASSE plans"))]);
        let filter = filter_of(&fixture, "filter", world.contains("Title", "strasse"));

        let (instance, result) =
            run_typed(&fixture, &filter, &world.book, &[c.clone(), a.clone(), b, a.clone()]);
        let result = result.expect("Filter executes");
        assert_eq!(result_members(&result), vec![c, a.clone(), a], "order and duplicates kept");
        assert_eq!(element_type_of(result.as_holon_reference()), world.book);
        assert_step(&step_records(&instance)[0], ExecutionStatus::Complete, true);
    }

    #[test]
    fn filter_root_requires_input() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let filter = filter_of(&fixture, "filter", world.contains("Title", "x"));
        let error = fixture
            .query_with_root(&filter)
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap_err();
        assert!(
            matches!(&error, HolonError::MissingRequiredRelationship { relationship, .. }
                if relationship == "Input"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn an_invalid_filter_fails_even_for_empty_input() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let filter = filter_of(&fixture, "filter", world.contains("Undeclared", "x"));

        let (instance, result) = run_typed(&fixture, &filter, &world.book, &[]);
        assert!(
            matches!(result, Err(HolonError::DescriptorDeclarationNotFound { .. })),
            "the predicate is validated against the declared type, not the members"
        );
        assert_failed_without_result(&instance);
    }

    #[test]
    fn a_filter_requires_exactly_one_predicate() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let unfiltered = fixture.described_as("filter", Q::Filter);
        let (_, result) = run_typed(&fixture, &unfiltered, &world.book, &[]);
        assert!(matches!(
            result,
            Err(HolonError::MissingRequiredRelationship { relationship, .. }) if relationship == "Predicate"
        ));

        let mut doubled = fixture.described_as("filter-2", Q::Filter);
        doubled
            .add_related_holons(
                QueryRelationshipTypeName::Predicate,
                vec![world.contains("Title", "a"), world.contains("Title", "b")],
            )
            .unwrap();
        let (_, result) = run_typed(&fixture, &doubled, &world.book, &[]);
        assert!(matches!(result, Err(HolonError::MultipleRelatedHolons { .. })));
    }

    #[test]
    fn filter_and_distinct_compose_in_either_order() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let a = world.member("a", &world.book, &[("Title", text("Map"))]);
        let b = world.member("b", &world.book, &[("Title", text("Atlas"))]);
        let input = [a.clone(), b.clone(), a.clone(), b];

        let mut filter_first = filter_of(&fixture, "filter", world.contains("Title", "map"));
        let distinct_second = fixture.described_as("distinct", Q::Distinct);
        chain(&mut filter_first, &distinct_second);
        let (instance, result) = run_typed(&fixture, &filter_first, &world.book, &input);
        assert_eq!(result_members(&result.unwrap()), vec![a.clone()]);
        let records = step_records(&instance);
        let filtered = require_single_related(&records[0], QueryRelationshipTypeName::Result)
            .and_then(|collection| HolonCollectionReference::new(collection))
            .unwrap();
        assert_eq!(
            result_members(&filtered),
            vec![a.clone(), a.clone()],
            "Filter keeps duplicates"
        );

        let mut distinct_first = fixture.described_as("distinct-2", Q::Distinct);
        let filter_second = filter_of(&fixture, "filter-2", world.contains("Title", "map"));
        chain(&mut distinct_first, &filter_second);
        let (_, result) = run_typed(&fixture, &distinct_first, &world.book, &input);
        assert_eq!(result_members(&result.unwrap()), vec![a]);
    }

    #[test]
    fn a_failing_filter_leaves_its_predecessor_complete() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let member = world.member("untitled", &world.book, &[]);
        let mut distinct = fixture.described_as("distinct", Q::Distinct);
        // Title is required, so evaluation fails on the untitled member.
        let filter = filter_of(&fixture, "filter", world.contains("Title", "x"));
        chain(&mut distinct, &filter);

        let (instance, result) = run_typed(&fixture, &distinct, &world.book, &[member]);
        assert!(matches!(result, Err(HolonError::EmptyField(_))));
        let records = step_records(&instance);
        assert_step(&records[0], ExecutionStatus::Complete, true);
        assert_step(&records[1], ExecutionStatus::Failed, false);
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_seed_predicate_is_validated_against_the_owns_target_type() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        // The owned holons are Books, but Seeds declare the root type, which
        // declares no Title: the predicate fails before any owned holon is read.
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        seed.add_related_holons(
            QueryRelationshipTypeName::SeedPredicate,
            vec![world.contains("Title", "x")],
        )
        .unwrap();
        let query = fixture.query_with_root(&seed);
        let execution = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        let error = execution.run().unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. } if name == "Title"),
            "unexpected error: {error:?}"
        );
        assert_failed_without_result(&instance);
    }

    #[test]
    fn an_expansion_predicate_is_validated_against_the_target_type_before_navigating() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        // AuthoredBy targets Person, which declares no Title. The input is
        // empty, so the error cannot come from a navigated member.
        let mut expand = fixture.expand("expand", "AuthoredBy");
        expand
            .add_related_holons(
                QueryRelationshipTypeName::ExpansionPredicate,
                vec![world.contains("Title", "x")],
            )
            .unwrap();
        let (instance, result) = run_typed(&fixture, &expand, &fixture.saved(BOOK), &[]);
        assert!(
            matches!(&result, Err(HolonError::DescriptorDeclarationNotFound { name, descriptor, .. })
                if name == "Title" && descriptor.contains("Person")),
            "unexpected result: {result:?}"
        );
        assert_failed_without_result(&instance);
    }

    // ---- QRY-F2 equality through the predicate path ----------------------------

    #[test]
    fn an_equals_filter_keeps_order_duplicates_and_the_declared_type() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let draft = world.member("draft", &world.book, &[("Status", token("Draft"))]);
        let published = world.member("published", &world.book, &[("Status", token("Published"))]);
        let filter =
            filter_of(&fixture, "filter", world.equals("Status", &world.status, token("Draft")));
        let definition = filter.into_model().unwrap();

        let (instance, result) =
            run_typed(&fixture, &filter, &world.book, &[draft.clone(), published, draft.clone()]);
        let result = result.expect("an Equals Filter executes");
        assert_eq!(result_members(&result), vec![draft.clone(), draft]);
        assert_eq!(element_type_of(result.as_holon_reference()), world.book);
        assert_step(&step_records(&instance)[0], ExecutionStatus::Complete, true);
        assert_eq!(filter.into_model().unwrap(), definition, "the definition is unchanged");
    }

    #[test]
    fn an_invalid_equals_literal_fails_even_for_empty_input() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let filter =
            filter_of(&fixture, "filter", world.equals("Status", &world.status, token("Archived")));
        let (instance, result) = run_typed(&fixture, &filter, &world.book, &[]);
        assert!(
            matches!(result, Err(HolonError::EnumVariantNotInSchema { .. })),
            "the authored literal is validated before any member is read"
        );
        assert_failed_without_result(&instance);
    }

    #[test]
    fn an_equals_filter_composes_with_distinct_in_either_order() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let a = world.member("a", &world.book, &[("Title", text("t")), ("PageCount", number(3))]);
        let b = world.member("b", &world.book, &[("Title", text("t")), ("PageCount", number(4))]);
        let input = [a.clone(), b.clone(), a.clone(), b];
        let three = || world.equals("PageCount", &world.integer, number(3));

        let mut filter_first = filter_of(&fixture, "filter", three());
        chain(&mut filter_first, &fixture.described_as("distinct", Q::Distinct));
        let (_, result) = run_typed(&fixture, &filter_first, &world.book, &input);
        assert_eq!(result_members(&result.unwrap()), vec![a.clone()]);

        let mut distinct_first = fixture.described_as("distinct-2", Q::Distinct);
        chain(&mut distinct_first, &filter_of(&fixture, "filter-2", three()));
        let (_, result) = run_typed(&fixture, &distinct_first, &world.book, &input);
        assert_eq!(result_members(&result.unwrap()), vec![a]);
    }

    #[test]
    fn a_failing_equals_filter_leaves_its_predecessor_complete() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        // The stored Status is not an enum, which execution still rejects.
        let member = world.member("a", &world.book, &[("Title", text("t")), ("Status", number(1))]);
        let mut distinct = fixture.described_as("distinct", Q::Distinct);
        chain(
            &mut distinct,
            &filter_of(&fixture, "filter", world.equals("Status", &world.status, token("Draft"))),
        );

        let (instance, result) = run_typed(&fixture, &distinct, &world.book, &[member]);
        assert!(matches!(result, Err(HolonError::ValueKindMismatch { .. })));
        let records = step_records(&instance);
        assert_step(&records[0], ExecutionStatus::Complete, true);
        assert_step(&records[1], ExecutionStatus::Failed, false);
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn equals_attachments_are_validated_against_their_declared_types() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);

        // Seeds declare the root type, which declares no Title.
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        seed.add_related_holons(
            QueryRelationshipTypeName::SeedPredicate,
            vec![world.equals("Title", &world.text, text("x"))],
        )
        .unwrap();
        let execution = fixture
            .query_with_root(&seed)
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        assert!(matches!(
            execution.run(),
            Err(HolonError::DescriptorDeclarationNotFound { name, .. }) if name == "Title"
        ));
        assert_failed_without_result(&instance);

        // AuthoredBy targets Person, which declares no Title.
        let mut expand = fixture.expand("expand", "AuthoredBy");
        expand
            .add_related_holons(
                QueryRelationshipTypeName::ExpansionPredicate,
                vec![world.equals("Title", &world.text, text("x"))],
            )
            .unwrap();
        let (instance, result) = run_typed(&fixture, &expand, &fixture.saved(BOOK), &[]);
        assert!(
            matches!(&result, Err(HolonError::DescriptorDeclarationNotFound { name, descriptor, .. })
                if name == "Title" && descriptor.contains("Person")),
            "unexpected result: {result:?}"
        );
        assert_failed_without_result(&instance);
    }

    // ---- QRY-F3 recursive Boolean composition --------------------------------

    /// `Status = Published` and either an `atlas` Title or no `draft` Subtitle.
    fn nested_predicate(world: &PredicateWorld) -> HolonReference {
        world.all_of(vec![
            world.equals("Status", &world.status, token("Published")),
            world.any_of(vec![
                world.contains("Title", "atlas"),
                world.not(vec![world.contains("Subtitle", "draft")]),
            ]),
        ])
    }

    #[test]
    fn a_nested_filter_keeps_order_duplicates_and_the_declared_type() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let book = |key: &str, title: &str, subtitle: &str, status: &str| {
            world.member(
                key,
                &world.book,
                &[("Title", text(title)), ("Subtitle", text(subtitle)), ("Status", token(status))],
            )
        };
        let atlas = book("atlas", "Atlas", "draft", "Published");
        let roads = book("roads", "Roads", "final", "Published");
        let drafted = book("drafted", "Roads", "draft", "Published");
        let unpublished = book("unpublished", "Atlas", "final", "Draft");
        let filter = filter_of(&fixture, "filter", nested_predicate(&world));
        let definition = filter.into_model().unwrap();

        let (instance, result) = run_typed(
            &fixture,
            &filter,
            &world.book,
            &[roads.clone(), drafted, atlas.clone(), unpublished, roads.clone()],
        );
        let result = result.expect("a nested Filter executes");
        assert_eq!(result_members(&result), vec![roads.clone(), atlas, roads]);
        assert_eq!(element_type_of(result.as_holon_reference()), world.book);
        assert_step(&step_records(&instance)[0], ExecutionStatus::Complete, true);
        assert_eq!(filter.into_model().unwrap(), definition, "the definition is unchanged");
    }

    #[test]
    fn an_invalid_nested_predicate_fails_even_for_empty_input() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let mut cyclic = world.not(vec![]);
        cyclic
            .add_related_holons(QueryRelationshipTypeName::Predicate, vec![cyclic.clone()])
            .unwrap();

        for (key, predicate) in [
            ("childless", world.any_of(vec![world.contains("Title", "x"), world.not(vec![])])),
            ("empty", world.all_of(vec![world.contains("Title", "x"), world.all_of(vec![])])),
            ("cyclic", world.all_of(vec![cyclic])),
        ] {
            let filter = filter_of(&fixture, key, predicate);
            let (instance, result) = run_typed(&fixture, &filter, &world.book, &[]);
            assert!(
                matches!(
                    result,
                    Err(HolonError::MissingRequiredRelationship { .. })
                        | Err(HolonError::InvalidParameter(_))
                ),
                "{key}: the definition is rejected before any member is read: {result:?}"
            );
            assert_failed_without_result(&instance);
        }
    }

    #[test]
    fn nested_attachments_are_validated_against_their_declared_types() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let buried_title = || world.not(vec![world.all_of(vec![world.contains("Title", "x")])]);

        // Seeds declare the root type, which declares no Title.
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        seed.add_related_holons(QueryRelationshipTypeName::SeedPredicate, vec![buried_title()])
            .unwrap();
        let execution = fixture
            .query_with_root(&seed)
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        assert!(matches!(
            execution.run(),
            Err(HolonError::DescriptorDeclarationNotFound { name, .. }) if name == "Title"
        ));
        assert_failed_without_result(&instance);

        // AuthoredBy targets Person, which declares no Title.
        let mut expand = fixture.expand("expand", "AuthoredBy");
        expand
            .add_related_holons(QueryRelationshipTypeName::ExpansionPredicate, vec![buried_title()])
            .unwrap();
        let (instance, result) = run_typed(&fixture, &expand, &fixture.saved(BOOK), &[]);
        assert!(
            matches!(&result, Err(HolonError::DescriptorDeclarationNotFound { name, descriptor, .. })
                if name == "Title" && descriptor.contains("Person")),
            "unexpected result: {result:?}"
        );
        assert_failed_without_result(&instance);
    }

    #[test]
    fn a_nested_filter_composes_with_distinct_in_either_order() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let a = world.member(
            "a",
            &world.book,
            &[("Title", text("Atlas")), ("Status", token("Published"))],
        );
        let b =
            world.member("b", &world.book, &[("Title", text("Atlas")), ("Status", token("Draft"))]);
        let input = [a.clone(), b.clone(), a.clone(), b];

        let mut filter_first = filter_of(&fixture, "filter", nested_predicate(&world));
        chain(&mut filter_first, &fixture.described_as("distinct", Q::Distinct));
        let (_, result) = run_typed(&fixture, &filter_first, &world.book, &input);
        assert_eq!(result_members(&result.unwrap()), vec![a.clone()]);

        let mut distinct_first = fixture.described_as("distinct-2", Q::Distinct);
        chain(&mut distinct_first, &filter_of(&fixture, "filter-2", nested_predicate(&world)));
        let (_, result) = run_typed(&fixture, &distinct_first, &world.book, &input);
        assert_eq!(result_members(&result.unwrap()), vec![a]);
    }

    #[test]
    fn a_failing_nested_filter_stops_the_chain_and_leaves_its_predecessor_complete() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        // The first branch is true; the second must still read the required Title.
        let member = world.member("untitled", &world.book, &[("Subtitle", text("map"))]);
        let predicate = world.any_of(vec![
            world.contains("Subtitle", "map"),
            world.not(vec![world.contains("Title", "x")]),
        ]);
        let definition = predicate.into_model().unwrap();
        let mut distinct = fixture.described_as("distinct", Q::Distinct);
        let mut filter = filter_of(&fixture, "filter", predicate.clone());
        chain(&mut filter, &fixture.paginate("limit", Q::Limit, Some(1)));
        chain(&mut distinct, &filter);

        let (instance, result) = run_typed(&fixture, &distinct, &world.book, &[member]);
        assert!(matches!(result, Err(HolonError::EmptyField(_))));
        let records = step_records(&instance);
        assert_eq!(records.len(), 2, "the step after the failure does not execute");
        assert_step(&records[0], ExecutionStatus::Complete, true);
        assert_step(&records[1], ExecutionStatus::Failed, false);
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
        assert_eq!(predicate.into_model().unwrap(), definition, "the definition is unchanged");
    }

    // ---- Ordered comparisons -----------------------------------------------

    #[test]
    fn an_ordered_filter_keeps_order_duplicates_and_the_declared_type() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let pages = |key: &str, count: Option<i64>| {
            let mut values = vec![("Title", text("t"))];
            values.extend(count.map(|count| ("PageCount", number(count))));
            world.member(key, &world.book, &values)
        };
        let (short, exact, long, unknown) = (
            pages("short", Some(99)),
            pages("exact", Some(100)),
            pages("long", Some(300)),
            pages("unknown", None),
        );
        let filter = filter_of(
            &fixture,
            "filter",
            world.compare("PageCount", &world.greater_than_or_equal, &world.integer, number(100)),
        );
        let definition = filter.into_model().unwrap();

        let (instance, result) = run_typed(
            &fixture,
            &filter,
            &world.book,
            &[long.clone(), short, unknown, exact.clone(), long.clone()],
        );
        let result = result.expect("an ordered Filter executes");
        assert_eq!(result_members(&result), vec![long.clone(), exact, long]);
        assert_eq!(element_type_of(result.as_holon_reference()), world.book);
        assert_step(&step_records(&instance)[0], ExecutionStatus::Complete, true);
        assert_eq!(filter.into_model().unwrap(), definition, "the definition is unchanged");
    }

    #[test]
    fn an_invalid_ordered_predicate_fails_even_for_empty_input() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        for (key, predicate) in [
            ("unordered", world.compare("Status", &world.less_than, &world.status, token("Draft"))),
            ("unafforded", world.compare("Rank", &world.greater_than, &world.rank, number(1))),
            (
                "broader",
                world.compare("Title", &world.less_than_or_equal, &world.map_string, text("m")),
            ),
        ] {
            let filter = filter_of(&fixture, key, predicate);
            let (instance, result) = run_typed(&fixture, &filter, &world.book, &[]);
            assert!(
                matches!(
                    result,
                    Err(HolonError::UnsupportedOperator { .. })
                        | Err(HolonError::IncompatibleLiteralType { .. })
                ),
                "{key}: the definition is rejected before any member is read: {result:?}"
            );
            assert_failed_without_result(&instance);
        }
    }

    #[test]
    fn an_ordered_filter_composes_with_distinct_in_either_order() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let a = world.member("a", &world.book, &[("Title", text("Atlas"))]);
        let b = world.member("b", &world.book, &[("Title", text("Roads"))]);
        let input = [b.clone(), a.clone(), b.clone(), a];
        let after_m = || world.compare("Title", &world.greater_than, &world.text, text("M"));

        let mut filter_first = filter_of(&fixture, "filter", after_m());
        chain(&mut filter_first, &fixture.described_as("distinct", Q::Distinct));
        let (_, result) = run_typed(&fixture, &filter_first, &world.book, &input);
        assert_eq!(result_members(&result.unwrap()), vec![b.clone()]);

        let mut distinct_first = fixture.described_as("distinct-2", Q::Distinct);
        chain(&mut distinct_first, &filter_of(&fixture, "filter-2", after_m()));
        let (_, result) = run_typed(&fixture, &distinct_first, &world.book, &input);
        assert_eq!(result_members(&result.unwrap()), vec![b]);
    }

    #[test]
    fn a_failing_ordered_filter_stops_the_chain_and_leaves_its_predecessor_complete() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        // The stored PageCount is not an integer, which execution rejects.
        let member =
            world.member("a", &world.book, &[("Title", text("t")), ("PageCount", text("12"))]);
        let predicate = world.compare("PageCount", &world.less_than, &world.integer, number(50));
        let definition = predicate.into_model().unwrap();
        let mut distinct = fixture.described_as("distinct", Q::Distinct);
        let mut filter = filter_of(&fixture, "filter", predicate.clone());
        chain(&mut filter, &fixture.paginate("limit", Q::Limit, Some(1)));
        chain(&mut distinct, &filter);

        let (instance, result) = run_typed(&fixture, &distinct, &world.book, &[member]);
        assert!(matches!(result, Err(HolonError::ValueKindMismatch { .. })));
        let records = step_records(&instance);
        assert_eq!(records.len(), 2, "the step after the failure does not execute");
        assert_step(&records[0], ExecutionStatus::Complete, true);
        assert_step(&records[1], ExecutionStatus::Failed, false);
        assert!(related_members(&instance, QueryRelationshipTypeName::ExecutionResult)
            .unwrap()
            .is_empty());
        assert_eq!(predicate.into_model().unwrap(), definition, "the definition is unchanged");
    }

    #[test]
    fn ordered_attachments_are_validated_against_their_declared_types() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);

        // Seeds declare the root type, which declares no Title.
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        seed.add_related_holons(
            QueryRelationshipTypeName::SeedPredicate,
            vec![world.compare("Title", &world.less_than, &world.text, text("m"))],
        )
        .unwrap();
        let execution = fixture
            .query_with_root(&seed)
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap();
        let instance: HolonReference = execution.instance().clone().into();
        assert!(matches!(
            execution.run(),
            Err(HolonError::DescriptorDeclarationNotFound { name, .. }) if name == "Title"
        ));
        assert_failed_without_result(&instance);

        // AuthoredBy targets Person, which declares no Title.
        let mut expand = fixture.expand("expand", "AuthoredBy");
        expand
            .add_related_holons(
                QueryRelationshipTypeName::ExpansionPredicate,
                vec![world.compare("Title", &world.greater_than_or_equal, &world.text, text("m"))],
            )
            .unwrap();
        let (instance, result) = run_typed(&fixture, &expand, &fixture.saved(BOOK), &[]);
        assert!(
            matches!(&result, Err(HolonError::DescriptorDeclarationNotFound { name, descriptor, .. })
                if name == "Title" && descriptor.contains("Person")),
            "unexpected result: {result:?}"
        );
        assert_failed_without_result(&instance);
    }

    #[test]
    fn an_expansion_predicate_on_seed_holons_is_a_placement_error() {
        let fixture = build_fixture();
        let world = predicate_world(&fixture);
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        seed.add_related_holons(
            QueryRelationshipTypeName::ExpansionPredicate,
            vec![world.contains("Key", "x")],
        )
        .unwrap();
        let error = fixture
            .query_with_root(&seed)
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap()
            .run()
            .unwrap_err();
        assert!(
            matches!(&error, HolonError::InvalidParameter(detail) if detail.contains("ExpansionPredicate")),
            "unexpected error: {error:?}"
        );
    }

    // ---- QRY-C1 binding records, Bind, ExtendBindings -----------------------

    impl Fixture {
        /// Stages the canonical binding descriptors the runtime resolves by key.
        fn with_binding_types(self) -> Self {
            self.stage_binding_types();
            self
        }

        fn stage_binding_types(&self) {
            for type_name in ["BindingRecord", "BindingEntry", "BindingSchema", "BindingVariable"] {
                self.type_descriptor(type_name);
            }
        }

        fn bind(&self, binding_name: &str) -> TransientReference {
            let mut bind = self.described_as("bind", Q::Bind);
            bind.with_property_value(QueryPropertyTypeName::BindingName, binding_name).unwrap();
            bind
        }

        fn extend_bindings(
            &self,
            source: &str,
            relationship: &str,
            target: &str,
        ) -> TransientReference {
            let mut extend = self.described_as("extend-bindings", Q::ExtendBindings);
            extend
                .with_property_value(QueryPropertyTypeName::SourceBindingName, source)
                .unwrap()
                .with_property_value(QueryPropertyTypeName::ExpansionRelationshipName, relationship)
                .unwrap()
                .with_property_value(QueryPropertyTypeName::TargetBindingName, target)
                .unwrap();
            extend
        }

        /// Runs `root` over `input`, returning the instance and the result.
        fn run_with(
            &self,
            root: &TransientReference,
            input: HolonCollectionReference,
        ) -> (HolonReference, Result<HolonCollectionReference, HolonError>) {
            let query = self.query_with_root(root);
            let execution = query
                .begin_execution(&self.context, self.focal_space(), Some(input), Vec::new())
                .unwrap();
            let instance: HolonReference = execution.instance().clone().into();
            (instance, execution.run())
        }
    }

    fn binding_fixture() -> Fixture {
        build_fixture().with_binding_types()
    }

    fn members_of(collection: &HolonCollectionReference) -> Vec<HolonReference> {
        collection.members().unwrap()
    }

    /// Each record's entries as `(VariableName, bound holon id)`, in order.
    fn assignments(records: &[HolonReference]) -> Vec<Vec<(String, HolonId)>> {
        records
            .iter()
            .map(|record| {
                related_members(record, QueryRelationshipTypeName::Bindings)
                    .unwrap()
                    .iter()
                    .map(|entry| {
                        let name = match entry
                            .property_value(QueryPropertyTypeName::VariableName)
                            .unwrap()
                        {
                            Some(BaseValue::StringValue(name)) => name.0,
                            other => panic!("unexpected VariableName: {other:?}"),
                        };
                        let bound =
                            require_single_related(entry, QueryRelationshipTypeName::BoundHolon)
                                .unwrap();
                        (name, bound.holon_id().unwrap())
                    })
                    .collect()
            })
            .collect()
    }

    /// Bound holon ids of each record, in order.
    fn bound_ids(records: &[HolonReference]) -> Vec<Vec<HolonId>> {
        assignments(records)
            .into_iter()
            .map(|entries| entries.into_iter().map(|(_, id)| id).collect())
            .collect()
    }

    fn ids(values: &[&[u8]]) -> Vec<Vec<HolonId>> {
        values.iter().map(|row| row.iter().map(|value| id(*value)).collect()).collect()
    }

    fn result_schema(record: &HolonReference) -> Option<HolonReference> {
        optional_single_related(record, QueryRelationshipTypeName::ResultBindingSchema).unwrap()
    }

    /// The schema's variables as `(VariableName, declared type)`, in order.
    fn schema_variables(schema: &HolonReference) -> Vec<(String, HolonReference)> {
        related_members(schema, QueryRelationshipTypeName::BindingVariables)
            .unwrap()
            .iter()
            .map(|variable| {
                let name =
                    match variable.property_value(QueryPropertyTypeName::VariableName).unwrap() {
                        Some(BaseValue::StringValue(name)) => name.0,
                        other => panic!("unexpected VariableName: {other:?}"),
                    };
                (
                    name,
                    require_single_related(variable, QueryRelationshipTypeName::VariableType)
                        .unwrap(),
                )
            })
            .collect()
    }

    fn assert_invalid_parameter(
        result: Result<HolonCollectionReference, HolonError>,
        needle: &str,
    ) {
        let error = result.unwrap_err();
        assert!(
            matches!(&error, HolonError::InvalidParameter(detail) if detail.contains(needle)),
            "expected InvalidParameter mentioning {needle:?}, got {error:?}"
        );
    }

    #[test]
    fn bind_creates_one_record_per_occurrence_including_duplicates() {
        let fixture = binding_fixture();
        let bind = fixture.bind("book");
        let (instance, result) =
            fixture.run_with(&bind, fixture.collection_of("books", BOOK, &[20, 27, 20]));
        let result = result.unwrap();

        let records = members_of(&result);
        assert_eq!(
            assignments(&records),
            vec![
                vec![("book".to_string(), id(20))],
                vec![("book".to_string(), id(27))],
                vec![("book".to_string(), id(20))],
            ]
        );
        assert_ne!(
            records[0], records[2],
            "duplicate occurrences produce separate records with their own identity"
        );
        assert_eq!(
            element_type_of(result.as_holon_reference()),
            fixture.type_descriptor("BindingRecord")
        );
        let schema = result_schema(&step_records(&instance)[0]).expect("Bind records a schema");
        assert_eq!(schema_variables(&schema), vec![("book".to_string(), fixture.saved(BOOK))]);
        // The definition carries no runtime state.
        assert!(result_schema(&bind.clone().into()).is_none());
    }

    #[test]
    fn bind_over_empty_input_records_the_schema() {
        let fixture = binding_fixture();
        let (instance, result) =
            fixture.run_with(&fixture.bind("book"), fixture.collection("empty"));
        assert!(members_of(&result.unwrap()).is_empty());
        let schema = result_schema(&step_records(&instance)[0]).expect("recorded for empty input");
        assert_eq!(schema_variables(&schema), vec![("book".to_string(), fixture.saved(BOOK))]);
    }

    #[test]
    fn bind_refuses_a_binding_collection_or_an_extension_of_one() {
        let fixture = binding_fixture();
        let record_type = fixture.type_descriptor("BindingRecord");
        let pair_record = stage_canonical(&fixture.context, "PairRecord", Some(&record_type));
        for element_type in [record_type, pair_record] {
            let (instance, result) = fixture.run_with(
                &fixture.bind("again"),
                fixture.typed_collection("records", element_type, Vec::new()),
            );
            assert_invalid_parameter(result, "binding collection");
            let records = step_records(&instance);
            assert_step(&records[0], ExecutionStatus::Failed, false);
            assert!(result_schema(&records[0]).is_none(), "a failed step publishes no schema");
        }
    }

    #[test]
    fn bind_root_requires_input() {
        let fixture = binding_fixture();
        let query = fixture.query_with_root(&fixture.bind("book"));
        let error = query
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap_err();
        assert!(
            matches!(&error, HolonError::MissingRequiredRelationship { relationship, .. }
                if relationship == "Input"),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn bind_as_a_successor_binds_the_predecessor_result_at_its_declared_type() {
        let fixture = binding_fixture();
        let mut expand = fixture.expand("authors", "AuthoredBy");
        chain(&mut expand, &fixture.bind("author"));
        let (instance, result) =
            fixture.run_with(&expand, fixture.collection_of("books", BOOK, &[20]));
        assert_eq!(bound_ids(&members_of(&result.unwrap())), ids(&[&[24], &[29]]));
        let records = step_records(&instance);
        assert!(result_schema(&records[0]).is_none(), "Expand publishes no schema");
        assert_eq!(
            schema_variables(&result_schema(&records[1]).unwrap()),
            vec![("author".to_string(), fixture.saved(PERSON))]
        );
    }

    #[test]
    fn extend_bindings_appends_targets_in_input_then_traversal_order() {
        let fixture = binding_fixture();
        // book-c (28) has no author, so its record is dropped.
        let mut bind = fixture.bind("book");
        let mut by_author = fixture.extend_bindings("book", "AuthoredBy", "author");
        let by_city = fixture.extend_bindings("author", "LivesIn", "city");
        chain(&mut by_author, &by_city);
        chain(&mut bind, &by_author);
        let (instance, result) =
            fixture.run_with(&bind, fixture.collection_of("books", BOOK, &[20, 28, 27]));
        let records = members_of(&result.unwrap());

        // person-1 is bound in two records; each yields its own extensions.
        assert_eq!(
            bound_ids(&records),
            ids(&[&[20, 24, 42], &[20, 24, 43], &[20, 29, 44], &[27, 24, 42], &[27, 24, 43]])
        );
        assert_eq!(
            assignments(&records[..1])[0].iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
            vec!["book", "author", "city"]
        );

        let steps = step_records(&instance);
        let after_author = members_of(&HolonCollectionReference(
            require_single_related(&steps[1], QueryRelationshipTypeName::Result).unwrap(),
        ));
        assert_eq!(bound_ids(&after_author), ids(&[&[20, 24], &[20, 29], &[27, 24]]));
        let bound_books = members_of(&HolonCollectionReference(
            require_single_related(&steps[0], QueryRelationshipTypeName::Result).unwrap(),
        ));
        assert_eq!(
            bound_ids(&bound_books),
            ids(&[&[20], &[28], &[27]]),
            "input records are never modified"
        );
        assert_eq!(
            schema_variables(&result_schema(&steps[2]).unwrap()),
            vec![
                ("book".to_string(), fixture.saved(BOOK)),
                ("author".to_string(), fixture.saved(PERSON)),
                ("city".to_string(), fixture.saved(CITY)),
            ]
        );
        assert_ne!(
            result_schema(&steps[1]).unwrap(),
            result_schema(&steps[2]).unwrap(),
            "each ExtendBindings publishes a new schema"
        );
        assert_eq!(
            element_type_of(
                &require_single_related(&steps[2], QueryRelationshipTypeName::Result).unwrap()
            ),
            fixture.type_descriptor("BindingRecord")
        );
    }

    #[test]
    fn extend_bindings_navigates_inverse_names_and_keeps_duplicate_targets() {
        let fixture = binding_fixture();
        let mut bind = fixture.bind("author");
        chain(&mut bind, &fixture.extend_bindings("author", "AuthorOf", "book"));
        let (instance, result) =
            fixture.run_with(&bind, fixture.collection_of("people", PERSON, &[24]));
        assert_eq!(bound_ids(&members_of(&result.unwrap())), ids(&[&[24, 20], &[24, 27]]));
        assert_eq!(
            schema_variables(&result_schema(&step_records(&instance)[1]).unwrap())[1],
            ("book".to_string(), fixture.saved(BOOK))
        );

        // book-d repeats person-1 among its targets: each occurrence is a record.
        let mut bind = fixture.bind("book");
        chain(&mut bind, &fixture.extend_bindings("book", "AuthoredBy", "author"));
        let (_, result) = fixture.run_with(&bind, fixture.collection_of("book-d", BOOK, &[30]));
        assert_eq!(
            bound_ids(&members_of(&result.unwrap())),
            ids(&[&[30, 24], &[30, 29], &[30, 24]])
        );
    }

    #[test]
    fn extend_bindings_definition_errors_fail_before_any_member_is_read() {
        let fixture = binding_fixture();
        let comparison_on =
            |property: &str| fixture.comparison_on(property, None, fixture.saved(4));
        let qualified = fixture.comparison_on("Title", Some("book"), fixture.saved(4));
        let with_predicate = |predicate: HolonReference| {
            let mut extend = fixture.extend_bindings("book", "AuthoredBy", "author");
            extend
                .add_related_holons(QueryRelationshipTypeName::ExpansionPredicate, vec![predicate])
                .unwrap();
            extend
        };
        let cases: Vec<(&str, TransientReference, fn(&HolonError) -> bool)> = vec![
            (
                "unknown source",
                fixture.extend_bindings("nobody", "AuthoredBy", "author"),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("not in scope")),
            ),
            (
                "names compare as written",
                fixture.extend_bindings("Book", "AuthoredBy", "author"),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("not in scope")),
            ),
            (
                "rebinding",
                fixture.extend_bindings("book", "AuthoredBy", "book"),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("already in scope")),
            ),
            (
                "empty name",
                fixture.extend_bindings("book", "AuthoredBy", ""),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("variable name")),
            ),
            (
                "dotted name",
                fixture.extend_bindings("book", "AuthoredBy", "a.b"),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("variable name")),
            ),
            (
                "whitespace name",
                fixture.extend_bindings("book", "AuthoredBy", "a b"),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("variable name")),
            ),
            (
                "undeclared relationship",
                fixture.extend_bindings("book", "LivesIn", "city"),
                |e| matches!(e, HolonError::DescriptorDeclarationNotFound { name, .. } if name == "LivesIn"),
            ),
            (
                "predicate checked against the target type",
                with_predicate(comparison_on("Title")),
                |e| matches!(e, HolonError::DescriptorDeclarationNotFound { name, .. } if name == "Title"),
            ),
            (
                "qualified predicate leaf",
                with_predicate(qualified.clone()),
                |e| matches!(e, HolonError::InvalidParameter(d) if d.contains("SourceBindingName")),
            ),
            (
                // The shared declaration is optional; ExtendBindings still requires it.
                "missing source",
                {
                    let mut extend = fixture.described_as("extend-bindings", Q::ExtendBindings);
                    extend
                        .with_property_value(
                            QueryPropertyTypeName::ExpansionRelationshipName,
                            "AuthoredBy",
                        )
                        .unwrap()
                        .with_property_value(QueryPropertyTypeName::TargetBindingName, "author")
                        .unwrap();
                    extend
                },
                |e| matches!(e, HolonError::EmptyField(name) if name == "SourceBindingName"),
            ),
        ];
        for (case, extend, expected) in cases {
            let mut bind = fixture.bind("book");
            chain(&mut bind, &extend);
            let (instance, result) = fixture.run_with(&bind, fixture.collection("empty"));
            let error = result.unwrap_err();
            assert!(expected(&error), "{case}: unexpected error: {error:?}");
            let steps = step_records(&instance);
            assert_step(&steps[0], ExecutionStatus::Complete, true);
            assert!(result_schema(&steps[0]).is_some(), "{case}: Bind keeps its schema");
            assert_step(&steps[1], ExecutionStatus::Failed, false);
            assert!(result_schema(&steps[1]).is_none(), "{case}: no schema without a Result");
        }
    }

    #[test]
    fn extend_bindings_is_successor_only() {
        let fixture = binding_fixture();
        let extend = fixture.extend_bindings("book", "AuthoredBy", "author");
        let query = fixture.query_with_root(&extend);
        for input in [None, Some(fixture.collection("caller-input"))] {
            let error = query
                .begin_execution(&fixture.context, fixture.focal_space(), input, Vec::new())
                .unwrap_err();
            assert!(
                matches!(&error, HolonError::InvalidParameter(d) if d.contains("successor-only")),
                "unexpected error: {error:?}"
            );
        }

        // After Expand, binding scope has ended: there is no input schema.
        let mut expand = fixture.expand("authors", "AuthoredBy");
        chain(&mut expand, &fixture.extend_bindings("author", "LivesIn", "city"));
        let (_, result) = fixture.run_with(&expand, fixture.collection_of("books", BOOK, &[20]));
        assert_invalid_parameter(result, "binding schema");
    }

    #[test]
    fn a_root_operand_cannot_import_a_binding_scope() {
        let fixture = binding_fixture();
        let bind = fixture.bind("book");
        let (_, bound) = fixture.run_with(&bind, fixture.collection_of("books", BOOK, &[20]));
        let records = members_of(&bound.unwrap());

        // The caller re-supplies those records as a root operand.
        let mut skip = fixture.paginate("skip", Q::Skip, Some(0));
        chain(&mut skip, &fixture.extend_bindings("book", "AuthoredBy", "author"));
        let (instance, result) = fixture.run_with(
            &skip,
            fixture.typed_collection("records", fixture.type_descriptor("BindingRecord"), records),
        );
        assert_invalid_parameter(result, "binding schema");
        assert!(result_schema(&step_records(&instance)[0]).is_none());
    }

    #[test]
    fn collection_transforms_propagate_the_schema_by_identity() {
        let fixture = binding_fixture();
        let mut bind = fixture.bind("book");
        let mut skip = fixture.paginate("skip", Q::Skip, Some(1));
        let mut limit = fixture.paginate("limit", Q::Limit, Some(10));
        let mut distinct = fixture.described_as("distinct", Q::Distinct);
        let extend = fixture.extend_bindings("book", "AuthoredBy", "author");
        chain(&mut distinct, &extend);
        chain(&mut limit, &distinct);
        chain(&mut skip, &limit);
        chain(&mut bind, &skip);
        let (instance, result) =
            fixture.run_with(&bind, fixture.collection_of("books", BOOK, &[27, 20, 20]));
        // Skip counts record occurrences; Distinct keeps equal-assignment records.
        assert_eq!(
            bound_ids(&members_of(&result.unwrap())),
            ids(&[&[20, 24], &[20, 29], &[20, 24], &[20, 29]])
        );
        let steps = step_records(&instance);
        let bound = result_schema(&steps[0]).unwrap();
        for step in &steps[1..4] {
            assert_eq!(result_schema(step).unwrap(), bound, "propagated by identity");
            assert_eq!(
                element_type_of(
                    &require_single_related(step, QueryRelationshipTypeName::Result).unwrap()
                ),
                fixture.type_descriptor("BindingRecord")
            );
        }
        assert_ne!(result_schema(&steps[4]).unwrap(), bound);
    }

    #[test]
    fn distinct_removes_only_repeated_references_to_one_record() {
        let fixture = binding_fixture();
        let (_, bound) =
            fixture.run_with(&fixture.bind("book"), fixture.collection_of("books", BOOK, &[20]));
        let record = members_of(&bound.unwrap()).remove(0);
        let distinct = fixture.described_as("distinct", Q::Distinct);
        let (_, result) = fixture.run_with(
            &distinct,
            fixture.typed_collection(
                "records",
                fixture.type_descriptor("BindingRecord"),
                vec![record.clone(), record.clone()],
            ),
        );
        assert_eq!(members_of(&result.unwrap()), vec![record]);
    }

    #[test]
    fn an_unqualified_filter_on_a_binding_collection_fails_even_for_empty_input() {
        let fixture = binding_fixture();
        let leaf = fixture.comparison_on("Title", None, fixture.saved(4));
        let mut filter = fixture.described_as("filter", Q::Filter);
        filter.add_related_holons(QueryRelationshipTypeName::Predicate, vec![leaf]).unwrap();
        let mut bind = fixture.bind("book");
        chain(&mut bind, &filter);
        let (instance, result) = fixture.run_with(&bind, fixture.collection("empty"));
        let error = result.unwrap_err();
        assert!(
            matches!(&error, HolonError::DescriptorDeclarationNotFound { name, .. } if name == "Title"),
            "Title is not on BindingRecord's effective surface: {error:?}"
        );
        assert_step(&step_records(&instance)[1], ExecutionStatus::Failed, false);
    }

    #[test]
    fn a_qualified_order_by_spec_is_refused_without_a_binding_schema() {
        let world = SortWorld::new();
        world.fixture.stage_binding_types();
        let item = world.member_type("Item", &[("Name", true, &world.string_type)]);
        let named = world.member("named", &item, &[("Name", text("a"))]);
        let (_, records) = world.run(&world.fixture.bind("item"), &item, &[named.clone()]);
        let record_type = world.fixture.type_descriptor("BindingRecord");
        let qualified_order_by = || {
            world
                .order_by(vec![qualify(world.spec("name", Some(text("Name")), None, None), "item")])
        };
        // A root has no binding schema, whatever its operand's ElementType.
        for (element_type, members) in
            [(&item, vec![]), (&item, vec![named]), (&record_type, records.unwrap())]
        {
            let (instance, result) = world.run(&qualified_order_by(), element_type, &members);
            assert!(
                matches!(&result, Err(HolonError::InvalidParameter(m)) if m.contains("SourceBindingName")),
                "unexpected result: {result:?}"
            );
            let steps = step_records(&instance);
            assert_step(&steps[0], ExecutionStatus::Failed, false);
            assert!(result_schema(&steps[0]).is_none(), "no schema without a Result");
        }
    }

    #[test]
    fn qualified_attached_predicates_are_refused_at_seed_and_expand() {
        let fixture = binding_fixture();
        let qualified = || fixture.comparison_on("Title", Some("book"), fixture.saved(4));
        let mut seed = fixture.described_as("seed", Q::SeedHolons);
        seed.add_related_holons(QueryRelationshipTypeName::SeedPredicate, vec![qualified()])
            .unwrap();
        let execution = fixture
            .query_with_root(&seed)
            .begin_execution(&fixture.context, fixture.focal_space(), None, Vec::new())
            .unwrap();
        assert_invalid_parameter(execution.run(), "SourceBindingName");

        for input in [fixture.collection("empty"), fixture.collection_of("books", BOOK, &[20])] {
            let mut expand = fixture.expand("expand", "AuthoredBy");
            expand
                .add_related_holons(
                    QueryRelationshipTypeName::ExpansionPredicate,
                    vec![qualified()],
                )
                .unwrap();
            let (_, result) = fixture.run_with(&expand, input);
            assert_invalid_parameter(result, "SourceBindingName");
        }
    }

    /// `Bind(book) -> Filter((book, Title) contains "map")` over predicate-world
    /// books, the `Filter` shared by every run.
    fn qualified_title_filter(
        fixture: &Fixture,
        world: &PredicateWorld,
    ) -> (TransientReference, TransientReference) {
        let filter =
            filter_of(fixture, "filter", world.qualified("book", world.contains("Title", "map")));
        let mut bind = fixture.bind("book");
        chain(&mut bind, &filter);
        (bind, filter)
    }

    #[test]
    fn a_qualified_filter_keeps_whole_records_and_the_binding_schema() {
        let fixture = binding_fixture();
        let world = predicate_world(&fixture);
        let atlas = world.member("atlas", &world.book, &[("Title", text("Road Map"))]);
        let roads = world.member("roads", &world.book, &[("Title", text("Roads"))]);
        let (bind, filter) = qualified_title_filter(&fixture, &world);
        let filter_definition = filter.into_model().unwrap();

        let run = |members: Vec<HolonReference>| {
            let (instance, result) = fixture
                .run_with(&bind, fixture.typed_collection("books", world.book.clone(), members));
            (step_records(&instance), members_of(&result.unwrap()))
        };
        let (steps, retained) = run(vec![atlas.clone(), roads, atlas.clone()]);
        let bound = members_of(&HolonCollectionReference(
            require_single_related(&steps[0], QueryRelationshipTypeName::Result).unwrap(),
        ));
        // The original records, in order, with both occurrences of `atlas`.
        assert_eq!(retained, vec![bound[0].clone(), bound[2].clone()]);
        let schema = result_schema(&steps[0]).unwrap();
        assert_eq!(result_schema(&steps[1]).unwrap(), schema, "published by identity");
        assert_eq!(
            element_type_of(
                &require_single_related(&steps[1], QueryRelationshipTypeName::Result).unwrap()
            ),
            fixture.type_descriptor("BindingRecord")
        );

        // A second run resolves the same definition afresh: nothing is shared.
        let (second_steps, second) = run(vec![atlas]);
        assert_eq!(second.len(), 1);
        assert_ne!(result_schema(&second_steps[1]).unwrap(), schema);
        assert!(!retained.contains(&second[0]), "records are never reused across runs");
        assert_eq!(filter.into_model().unwrap(), filter_definition, "the definition is unchanged");

        // Empty input still publishes the schema with an empty result.
        let (empty_steps, empty) = run(Vec::new());
        assert!(empty.is_empty());
        assert!(result_schema(&empty_steps[1]).is_some());
    }

    #[test]
    fn a_qualified_filter_definition_error_fails_its_step_even_for_empty_input() {
        let fixture = binding_fixture();
        let world = predicate_world(&fixture);
        for (variable, property) in [("author", "Title"), ("book", "Narrator")] {
            let filter = filter_of(
                &fixture,
                "filter",
                world.qualified(variable, world.contains(property, "x")),
            );
            let mut bind = fixture.bind("book");
            chain(&mut bind, &filter);
            let (instance, result) = fixture
                .run_with(&bind, fixture.typed_collection("books", world.book.clone(), vec![]));
            assert!(result.is_err(), "({variable}, {property}) must fail");
            let steps = step_records(&instance);
            assert_step(&steps[0], ExecutionStatus::Complete, true);
            assert_step(&steps[1], ExecutionStatus::Failed, false);
            assert!(result_schema(&steps[1]).is_none(), "no schema without a Result");
        }
    }

    #[test]
    fn a_qualified_order_by_sorts_records_by_their_bound_values() {
        let world = SortWorld::new();
        world.fixture.stage_binding_types();
        let item = world.member_type(
            "Item",
            &[
                ("Name", true, &world.string_type),
                ("Rank", false, &world.integer_type),
                ("Flag", false, &world.boolean_type),
            ],
        );
        let a = world.member("a", &item, &[("Name", text("a")), ("Rank", number(1))]);
        let b = world.member("b", &item, &[("Name", text("a")), ("Rank", number(2))]);
        let c = world.member("c", &item, &[("Name", text("c"))]);
        let d = world.member("d", &item, &[("Name", text("a")), ("Rank", number(2))]);
        let qualify = |spec: HolonReference| qualify(spec, "item");
        let sorted_by = |specs: Vec<HolonReference>, members: &[HolonReference]| {
            let mut bind = world.fixture.bind("item");
            chain(&mut bind, &world.order_by(specs));
            world.run(&bind, &item, members)
        };

        // Rank descending with missing first, then Name: the Rank-2 tie keeps
        // input order, duplicate occurrences included.
        let specs = || {
            vec![
                qualify(world.spec(
                    "rank",
                    Some(text("Rank")),
                    Some("Descending"),
                    Some("Missing-First"),
                )),
                qualify(world.spec("name", Some(text("Name")), None, None)),
            ]
        };
        let input = [a.clone(), b.clone(), c.clone(), d.clone(), b.clone()];
        let (instance, sorted) = sorted_by(specs(), &input);
        let sorted = sorted.unwrap();
        let steps = step_records(&instance);
        let bound = members_of(&HolonCollectionReference(
            require_single_related(&steps[0], QueryRelationshipTypeName::Result).unwrap(),
        ));
        assert_eq!(
            sorted,
            vec![
                bound[2].clone(),
                bound[1].clone(),
                bound[3].clone(),
                bound[4].clone(),
                bound[0].clone()
            ],
            "the original records, reordered"
        );
        assert_eq!(result_schema(&steps[1]).unwrap(), result_schema(&steps[0]).unwrap());

        // Every key of every occurrence is checked, a singleton included.
        let unnamed = world.member("unnamed", &item, &[("Rank", number(3))]);
        let (instance, result) = sorted_by(specs(), &[unnamed]);
        assert!(
            matches!(&result, Err(HolonError::EmptyField(field)) if field == "Name (binding variable \"item\")"),
            "unexpected result: {result:?}"
        );
        assert!(result_schema(&step_records(&instance)[1]).is_none());

        // An unsupported domain fails before any member is read.
        let (_, result) =
            sorted_by(vec![qualify(world.spec("flag", Some(text("Flag")), None, None))], &[]);
        assert!(matches!(result, Err(HolonError::UnsupportedOperator { .. })), "{result:?}");
    }

    #[test]
    fn predicates_are_placed_only_on_their_owners() {
        let fixture = binding_fixture();
        let predicate: HolonReference = fixture.described("predicate", "QueryPredicate").into();
        let mut bind = fixture.bind("book");
        bind.add_related_holons(
            QueryRelationshipTypeName::ExpansionPredicate,
            vec![predicate.clone()],
        )
        .unwrap();
        let (_, result) = fixture.run_with(&bind, fixture.collection("empty"));
        assert_invalid_parameter(result, "Expand or ExtendBindings");

        let mut bind = fixture.bind("book");
        let mut extend = fixture.extend_bindings("book", "AuthoredBy", "author");
        extend
            .add_related_holons(QueryRelationshipTypeName::SeedPredicate, vec![predicate])
            .unwrap();
        chain(&mut bind, &extend);
        let (_, result) = fixture.run_with(&bind, fixture.collection("empty"));
        assert_invalid_parameter(result, "SeedPredicate");
    }

    #[test]
    fn each_invocation_builds_its_own_schemas_and_records() {
        let fixture = binding_fixture();
        let bind = fixture.bind("Book");
        let query = fixture.query_with_root(&bind);
        let run = || {
            let execution = query
                .begin_execution(
                    &fixture.context,
                    fixture.focal_space(),
                    Some(fixture.collection_of("books", BOOK, &[20])),
                    Vec::new(),
                )
                .unwrap();
            let instance: HolonReference = execution.instance().clone().into();
            let records = members_of(&execution.run().unwrap());
            (result_schema(&step_records(&instance)[0]).unwrap(), records)
        };
        let (first_schema, first_records) = run();
        let (second_schema, second_records) = run();
        assert_ne!(first_schema, second_schema);
        assert_ne!(first_records, second_records);
        assert_eq!(schema_variables(&first_schema)[0].0, "Book", "variable names keep their case");
    }
}
