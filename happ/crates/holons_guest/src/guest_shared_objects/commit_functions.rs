use hdk::prelude::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, RwLock},
};

use super::{
    commit_persistence_facts::{
        CommitPublications, LineageRoots, RelationshipDescriptorEntry, RelationshipDescriptorFacts,
    },
    commit_validation_findings::make_finding_holons_best_effort,
};
use crate::commit_audit;
use crate::persistence_layer::{
    delete_smartlink, expand_from_source, expand_from_source_by_key, get_holon, persist_holon,
    put_smartlink_cached, BucketAccess, SmartLinkWriteContext,
};
use core_types::{
    HolonWriteRequest, PreparedSmartLink, PutSmartLinkOutcome, SmartLink, VersionMetadata,
};

use holons_core::{
    core_shared_objects::{
        holon::{
            state::{AccessType, StagedState},
            RelationshipCommitScope,
        },
        pending_relationship_deltas::PendingRelationshipTarget,
        transactions::TxId,
        Holon, HolonCollection, ReadableHolonState, StagedHolon,
    },
    descriptors::{
        ComputedEffectiveSchema, Descriptor, DescriptorCommitEffects, EffectiveHolonDescriptor,
        TargetBinding,
    },
    reference_layer::ReadableHolon,
    HolonReference, StagedReference, WritableHolon,
};

use base_types::MapString;
use core_types::{CanonicalKey, HolonError, HolonId, KeyMatch, OccurrenceId, TemporaryId};
use holons_core::core_shared_objects::transactions::TransactionContext;
use holons_core::reference_layer::TransientReference;
use integrity_core_types::{LocalId, PropertyMap, RelationshipName};
use sha2::{Digest, Sha256};
pub use type_names::CorePropertyTypeName::{
    CommitRequestStatus, CommitsAttempted, ValidationViolationCount,
};
pub use type_names::CoreRelationshipTypeName::{RejectedHolons, SavedHolons};
pub use type_names::{
    CoreHolonTypeName, CorePropertyTypeName, CoreRelationshipTypeName, CoreValueTypeName,
    ToPropertyName, ToRelationshipName,
};

/// Represents the result of attempting to commit a staged holon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The holon transitioned to Committed.
    Saved {
        /// Metadata for a new immutable version that may establish a key.
        /// Graph-only updates reuse their existing version and have no publication.
        published: Option<VersionMetadata>,
    },
    /// No persistence action was required (already committed or unchanged).
    NoAction,
}

type RelationshipCollectionSnapshot = Vec<(RelationshipName, holons_core::HolonCollectionHandle)>;

/// Detailed diagnostics require an explicit build feature. Guest subscribers accept all levels;
/// `enabled!` cannot be used to avoid their formatting or host-call costs.
fn commit_profiling_enabled() -> bool {
    cfg!(feature = "commit-performance-profiling")
}

/// Temporary aggregate timings for locating relationship-commit hot spots.
///
/// These are intentionally local to one commit invocation: guest state must not
/// outlive the Wasm call, and the measurements must not alter commit behavior.
#[derive(Default)]
pub(crate) struct CommitPerformanceMetrics {
    validation_micros: i64,
    commit_pass_1_micros: i64,
    commit_pass_2_micros: i64,
    holon_persist_count: usize,
    holon_persist_micros: i64,
    pub(crate) relationship_descriptor_resolution_count: usize,
    relationship_descriptor_resolution_skip_count: usize,
    relationship_descriptor_resolution_micros: i64,
    endpoint_resolution_count: usize,
    endpoint_resolution_micros: i64,
    pub(crate) inverse_resolution_count: usize,
    inverse_resolution_skip_count: usize,
    inverse_resolution_micros: i64,
    smartlink_persist_count: usize,
    smartlink_persist_micros: i64,
    pub(crate) smartlink_expansion_count: usize,
    smartlink_expansion_skip_count: usize,
    smartlink_expansion_micros: i64,
    smartlink_expansion_links: usize,
    smartlink_action_create_count: usize,
    smartlink_action_create_micros: i64,
    pub(crate) semantic_forward_attempt_count: usize,
    pub(crate) semantic_inverse_attempt_count: usize,
    keyed_owns_index_attempt_count: usize,
    smartlink_inserted_count: usize,
    pub(crate) smartlink_already_present_count: usize,
    owns_index_bucket: Option<(LocalId, RelationshipName)>,
    pub(crate) owns_bucket_loads: usize,
    pub(crate) owns_key_lookup_count: usize,
    owns_key_lookup_skip_count: usize,
    owns_key_lookup_micros: i64,
    owns_key_lookup_links: usize,
    pub(crate) lineage_target_materialization_count: usize,
    lineage_target_materialization_skip_count: usize,
    lineage_target_materialization_micros: i64,
    exact_historical_read_count: usize,
    exact_historical_read_micros: i64,
    pub(crate) inverse_dedup_expansion_count: usize,
    inverse_dedup_expansion_skip_count: usize,
    inverse_dedup_expansion_micros: i64,
    inverse_dedup_candidate_count: usize,
    inverse_dedup_membership_check_count: usize,
    inverse_dedup_skip_count: usize,
    pub(crate) relationship_write_effects: usize,
    pub(crate) successful_removal_effects: usize,
}

impl CommitPerformanceMetrics {
    fn record_owns_bucket_load(&mut self, source: &LocalId, name: &RelationshipName) {
        if self
            .owns_index_bucket
            .as_ref()
            .is_some_and(|(space, owns)| source == space && name == owns)
        {
            self.owns_bucket_loads += 1;
        }
    }
}

/// Discovery-only attribution to the visited holon's direct describing type.
#[derive(Default)]
struct PreparationTypeMetrics {
    distinct_content: usize,
    visits: usize,
    micros: i64,
    backend_calls: u64,
    link_queries: u64,
    returned_links: u64,
    node_reads: u64,
}

#[derive(Clone, Copy)]
enum SmartLinkWriteCategory {
    SemanticForward,
    SemanticInverse,
    KeyedOwnsIndex,
}

/// Tracks `(lineage root, key)` entries already observed during this commit.
///
/// This avoids a repeated DHT query when a transaction creates several versions of
/// one lineage, while the shared bucket or exact keyed lookup supplies storage evidence.
#[derive(Default)]
struct KeyIndexMaintenance {
    observed_entries: HashSet<(LocalId, MapString)>,
}

fn performance_timestamp_micros() -> Option<i64> {
    if commit_profiling_enabled() {
        crate::performance::timestamp_micros()
    } else {
        None
    }
}

fn record_elapsed_micros(started_at: Option<i64>, total: &mut i64) {
    if let (Some(started_at), Some(completed_at)) = (started_at, performance_timestamp_micros()) {
        *total += completed_at.saturating_sub(started_at);
    }
}

/// Fences any selection observed while topology publication was still in progress,
/// including an early return after partial writes. Optional cache cleanup never
/// changes the authoritative Commit outcome.
struct EvolutionaryPublicationGuard {
    registry: Arc<holons_core::lineage_resolution::registry::LineageResolutionRegistry>,
    roots: HashSet<core_types::LineageId>,
}
impl Drop for EvolutionaryPublicationGuard {
    fn drop(&mut self) {
        for root in &self.roots {
            if let Err(error) = self.registry.invalidate(root) {
                warn!("Post-topology lineage invalidation failed: {error}");
            }
        }
    }
}

/// Captures the committed source selected for relationship persistence.
///
/// Relationship SmartLinks are anchored to the committed source selected in Pass 1.
///
/// New creates and version-producing updates commit to a new node id. Graph-only
/// updates commit to the existing persisted source id carried by the staged holon.
struct RelationshipCommitSource {
    source_local_id: LocalId,
    source_key: Option<MapString>,
    source_reference: HolonReference,
    governing_descriptor: std::sync::OnceLock<HolonReference>,
    schema: std::sync::OnceLock<Result<ComputedEffectiveSchema, HolonError>>,
    /// Only graph-only updates remove existing memberships. New versions publish
    /// their final snapshot without modifying the predecessor's relationships.
    removed_targets: BTreeMap<RelationshipName, Vec<HolonId>>,
}

/// Saved target anchors established by this invocation's accepted NoAction outcomes.
/// These subjects retain ForUpdate and do not appear in SavedHolons, but accepted
/// relationships may still target their unchanged persisted versions.
#[derive(Default)]
struct NoActionTargetAnchors {
    ids: HashMap<(TxId, TemporaryId), LocalId>,
}

impl NoActionTargetAnchors {
    fn remember(&mut self, reference: &StagedReference) -> Result<(), HolonError> {
        let source_id = reference.versioned_source_id()?.ok_or_else(|| {
            HolonError::InvalidState("NoAction target has no persisted source identity".into())
        })?;
        self.ids.insert((reference.tx_id(), reference.temporary_id()), source_id);
        Ok(())
    }

    fn resolve(&self, reference: &HolonReference) -> Result<HolonId, HolonError> {
        match reference.holon_id() {
            Err(error @ HolonError::NotImplemented(_)) => {
                if let HolonReference::Staged(staged) = reference {
                    if let Some(id) = self.ids.get(&(staged.tx_id(), staged.temporary_id())) {
                        return Ok(HolonId::Local(id.clone()));
                    }
                }
                Err(error)
            }
            result => result,
        }
    }
}

impl RelationshipCommitSource {
    fn from_committed_staged_holon(
        staged_reference: &StagedReference,
        staged_holon: &StagedHolon,
    ) -> Option<Self> {
        match staged_holon.get_staged_state() {
            StagedState::Committed(local_id) => Some(Self {
                source_local_id: local_id,
                source_key: staged_holon.key(),
                source_reference: staged_reference.into(),
                governing_descriptor: std::sync::OnceLock::new(),
                schema: std::sync::OnceLock::new(),
                removed_targets: if staged_holon.relationship_commit_scope()
                    == RelationshipCommitScope::TouchedOnly
                {
                    staged_holon
                        .pending_relationship_deltas()
                        .iter()
                        .map(|(name, delta)| {
                            let targets = delta
                                .removed
                                .iter()
                                .filter_map(|target| match target {
                                    PendingRelationshipTarget::Saved(id) => Some(id.clone()),
                                    // Hydrated saved memberships carry Saved identities. A target
                                    // introduced and removed while staged has no old stored link.
                                    PendingRelationshipTarget::Staged(_) => None,
                                })
                                .collect();
                            (name.clone(), targets)
                        })
                        .collect()
                } else {
                    BTreeMap::new()
                },
            }),
            _ => None,
        }
    }

    fn source_local_id(&self) -> &LocalId {
        &self.source_local_id
    }

    fn governing_descriptor(&self) -> Result<&HolonReference, HolonError> {
        if let Some(descriptor) = self.governing_descriptor.get() {
            return Ok(descriptor);
        }
        let descriptor = self.source_reference.holon_descriptor()?.holon().clone();
        Ok(self.governing_descriptor.get_or_init(|| descriptor))
    }

    /// Persistence operates after candidate assessment has frozen the authored contract.
    /// Bootstrap may be committing that contract itself, so reuse one source projection
    /// without constructing runtime schema results while materializing their prerequisites.
    fn declared_relationship(
        &self,
        name: &RelationshipName,
    ) -> Result<holons_core::descriptors::DeclaredRelationshipDescriptor, HolonError> {
        self.schema
            .get_or_init(|| {
                let descriptor = self.governing_descriptor()?;
                match EffectiveHolonDescriptor::find_for_instance(&self.source_reference)? {
                    Some(prepared) => ComputedEffectiveSchema::from_prepared(&prepared),
                    None => ComputedEffectiveSchema::resolve(descriptor),
                }
            })
            .as_ref()
            .map_err(Clone::clone)?
            .get_relationship_by_name(name.clone())?
            .try_into_declared_relationship_descriptor()
    }

    fn inverse_name(&self, name: &RelationshipName) -> Result<RelationshipName, HolonError> {
        self.declared_relationship(name)?.required_inverse()?.base_relationship_name()
    }
}

/// Assesses the complete Nursery's live candidates before persisting nodes or relationships.
///
/// Validation, Pass 1, and `CommitsAttempted` share one candidate set, excluding abandoned
/// and already committed entries. Every candidate is reassessed on each attempt. An
/// operational assessment error propagates without installing partial validation outcomes
/// or entering either persistence pass.
///
/// The returned transient CommitResponse holon carries:
/// - `CommitRequestStatus`: `Rejected` for semantic findings, `Incomplete` for persistence
///   failures, or `Complete` when both persistence passes succeed.
/// - `CommitsAttempted`: the number of live candidates presented to validation.
/// - `ValidationViolationCount`: the report's finding count, zero when accepted.
/// - `RejectedHolons`: finding-bearing staged candidates on rejection.
/// - `HasValidationFinding`: transient carriers for findings with no staged candidate.
/// - `SavedHolons`: successfully committed holons, empty on rejection.
///
/// Rejection refuses the entire candidate set before any persistence write. Replacement
/// findings remain on the staged holons for correction and travel with the staged pool;
/// aggregate findings are projected into transient response carriers. Transaction
/// lifecycle policy belongs to `TransactionContext`.
///
/// Pass 1 persists creates and new versions, and marks graph-only updates committed using
/// their existing source ids. An unchanged `ForUpdate` candidate produces `NoAction`, so
/// response counts need not balance. Persistence failures are recorded on staged errors
/// without reclassifying holons as abandoned. Any Pass 1 failure skips Pass 2.
///
/// Pass 2 scans the complete Nursery, including already committed sources from an incomplete
/// prior attempt, even when there are no live validation candidates. It snapshots eligible
/// relationships under a short-lived source lock, then resolves and writes links after
/// dropping that lock. Graph-only work also applies recorded removals, including emptied
/// collections; successor snapshots leave predecessor memberships intact. Exact deletion
/// and identical SmartLink replay are idempotent; conflicting replay remains an
/// operational failure. Pass 2 records the first error per source and returns `Incomplete`.
/// Persistence remains non-atomic: successful earlier writes are not rolled back.
pub fn commit(
    context: &Arc<TransactionContext>,
    staged_references: &[StagedReference],
) -> Result<TransientReference, HolonError> {
    let _audit = crate::commit_audit::Scope::start();
    // Clone bound handles once so assessment and Pass 1 share exactly the same workset.
    // Pass 2 still scans the complete Nursery for previously committed sources on retry.
    let mut candidates = Vec::new();
    for reference in staged_references {
        if reference.is_live_validation_candidate()? {
            candidates.push(reference.clone());
        }
    }
    let attempted_count = candidates.len() as i64;

    let mut response_reference =
        context.mutation().new_holon(Some(MapString("Commit Response".to_string())))?;
    response_reference
        .with_property_value(CommitRequestStatus, "Complete")?
        .with_property_value(CommitsAttempted, attempted_count)?
        .with_property_value(CorePropertyTypeName::DescriptorResetRequired, true)?;

    if staged_references.is_empty() {
        info!("Stage empty, nothing to commit!");
        response_reference
            .with_property_value(CorePropertyTypeName::DescriptorResetRequired, false)?;
        response_reference.with_property_value(ValidationViolationCount, 0_i64)?;
        response_reference.add_related_holons(SavedHolons, Vec::new())?;
        log_commit_response("Complete", attempted_count, &[], 0, 0);
        return Ok(response_reference);
    }

    let mut performance_metrics = CommitPerformanceMetrics::default();

    // Assessment must finish before any node, SmartLink, or ownership-index write.
    let validation_started_at = performance_timestamp_micros();
    let profile = commit_profiling_enabled();
    if profile {
        info!(
            "[commit-instrumentation] version=822-v3 substrate=declared-demand holon_cache_capacity={} read_detail={}",
            holons_core::core_shared_objects::holon_cache::HolonCache::DEFAULT_CAPACITY,
            if cfg!(feature = "commit-read-inventory") { "enabled" } else { "disabled" }
        );
    }
    let (received_registry, registry_population) = if profile {
        match context.descriptor_registry() {
            Some(registry) => match registry.population() {
                Ok((holon_types, _)) => ("present", holon_types.to_string()),
                Err(_) => ("unavailable", "unavailable".into()),
            },
            None => ("absent", "0".into()),
        }
    } else {
        ("unavailable", "unavailable".into())
    };
    let read_cost_scope = crate::read_cost::Scope::assessment(profile);
    let mut logical_probe = None;
    let mut derivation_probe = None;
    let mut construction_costs = None;
    let mut phase = None;
    let mut phase_start = performance_timestamp_micros();
    let mut reads = crate::persistence_layer::smartlink::relationship_read_metrics();
    let construction_reads = reads;
    let mut node_reads = crate::persistence_layer::holon_storage::exact_node_read_count();
    let construction_node_reads = node_reads;
    let mut preparation_operations: BTreeMap<(&str, &str), (i64, usize, u64, u64, u64, u64)> =
        BTreeMap::new();
    let mut preparation_operation_start = None;
    let mut index_read_start = None;
    let mut inventory_invocations: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    let mut preparation_visit_start = None;
    let mut preparation_types: BTreeMap<String, PreparationTypeMetrics> = BTreeMap::new();
    let mut observe = |event| {
        crate::commit_audit::observe(&event);
        if !profile {
            return;
        }
        match event {
            holons_validation::AssessmentEvent::Phase(next) => {
                let current = crate::persistence_layer::smartlink::relationship_read_metrics();
                let current_nodes =
                    crate::persistence_layer::holon_storage::exact_node_read_count();
                let mut micros = 0;
                record_elapsed_micros(phase_start, &mut micros);
                if let Some(previous) = phase {
                    info!("[commit-assessment] phase={:?} elapsed_us={} elapsed_ms={} backend_calls={} link_queries={} returned_links={} exact_node_reads={}",
                        previous, micros, micros / 1000, current.0 - reads.0, current.1 - reads.1, current.2 - reads.2, current_nodes - node_reads);
                }
                if next == holons_validation::AssessmentPhase::PackageValidation {
                    let mut construction_micros = 0;
                    record_elapsed_micros(validation_started_at, &mut construction_micros);
                    construction_costs = Some((construction_micros, crate::read_cost::snapshot()));
                    info!("[commit-construction] elapsed_us={} backend_calls={} link_queries={} returned_links={} exact_node_reads={}",
                        construction_micros, current.0 - construction_reads.0, current.1 - construction_reads.1, current.2 - construction_reads.2, current_nodes - construction_node_reads);
                }
                if let Some(previous) = phase {
                    emit_assessment_observations(
                        previous,
                        logical_probe.take(),
                        derivation_probe.take(),
                    );
                }
                logical_probe = Some(
                    holons_core::core_shared_objects::read_observations::CacheReadProbe::start(
                        true,
                    ),
                );
                derivation_probe = Some(
                    holons_core::core_shared_objects::read_observations::DerivationProbe::start(
                        true,
                    ),
                );
                reads = current;
                node_reads = current_nodes;
                phase_start = performance_timestamp_micros();
                phase = Some(next);
            }
            holons_validation::AssessmentEvent::PreparationOperation {
                operation,
                role,
                starting,
            } => {
                let current = crate::persistence_layer::smartlink::relationship_read_metrics();
                if cfg!(feature = "commit-read-inventory")
                    && matches!(
                        operation,
                        "NameIndexes" | "DerivedAcquisition" | "FreshEffectiveSchema"
                    )
                {
                    if starting {
                        index_read_start = logical_probe.as_ref().map(|probe| probe.snapshot());
                    } else if let (Some(before), Some(probe)) =
                        (index_read_start.take(), logical_probe.as_ref())
                    {
                        let invocation =
                            inventory_invocations.entry((operation, role)).or_insert(0);
                        *invocation += 1;
                        emit_operation_read_inventory(
                            operation,
                            role,
                            *invocation,
                            before,
                            probe.snapshot(),
                        );
                    }
                }
                if starting {
                    debug_assert!(
                        preparation_operation_start.is_none(),
                        "operation spans must be siblings"
                    );
                    preparation_operation_start = Some((
                        operation,
                        role,
                        performance_timestamp_micros(),
                        current,
                        crate::persistence_layer::holon_storage::exact_node_read_count(),
                    ));
                } else if let Some((active_operation, active_role, started, before, before_nodes)) =
                    preparation_operation_start.take()
                {
                    debug_assert_eq!((active_operation, active_role), (operation, role));
                    let entry = preparation_operations.entry((operation, role)).or_default();
                    record_elapsed_micros(started, &mut entry.0);
                    entry.1 += 1;
                    entry.2 += current.0 - before.0;
                    entry.3 += current.1 - before.1;
                    entry.4 += current.2 - before.2;
                    entry.5 += crate::persistence_layer::holon_storage::exact_node_read_count()
                        - before_nodes;
                }
            }
            holons_validation::AssessmentEvent::PreparationVisitStarted => {
                preparation_visit_start = Some((
                    performance_timestamp_micros(),
                    crate::persistence_layer::smartlink::relationship_read_metrics(),
                    crate::persistence_layer::holon_storage::exact_node_read_count(),
                ));
            }
            holons_validation::AssessmentEvent::PreparationVisitFinished {
                type_name,
                distinct_content,
            } => {
                if let Some((started, before, before_nodes)) = preparation_visit_start.take() {
                    let current = crate::persistence_layer::smartlink::relationship_read_metrics();
                    let entry = preparation_types.entry(type_name).or_default();
                    entry.distinct_content += usize::from(distinct_content);
                    entry.visits += 1;
                    record_elapsed_micros(started, &mut entry.micros);
                    entry.backend_calls += current.0 - before.0;
                    entry.link_queries += current.1 - before.1;
                    entry.returned_links += current.2 - before.2;
                    entry.node_reads +=
                        crate::persistence_layer::holon_storage::exact_node_read_count()
                            - before_nodes;
                }
            }
            holons_validation::AssessmentEvent::Preparation(metrics) => {
                info!("[commit-registry] received={} bypassed={} population={} governor_presence=workload_setup", received_registry, false, registry_population);
                info!("[commit-preparation] package_roots={} subjects={} affected_schemas={} distinct_content={} identity_role_visits={} contract_consumers={} constraint_consumers={} binding_consumers={} requested_schema_products={} constructed_schema_products={}",
                    metrics.package_roots, metrics.subjects, metrics.affected_schemas,
                    metrics.distinct_content, metrics.identity_role_visits, metrics.contract_consumers,
                    metrics.constraint_consumers, metrics.binding_consumers, metrics.requested_schema_products, metrics.constructed_schema_products);
            }
            holons_validation::AssessmentEvent::Coverage(_)
            | holons_validation::AssessmentEvent::DeclaringOwner(_) => {}
            holons_validation::AssessmentEvent::PreparationEdge {
                role,
                edge,
                requests,
                members,
            } => {
                info!(
                    "[commit-preparation-edge] role={} edge={} requests={} members={}",
                    role, edge, requests, members
                );
            }
        }
    };
    let report = holons_validation::validate_commit_candidates_with_profile(
        context,
        &candidates,
        &mut observe,
    );
    // Close the active phase on success, rejection, and operational assessment failure.
    drop(observe);
    let mut final_phase_micros = 0;
    record_elapsed_micros(phase_start, &mut final_phase_micros);
    if let Some(previous) = phase {
        emit_assessment_observations(previous, logical_probe.take(), derivation_probe.take());
    }
    if profile {
        if let Some((operation, role, started, before, before_nodes)) =
            preparation_operation_start.take()
        {
            let mut micros = 0;
            record_elapsed_micros(started, &mut micros);
            let after = crate::persistence_layer::smartlink::relationship_read_metrics();
            info!("[commit-preparation-interrupted] operation={} role={} elapsed_us={} backend_calls={} link_queries={} returned_links={} exact_node_reads={}", operation, role, micros, after.0-before.0, after.1-before.1, after.2-before.2, crate::persistence_layer::holon_storage::exact_node_read_count()-before_nodes);
        }
    }
    drop(read_cost_scope);
    if let Some((wall_us, costs)) = construction_costs {
        for (component, micros) in crate::read_cost::Component::ALL.into_iter().zip(costs) {
            info!(
                "[commit-read-cost] phase=Construction component={} elapsed_us={}",
                component.name(),
                micros
            );
        }
        let accounted: i64 = costs.iter().sum();
        info!(
            "[commit-cost-accounting] construction_us={} accounted_us={} timer_gap_us={}",
            wall_us,
            accounted,
            wall_us - accounted
        );
    }
    if profile {
        if let Some(phase) = phase {
            let current = crate::persistence_layer::smartlink::relationship_read_metrics();
            let micros = final_phase_micros;
            info!("[commit-assessment] phase={:?} elapsed_us={} elapsed_ms={} backend_calls={} link_queries={} returned_links={} exact_node_reads={} assessment_completed={}",
                phase, micros, micros / 1000, current.0 - reads.0, current.1 - reads.1, current.2 - reads.2, crate::persistence_layer::holon_storage::exact_node_read_count() - node_reads, report.is_ok());
        }
    }
    for (
        (operation, role),
        (micros, invocations, backend_calls, link_queries, returned_links, exact_node_reads),
    ) in preparation_operations
    {
        info!("[commit-preparation-operation] operation={} role={} elapsed_us={} invocations={} backend_calls={} link_queries={} returned_links={} exact_node_reads={}",
            operation, role, micros, invocations, backend_calls, link_queries, returned_links, exact_node_reads);
    }
    for (type_name, metrics) in preparation_types {
        info!("[commit-preparation-type] type={} distinct_content={} identity_role_visits={} backend_calls={} link_queries={} returned_links={} exact_node_reads={} elapsed_us={}",
            type_name, metrics.distinct_content, metrics.visits, metrics.backend_calls,
            metrics.link_queries, metrics.returned_links, metrics.node_reads, metrics.micros);
    }
    let report = report?;
    crate::commit_audit::violations(report.violation_count());
    record_elapsed_micros(validation_started_at, &mut performance_metrics.validation_micros);
    response_reference
        .with_property_value(ValidationViolationCount, report.violation_count() as i64)?;
    if !report.is_accepted() {
        let unattached_findings =
            make_finding_holons_best_effort(context, report.unattached_findings()?.into_iter())?;
        let mut rejected_holons = Vec::new();
        for candidate in &candidates {
            if !candidate.validation_findings()?.is_empty() {
                rejected_holons.push(HolonReference::from(candidate));
            }
        }
        let rejected_count = rejected_holons.len();
        // Every completed finding must have either a staged or response carrier.
        ensure_rejected_diagnostics(rejected_count, unattached_findings.len())?;
        response_reference.with_property_value(CommitRequestStatus, "Rejected")?;
        response_reference.add_related_holons(RejectedHolons, rejected_holons)?;
        if !unattached_findings.is_empty() {
            response_reference.add_related_holons(
                CoreRelationshipTypeName::HasValidationFinding,
                unattached_findings,
            )?;
        }
        response_reference.add_related_holons(SavedHolons, Vec::new())?;
        log_commit_response("Rejected", attempted_count, &[], rejected_count, 0);
        return Ok(response_reference);
    }

    // Schema may have been assembled after these relationships. Complete occurrence
    // identity only after the entire workset is valid, and before any persistent write.
    // This preparation is idempotent, including retries after partial persistence.
    for reference in &candidates {
        reference.prepare_relationship_occurrence_ids_for_commit()?;
    }

    // Outcome tallies, kept beyond the Pass 1 scope so the commit response can be summarized at
    // every exit — including the incomplete early return, which is the case most worth seeing.
    let mut saved_ids: Vec<LocalId> = Vec::new();
    let mut key_index_source_ids = key_index_retry_sources(context, staged_references)?;
    let mut failed_count = 0_usize;
    let mut no_action_targets = NoActionTargetAnchors::default();
    let mut descriptor_effects = DescriptorCommitEffects::default();
    let mut publications = CommitPublications::default();

    // === FIRST PASS: Commit Staged Holons ===
    {
        let pass_started_at = performance_timestamp_micros();

        let mut saved_holons: Vec<HolonReference> = Vec::new();
        for staged_reference in &candidates {
            staged_reference.is_accessible(AccessType::Commit)?;

            match commit_holon(staged_reference, context, &mut performance_metrics) {
                Ok(CommitOutcome::Saved { published }) => {
                    let holon_id = staged_reference.holon_id()?;
                    let key = staged_reference.key()?;
                    saved_ids.push(holon_id.local_id().clone());
                    if let Some(metadata) = published {
                        descriptor_effects.record_new_node(metadata.version_id.clone());
                        key_index_source_ids.insert(metadata.version_id.clone());
                        publications.record(metadata);
                    }
                    let saved_reference = match key {
                        Some(key) => HolonReference::smart_with_key(
                            context.space_read_handle(),
                            holon_id,
                            key,
                        ),
                        None => {
                            HolonReference::smart_from_id(context.space_read_handle(), holon_id)
                        }
                    };
                    saved_holons.push(saved_reference);
                }
                Ok(CommitOutcome::NoAction) => {
                    no_action_targets.remember(staged_reference)?;
                }
                Err(error) => {
                    let rc_holon = staged_reference.get_holon_to_commit(context)?;
                    record_staged_error(&rc_holon, error.clone())?;
                    response_reference.with_property_value(CommitRequestStatus, "Incomplete")?;
                    failed_count += 1;
                    warn!("Commit failed for {:?}: {:?}", staged_reference.temporary_id(), error);
                }
            }
        }

        // Attach results to the CommitResponse holon
        response_reference.add_related_holons(SavedHolons, saved_holons)?;
        record_elapsed_micros(pass_started_at, &mut performance_metrics.commit_pass_1_micros);
    }

    // Check if Pass 1 ended with an incomplete status
    if let Some(status_value) = response_reference.property_value(CommitRequestStatus)? {
        let status_string: String = (&status_value).into();
        if status_string == "Incomplete" {
            info!("Commit Pass 1 incomplete — skipping Pass 2.");
            log_commit_response(&status_string, attempted_count, &saved_ids, 0, failed_count);
            return Ok(response_reference);
        }
    }

    // === SECOND PASS: Commit relationships ===
    //
    // Snapshot the committed LocalId + relationship collections under a short-lived read lock,
    // then drop the lock before resolving targets / computing keys / saving smartlinks.
    // This avoids re-entrant locking when a relationship includes a self-edge.
    // This context is deliberately narrower than TransactionContext: it represents only the
    // bounded relationship write set for this commit invocation.
    let _publication_guard = EvolutionaryPublicationGuard {
        registry: context.lineage_registry(),
        roots: holons_core::lineage_resolution::publication_lineages(context, staged_references)?,
    };
    for root in &_publication_guard.roots {
        if let Err(error) = context.lineage_registry().invalidate(root) {
            warn!("Lineage invalidation before topology writes failed: {error}");
        }
    }
    let pass_started_at = performance_timestamp_micros();
    let mut smartlink_write_context = SmartLinkWriteContext::new(&publications);
    let owns_index_space_id = resolve_owns_index_space_id(context, staged_references)?;
    performance_metrics.owns_index_bucket =
        Some((owns_index_space_id.clone(), CoreRelationshipTypeName::Owns.as_relationship_name()));
    let mut key_index_maintenance = KeyIndexMaintenance::default();
    let mut lineage_roots = LineageRoots::new(&publications);
    let mut descriptor_facts = RelationshipDescriptorFacts::default();

    for staged_reference in staged_references {
        let rc_holon = staged_reference.get_holon_to_commit(context)?;

        // 1) Snapshot what we need while holding only a read lock.
        //
        // Candidate derivation already verified that every Nursery entry is staged.
        // Only committed entries have relationship work; other staged states are skipped.
        let snapshot: Option<(RelationshipCommitSource, RelationshipCollectionSnapshot)> = {
            let holon_read = rc_holon.read().map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on staged holon during relationship commit snapshot: {}",
                    e
                ))
            })?;

            match &*holon_read {
                Holon::Staged(staged_holon) => {
                    // Select source anchor before cloning staged relationship work.
                    if let Some(source) = RelationshipCommitSource::from_committed_staged_holon(
                        staged_reference,
                        staged_holon,
                    ) {
                        // Snapshot the commit-eligible relationship collections while cloning only Arcs.
                        let pairs = staged_holon.relationship_collections_for_commit()?;
                        Some((source, pairs))
                    } else {
                        // Only committed holons participate in relationship persistence.
                        None
                    }
                }
                other => {
                    return Err(HolonError::InvalidType(format!(
                        "Relationship commit requires a staged holon after candidate classification: {other:?}"
                    )));
                }
            }
        };

        let Some((relationship_source, relationship_collections)) = snapshot else {
            continue;
        };

        // 2) Commit relationships with NO source-holon lock held.
        //
        // We stop at the first relationship error for a given source holon, record it on the holon,
        // and mark the overall response incomplete. This keeps failure handling bounded and avoids
        // cascading secondary errors.
        let mut first_error: Option<HolonError> = None;

        for (name, holon_collection_rc) in relationship_collections {
            // Empty create/version snapshots need no relationship work. Graph-only
            // removals still need persistence even when the final collection is empty.
            let has_members = {
                let collection = holon_collection_rc.read().map_err(|e| {
                    HolonError::FailedToAcquireLock(format!(
                        "Failed to acquire read lock on relationship collection for {}: {}",
                        name.0 .0, e
                    ))
                })?;
                !collection.get_members().is_empty()
            };
            let has_removals = relationship_source
                .removed_targets
                .get(&name)
                .is_some_and(|targets| !targets.is_empty());
            if !has_members && !has_removals {
                continue;
            }

            // Resolve descriptor metadata before locking the staged collection.
            // `holon_descriptor()` reads `DescribedBy`, which may be the same
            // collection currently being committed.
            let descriptor = match relationship_source.governing_descriptor() {
                Ok(descriptor) => descriptor,
                Err(error) => {
                    first_error = Some(error);
                    break;
                }
            };
            let descriptor_entry = descriptor_facts.for_relationship(descriptor, &name);
            let inverse_name = match relationship_inverse_name(
                &relationship_source,
                &name,
                descriptor_entry,
                &mut performance_metrics,
            ) {
                Ok(inverse_name) => inverse_name,
                Err(error) => {
                    first_error = Some(error);
                    break;
                }
            };

            let holon_collection = holon_collection_rc.read().map_err(|e| {
                HolonError::FailedToAcquireLock(format!(
                    "Failed to acquire read lock on relationship collection for {}: {}",
                    name.0 .0, e
                ))
            })?;

            if let Err(err) = commit_relationship(
                &relationship_source,
                name.clone(),
                inverse_name,
                &holon_collection.snapshot(),
                descriptor_entry,
                &no_action_targets,
                &mut smartlink_write_context,
                &mut descriptor_effects,
                &mut lineage_roots,
                &mut performance_metrics,
            ) {
                first_error = Some(err);
                break;
            }
        }

        if first_error.is_none()
            && key_index_source_ids.contains(relationship_source.source_local_id())
        {
            if let Err(error) = maintain_owns_key_index(
                &relationship_source,
                &owns_index_space_id,
                &mut key_index_maintenance,
                &mut smartlink_write_context,
                &mut lineage_roots,
                &mut performance_metrics,
            ) {
                first_error = Some(error);
            }
        }

        // 3) If anything failed, re-lock only to attach the error and mark the response incomplete.
        if let Some(error) = first_error {
            record_staged_error(&rc_holon, error.clone())?;
            failed_count += 1;
            response_reference.with_property_value(CommitRequestStatus, "Incomplete")?;

            warn!(
                "Attempt to commit relationships failed for {:?}: {:?}",
                staged_reference.temporary_id(),
                error
            );
        }
    }

    commit_audit::pass_2(&performance_metrics);

    #[cfg(feature = "commit-performance-profiling")]
    info!("[commit-relationship-preparation] descriptor_resolutions={} descriptor_resolution_skips={} descriptor_resolution_us={} endpoint_resolutions={} endpoint_resolution_us={}",
        performance_metrics.relationship_descriptor_resolution_count,
        performance_metrics.relationship_descriptor_resolution_skip_count,
        performance_metrics.relationship_descriptor_resolution_micros,
        performance_metrics.endpoint_resolution_count,
        performance_metrics.endpoint_resolution_micros);

    // Pass 2 can downgrade the status, so read it back rather than assuming "Complete".
    record_elapsed_micros(pass_started_at, &mut performance_metrics.commit_pass_2_micros);
    let final_status = match response_reference.property_value(CommitRequestStatus)? {
        Some(status_value) => (&status_value).into(),
        None => "Unknown".to_string(),
    };

    #[cfg(feature = "commit-performance-profiling")]
    info!(
        "[PERF-688] guest_commit: validation_ms={} validation_candidates={} pass_1_ms={} pass_2_ms={} holon_persists={} holon_persist_ms={} inverse_resolutions={} inverse_resolution_skips={} inverse_resolution_ms={} smartlink_attempts={} smartlink_total_ms={} smartlink_expansions={} smartlink_expansion_skips={} smartlink_expansion_ms={} smartlink_expansion_links={} smartlink_action_creates={} smartlink_action_create_ms={} semantic_forward_attempts={} semantic_inverse_attempts={} keyed_owns_index_attempts={} smartlink_inserted={} smartlink_already_present={} owns_key_lookups={} owns_key_lookup_skips={} owns_key_lookup_ms={} owns_key_lookup_links={} lineage_target_materializations={} lineage_target_materialization_skips={} lineage_target_materialization_ms={} exact_historical_get_details_calls={} exact_historical_batch_requests=0 exact_historical_read_ms={} inverse_dedup_expansions={} inverse_dedup_expansion_skips={} inverse_dedup_expansion_ms={} inverse_dedup_candidates={} inverse_dedup_membership_checks={} inverse_dedup_skips={}",
        performance_metrics.validation_micros / 1_000,
        attempted_count,
        performance_metrics.commit_pass_1_micros / 1_000,
        performance_metrics.commit_pass_2_micros / 1_000,
        performance_metrics.holon_persist_count,
        performance_metrics.holon_persist_micros / 1_000,
        performance_metrics.inverse_resolution_count,
        performance_metrics.inverse_resolution_skip_count,
        performance_metrics.inverse_resolution_micros / 1_000,
        performance_metrics.smartlink_persist_count,
        performance_metrics.smartlink_persist_micros / 1_000,
        performance_metrics.smartlink_expansion_count,
        performance_metrics.smartlink_expansion_skip_count,
        performance_metrics.smartlink_expansion_micros / 1_000,
        performance_metrics.smartlink_expansion_links,
        performance_metrics.smartlink_action_create_count,
        performance_metrics.smartlink_action_create_micros / 1_000,
        performance_metrics.semantic_forward_attempt_count,
        performance_metrics.semantic_inverse_attempt_count,
        performance_metrics.keyed_owns_index_attempt_count,
        performance_metrics.smartlink_inserted_count,
        performance_metrics.smartlink_already_present_count,
        performance_metrics.owns_key_lookup_count,
        performance_metrics.owns_key_lookup_skip_count,
        performance_metrics.owns_key_lookup_micros / 1_000,
        performance_metrics.owns_key_lookup_links,
        performance_metrics.lineage_target_materialization_count,
        performance_metrics.lineage_target_materialization_skip_count,
        performance_metrics.lineage_target_materialization_micros / 1_000,
        performance_metrics.exact_historical_read_count,
        performance_metrics.exact_historical_read_micros / 1_000,
        performance_metrics.inverse_dedup_expansion_count,
        performance_metrics.inverse_dedup_expansion_skip_count,
        performance_metrics.inverse_dedup_expansion_micros / 1_000,
        performance_metrics.inverse_dedup_candidate_count,
        performance_metrics.inverse_dedup_membership_check_count,
        performance_metrics.inverse_dedup_skip_count,
    );
    if final_status == "Complete" {
        response_reference.with_property_value(
            CorePropertyTypeName::DescriptorResetRequired,
            descriptor_effects.reset_required(),
        )?;
    }
    log_commit_response(&final_status, attempted_count, &saved_ids, 0, failed_count);

    // Done — return the CommitResponse holon reference
    Ok(response_reference)
}

fn ensure_rejected_diagnostics(
    rejected_count: usize,
    unattached_count: usize,
) -> Result<(), HolonError> {
    if rejected_count == 0 && unattached_count == 0 {
        return Err(HolonError::CommitFailure(
            "Rejected validation report has no client-visible findings".into(),
        ));
    }
    Ok(())
}

/// Logs a bounded, one-line summary of the commit response.
///
/// Emitted at every exit from `commit`, so an incomplete commit is never reported more thinly
/// than a successful one. Only counts and statuses are logged: a commit response can carry
/// user content, and property values have no place in a log.
fn log_commit_response(
    status: &str,
    attempted: i64,
    saved_ids: &[LocalId],
    rejected_count: usize,
    failed_count: usize,
) {
    info!(
        "Commit response: status={} attempted={} saved={} rejected={} failed={}",
        status,
        attempted,
        saved_ids.len(),
        rejected_count,
        failed_count
    );
}

/// Records a persistence failure without changing staged lifecycle or validation outcomes.
///
/// Both persistence passes use this writeback path after releasing their work locks.
fn record_staged_error(rc_holon: &Arc<RwLock<Holon>>, error: HolonError) -> Result<(), HolonError> {
    let mut holon = rc_holon.write().map_err(|lock_error| {
        HolonError::FailedToAcquireLock(format!(
            "Failed to acquire staged holon write lock for commit error writeback: {lock_error}"
        ))
    })?;
    match &mut *holon {
        Holon::Staged(staged_holon) => staged_holon.add_error(error),
        other => Err(HolonError::InvalidType(format!(
            "Commit error writeback requires a staged holon: {other:?}"
        ))),
    }
}

/// Attempts to persist the holon referenced by the given [`StagedReference`].
///
/// This low-level persistence routine determines the holon's current [`StagedState`]
/// and performs the corresponding create or update operation in the DHT. The holon
/// is mutated in place to reflect its new committed state.
///
/// Returns:
/// * `Ok(Saved)` – Holon successfully created or updated.
/// * `Ok(NoAction)` – Holon required no persistence action.
/// * `Err(HolonError)` – Persistence failure or invalid state.
///
/// This function is only invoked from within the guest environment. It is safe and
/// idempotent to call repeatedly for already committed holons. Abandoned holons must
/// have been excluded by candidate classification and are an invalid input here.
fn commit_holon(
    staged_reference: &StagedReference,
    context: &Arc<TransactionContext>,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<CommitOutcome, HolonError> {
    // Resolve the staged holon from the pool
    let rc_holon = staged_reference.get_holon_to_commit(context)?;
    let mut holon_write = rc_holon.write().map_err(|e| {
        HolonError::FailedToAcquireLock(format!(
            "Failed to acquire write lock on staged holon during commit: {}",
            e
        ))
    })?;

    if let Holon::Staged(staged_holon) = &mut *holon_write {
        let staged_state = staged_holon.get_staged_state();
        // This provider supports only unaffiliated lineages. No hypothetical EU
        // association is read or copied. Keep the publication boundary explicit
        // so future schema support must supply the authoritative root fact here.
        use holons_core::lineage_resolution::{
            validate_affiliation_publication, AffiliationPublication,
        };
        let established = holons_core::EuAffiliation::Unaffiliated;
        let publication = match staged_state {
            StagedState::ForCreate => AffiliationPublication::FirstRoot,
            StagedState::ForUpdateNewVersion => AffiliationPublication::Successor(&established),
            _ => AffiliationPublication::PublishedRoot(&established),
        };
        validate_affiliation_publication(publication, None)?;

        match staged_state {
            // === CREATE NEW NODE ============================================================
            StagedState::ForCreate => {
                staged_holon.prepare_full_relationship_commit_scope()?;
                let persist_started_at = performance_timestamp_micros();
                let stored = persist_holon(HolonWriteRequest::PublishRoot {
                    holon_node: staged_holon.into_node_model(),
                })?;
                performance_metrics.holon_persist_count += 1;
                record_elapsed_micros(
                    persist_started_at,
                    &mut performance_metrics.holon_persist_micros,
                );

                if let Err(error) =
                    context.lineage_registry().invalidate(&stored.version_metadata.lineage_root())
                {
                    warn!("Post-publication lineage invalidation failed: {error}");
                }
                staged_holon.to_committed(stored.version_metadata.version_id.clone())?;
                Ok(CommitOutcome::Saved { published: Some(stored.version_metadata) })
            }

            // === GRAPH-ONLY UPDATE ==========================================================
            StagedState::ForUpdateGraphOnly => {
                let source_id = staged_holon.get_versioned_source_id()?;
                staged_holon.prepare_touched_relationship_commit_scope()?;

                staged_holon.to_committed(source_id)?;
                Ok(CommitOutcome::Saved { published: None })
            }

            // === VERSION-PRODUCING UPDATE ==================================================
            StagedState::ForUpdateNewVersion => {
                let predecessor_id = staged_holon.get_versioned_source_id()?;
                staged_holon.prepare_full_relationship_commit_scope()?;
                // Storage decides how a version is written: it resolves the lineage this
                // predecessor belongs to and roots the new version there. The predecessor and
                // lineage root can differ. Immediate-predecessor ordering is not carried by the
                // node; Pass 2 writes the assessed Predecessor edge.
                let persist_started_at = performance_timestamp_micros();
                let stored = persist_holon(HolonWriteRequest::PublishVersion {
                    holon_node: staged_holon.into_node_model(),
                    predecessor_ids: vec![predecessor_id.clone()],
                })?;
                performance_metrics.holon_persist_count += 1;
                record_elapsed_micros(
                    persist_started_at,
                    &mut performance_metrics.holon_persist_micros,
                );

                if let Err(error) =
                    context.lineage_registry().invalidate(&stored.version_metadata.lineage_root())
                {
                    warn!("Post-publication lineage invalidation failed: {error}");
                }
                staged_holon.to_committed(stored.version_metadata.version_id.clone())?;
                Ok(CommitOutcome::Saved { published: Some(stored.version_metadata) })
            }

            // === ABANDONED HOLON ============================================================
            StagedState::Abandoned => Err(HolonError::InvalidState(
                "Abandoned holon reached node persistence after candidate classification".into(),
            )),

            // === ALREADY COMMITTED OR NO-OP ================================================
            StagedState::Committed(_) | StagedState::ForUpdate => Ok(CommitOutcome::NoAction),
        }
    } else {
        Err(HolonError::InvalidParameter(format!(
            "Can only commit staged holons, attempted to commit: {:?}",
            holon_write
        )))
    }
}

/// Persists one declared relationship collection and its resolved inverse.
fn commit_relationship(
    source: &RelationshipCommitSource,
    name: RelationshipName,
    inverse_name: RelationshipName,
    collection: &HolonCollection,
    descriptor_entry: &mut RelationshipDescriptorEntry,
    no_action_targets: &NoActionTargetAnchors,
    smartlink_write_context: &mut SmartLinkWriteContext<'_>,
    descriptor_effects: &mut DescriptorCommitEffects,
    lineage_roots: &mut LineageRoots<'_>,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<(), HolonError> {
    collection.is_accessible(AccessType::Commit)?;

    let bindings =
        relationship_target_bindings(source, &name, descriptor_entry, performance_metrics)?;
    let removals = plan_relationship_removals(
        source,
        &name,
        &inverse_name,
        collection,
        no_action_targets,
        bindings,
        lineage_roots,
        performance_metrics,
    )?;
    for link in removals {
        // Invalidate the shared bucket even on a partially successful deletion
        // sequence. An Incomplete retry re-expands live links and reuses exact deletes.
        smartlink_write_context.invalidate(&link.source_id, &link.relationship_name);
        delete_smartlink(&link.smartlink_id)?;
        performance_metrics.successful_removal_effects += 1;
        descriptor_effects.record_relationship_write(&link.source_id, &link.relationship_name);
        performance_metrics.relationship_write_effects += 1;
    }

    if collection.get_members().is_empty() {
        return Ok(());
    }

    save_smartlinks_for_collection(
        source,
        name.clone(),
        inverse_name,
        collection,
        bindings,
        no_action_targets,
        smartlink_write_context,
        descriptor_effects,
        lineage_roots,
        performance_metrics,
    )?;

    Ok(())
}

struct ResolvedRelationshipTarget {
    target_local_id: LocalId,
    target_key: Option<MapString>,
}

/// Returns the key-index entry established by this committed version.
///
/// A lineage root establishes the set-style `Owns` materialization. A successor
/// establishes an index entry only when its key differs from its predecessor.
fn key_index_entry(
    source: &RelationshipCommitSource,
) -> Result<Option<(MapString, bool)>, HolonError> {
    let Some(key) = source.source_key.clone() else {
        return Ok(None);
    };

    let Some(predecessor) = source.source_reference.predecessor()? else {
        return Ok(Some((key, true)));
    };

    if predecessor.key()? == Some(key.clone()) {
        Ok(None)
    } else {
        Ok(Some((key, false)))
    }
}

/// Resolves the owning space for keyed `Owns` index maintenance.
///
/// Ordinary commits use the persisted local space. Bootstrap is the sole
/// exception: its space becomes local only after Commit succeeds, so the
/// already-committed staged CoreSchemaSpace is used as the anchor source.
fn resolve_owns_index_space_id(
    context: &Arc<TransactionContext>,
    staged_references: &[StagedReference],
) -> Result<LocalId, HolonError> {
    if let Some(space) = context.get_space_holon()? {
        return Ok(holons_core::SmartReference::new_from_id(
            context.space_read_handle(),
            space.holon_id()?,
        )
        .lineage_root_id()?
        .local_id()
        .clone());
    }

    if context.is_bootstrap_provisioning() {
        return staged_references
            .iter()
            .find(|reference| {
                reference.key().ok().flatten().is_some_and(|key| key.0 == "MAP.CoreSchemaSpace")
            })
            .ok_or_else(|| {
                HolonError::InvalidState(
                    "Core Schema bootstrap did not commit MAP.CoreSchemaSpace".to_string(),
                )
            })?
            .holon_id()
            .map(|id| id.local_id().clone());
    }

    Err(HolonError::InvalidState(
        "keyed Owns index maintenance requires a persisted HolonSpace".to_string(),
    ))
}

/// Retained creates and published versions may still need their keyed Owns entry.
/// Graph-only commits reuse their source and never establish a key association.
fn key_index_retry_sources(
    context: &Arc<TransactionContext>,
    references: &[StagedReference],
) -> Result<HashSet<LocalId>, HolonError> {
    let mut sources = HashSet::new();
    for reference in references {
        let rc = reference.get_holon_to_commit(context)?;
        let holon =
            rc.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
        if let Holon::Staged(staged) = &*holon {
            if let StagedState::Committed(id) = staged.staged_state() {
                if staged.versioned_source_id_ref() != Some(id) {
                    sources.insert(id.clone());
                }
            }
        }
    }
    Ok(sources)
}

/// Produces the deterministic occurrence identity of an additional keyed `Owns` index entry.
///
/// The root's ordinary `Owns` materialization remains occurrence-free. Each distinct
/// successor key needs a second physical SmartLink to the same root, so it uses a stable
/// occurrence identity derived solely from that canonical key. Storage remains
/// descriptor-agnostic; this is a coordinator-level indexing decision.
pub(crate) fn owns_key_index_occurrence_id(key: &MapString) -> OccurrenceId {
    let mut hasher = Sha256::new();
    hasher.update(b"map-holons:owns-key-index:v1\0");
    hasher.update(key.0.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    OccurrenceId(bytes)
}

/// Ensures the keyed `Owns` discovery entry for a newly established lineage key.
///
/// This runs after semantic relationship persistence. It intentionally writes only the
/// space-to-root index direction: no inverse relationship is materialized for index metadata.
fn maintain_owns_key_index(
    source: &RelationshipCommitSource,
    space_id: &LocalId,
    maintenance: &mut KeyIndexMaintenance,
    smartlink_write_context: &mut SmartLinkWriteContext<'_>,
    lineage_roots: &mut LineageRoots<'_>,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<(), HolonError> {
    let Some((key, is_lineage_root)) = key_index_entry(source)? else {
        return Ok(());
    };

    let lineage_root = materialize_target_binding(
        source.source_local_id(),
        TargetBinding::Lineage,
        lineage_roots,
        performance_metrics,
    )?;
    if !maintenance.observed_entries.insert((lineage_root.clone(), key.clone())) {
        return Ok(());
    }

    let canonical_key = CanonicalKey::new(key.0.clone())?;
    let owns = CoreRelationshipTypeName::Owns.as_relationship_name();
    let target_id = HolonId::Local(lineage_root);
    let already_indexed = match smartlink_write_context.known_link_with_key(
        space_id,
        &owns,
        &target_id,
        &canonical_key,
    ) {
        Some(present) => {
            performance_metrics.owns_key_lookup_skip_count += 1;
            present
        }
        None => {
            let lookup_started_at = performance_timestamp_micros();
            let existing =
                expand_from_source_by_key(space_id, &owns, KeyMatch::Exact(canonical_key.clone()))?;
            performance_metrics.owns_key_lookup_count += 1;
            performance_metrics.owns_key_lookup_links += existing.len();
            record_elapsed_micros(
                lookup_started_at,
                &mut performance_metrics.owns_key_lookup_micros,
            );
            existing.into_iter().any(|link| link.target_id == target_id)
        }
    };
    if already_indexed {
        return Ok(());
    }

    let keyed_owns = PreparedSmartLink {
        source_id: space_id.clone(),
        target_id,
        relationship_name: owns,
        canonical_key,
        occurrence_id: (!is_lineage_root).then(|| owns_key_index_occurrence_id(&key)),
        relationship_property_values: PropertyMap::new(),
        target_property_cache_candidates: Vec::new(),
    };
    persist_smartlink(
        smartlink_write_context,
        keyed_owns,
        SmartLinkWriteCategory::KeyedOwnsIndex,
        performance_metrics,
    )
}

/// Resolves a physical SmartLink target and measures any exact read needed to find its root.
fn materialize_target_binding(
    target_id: &LocalId,
    binding: TargetBinding,
    lineage_roots: &mut LineageRoots<'_>,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<LocalId, HolonError> {
    lineage_roots.materialize(
        target_id,
        binding,
        &mut performance_metrics.lineage_target_materialization_skip_count,
        |id| {
            let started_at = performance_timestamp_micros();
            let stored = get_holon(id);
            performance_metrics.lineage_target_materialization_count += 1;
            performance_metrics.exact_historical_read_count += 1;
            record_elapsed_micros(
                started_at,
                &mut performance_metrics.lineage_target_materialization_micros,
            );
            record_elapsed_micros(
                started_at,
                &mut performance_metrics.exact_historical_read_micros,
            );
            stored?
                .ok_or_else(|| HolonError::HolonNotFound(id.to_string()))
                .map(|stored| stored.version_metadata.lineage_root().into_local_id())
        },
    )
}

/// Observes descriptor traversal without retaining inputs or changing lookup policy.
fn profile_descriptor_resolution<T>(
    stage: &str,
    source: &HolonReference,
    relationship: &RelationshipName,
    resolve: impl FnOnce() -> Result<T, HolonError>,
) -> Result<T, HolonError> {
    let enabled = commit_profiling_enabled();
    if !enabled {
        return resolve();
    }
    let probe = holons_core::core_shared_objects::read_observations::CacheReadProbe::start(enabled);
    let started = performance_timestamp_micros();
    let before = crate::persistence_layer::smartlink::relationship_read_metrics();
    let before_nodes = crate::persistence_layer::holon_storage::exact_node_read_count();
    let result = resolve();
    let mut micros = 0;
    record_elapsed_micros(started, &mut micros);
    let observations = probe.finish();
    if enabled {
        let after = crate::persistence_layer::smartlink::relationship_read_metrics();
        info!("[commit-descriptor-resolution] stage={} subject={} relationship={} elapsed_us={} backend_calls={} link_queries={} exact_node_reads={} completed={}",
            stage, source.reference_id_string(), relationship, micros,
            after.0 - before.0, after.1 - before.1,
            crate::persistence_layer::holon_storage::exact_node_read_count() - before_nodes,
            result.is_ok());
        for read in observations {
            let source_identity = read
                .source
                .to_canonical_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            info!("[commit-descriptor-cache] stage={} subject={} relationship={} source={} member={} outcome={} requests={}",
                stage, source.reference_id_string(), relationship, source_identity,
                read.relationship.map(|name| name.to_string()).unwrap_or_else(|| "Node".into()),
                read.outcome, read.requests);
        }
    }
    result
}

fn relationship_inverse_name(
    source: &RelationshipCommitSource,
    name: &RelationshipName,
    descriptor_entry: &mut RelationshipDescriptorEntry,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<RelationshipName, HolonError> {
    if let Some(inverse_name) = &descriptor_entry.inverse_name {
        performance_metrics.inverse_resolution_skip_count += 1;
        return Ok(inverse_name.clone());
    }
    let started_at = performance_timestamp_micros();
    let inverse_name =
        profile_descriptor_resolution("InverseName", &source.source_reference, name, || {
            source.inverse_name(name)
        })?;
    performance_metrics.inverse_resolution_count += 1;
    record_elapsed_micros(started_at, &mut performance_metrics.inverse_resolution_micros);
    descriptor_entry.inverse_name = Some(inverse_name.clone());
    Ok(inverse_name)
}

/// Resolves the declared endpoint bindings shared by membership additions and removals.
fn relationship_target_bindings(
    source: &RelationshipCommitSource,
    name: &RelationshipName,
    descriptor_entry: &mut RelationshipDescriptorEntry,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<(TargetBinding, TargetBinding), HolonError> {
    if let Some(bindings) = descriptor_entry.bindings {
        performance_metrics.relationship_descriptor_resolution_skip_count += 1;
        return Ok(bindings);
    }
    let descriptor_started_at = performance_timestamp_micros();
    let bindings =
        profile_descriptor_resolution("TargetBindings", &source.source_reference, name, || {
            let relationship = source.declared_relationship(name)?;
            Ok((relationship.target_binding()?, relationship.required_inverse()?.target_binding()?))
        })?;
    performance_metrics.relationship_descriptor_resolution_count += 1;
    record_elapsed_micros(
        descriptor_started_at,
        &mut performance_metrics.relationship_descriptor_resolution_micros,
    );
    descriptor_entry.bindings = Some(bindings);
    Ok(bindings)
}

/// Collects the visible version graph without choosing a head. Historical versions
/// can still justify a shared lineage-bound inverse, even after a successor exists.
fn relationship_source_versions(root: &LocalId) -> Result<Vec<LocalId>, HolonError> {
    let mut pending = vec![root.clone()];
    let mut visited = HashSet::new();
    let mut versions = Vec::new();
    while let Some(version) = pending.pop() {
        if !visited.insert(version.clone()) {
            continue;
        }
        let stored =
            get_holon(&version)?.ok_or_else(|| HolonError::HolonNotFound(version.to_string()))?;
        if stored.version_metadata.lineage_root().as_local_id() != root {
            return Err(HolonError::InvalidState(
                "Relationship inverse support crosses holon lineages".into(),
            ));
        }
        for link in expand_from_source(
            &version,
            &CoreRelationshipTypeName::Successor.as_relationship_name(),
        )? {
            let HolonId::Local(successor) = link.target_id else {
                return Err(HolonError::InvalidHolonReference(
                    "Successor membership must have a local target".into(),
                ));
            };
            pending.push(successor);
        }
        versions.push(version);
    }
    Ok(versions)
}

/// Plans exact physical deletions from graph-only mutation deltas. The final
/// collection guards conservative/repeated deltas and lineage-equivalent targets.
/// All endpoints and inverse support are resolved before this collection writes.
fn plan_relationship_removals(
    source: &RelationshipCommitSource,
    name: &RelationshipName,
    inverse_name: &RelationshipName,
    collection: &HolonCollection,
    no_action_targets: &NoActionTargetAnchors,
    (forward_binding, inverse_binding): (TargetBinding, TargetBinding),
    lineage_roots: &mut LineageRoots<'_>,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<Vec<SmartLink>, HolonError> {
    let Some(removed) = source.removed_targets.get(name).filter(|targets| !targets.is_empty())
    else {
        return Ok(Vec::new());
    };
    let mut retained = HashSet::new();
    for (index, target) in collection.get_members().iter().enumerate() {
        let id = require_local_target(name, index, no_action_targets.resolve(target)?)?;
        retained.insert(materialize_target_binding(
            &id,
            forward_binding,
            lineage_roots,
            performance_metrics,
        )?);
    }
    let inverse_target = materialize_target_binding(
        source.source_local_id(),
        inverse_binding,
        lineage_roots,
        performance_metrics,
    )?;
    let source_versions = if inverse_binding == TargetBinding::Lineage {
        relationship_source_versions(&inverse_target)?
    } else {
        Vec::new()
    };
    let existing = expand_from_source(source.source_local_id(), name)?;
    let mut deletions = Vec::new();
    let mut seen_targets = HashSet::new();
    for (index, target) in removed.iter().enumerate() {
        let target = require_local_target(name, index, target.clone())?;
        let physical_target = materialize_target_binding(
            &target,
            forward_binding,
            lineage_roots,
            performance_metrics,
        )?;
        if retained.contains(&physical_target) || !seen_targets.insert(physical_target.clone()) {
            continue;
        }
        deletions.extend(
            existing
                .iter()
                .filter(|link| link.target_id == HolonId::Local(physical_target.clone()))
                .cloned(),
        );

        // Several source versions may share one inverse target (their lineage).
        // Removing one version's forward membership must not retract that shared inverse.
        let mut supported = false;
        for version in &source_versions {
            if version != source.source_local_id()
                && expand_from_source(version, name)?
                    .iter()
                    .any(|link| link.target_id == HolonId::Local(physical_target.clone()))
            {
                supported = true;
                break;
            }
        }
        if supported {
            continue;
        }
        // A lineage-bound forward can have been authored against any exact target
        // version. Inspect that lineage's inverse buckets rather than guessing its head.
        let inverse_sources = if forward_binding == TargetBinding::Lineage {
            relationship_source_versions(&physical_target)?
        } else {
            vec![target]
        };
        for inverse_source in inverse_sources {
            deletions.extend(
                expand_from_source(&inverse_source, inverse_name)?
                    .into_iter()
                    .filter(|link| link.target_id == HolonId::Local(inverse_target.clone())),
            );
        }
    }
    let mut seen_links = HashSet::new();
    deletions.retain(|link| seen_links.insert(link.smartlink_id.clone()));
    Ok(deletions)
}

/// Creates local forward and inverse SmartLinks for each member in `collection`.
///
/// Current behavior is fail-fast at the collection level: if any member cannot
/// resolve a persisted target identity or key metadata, this function returns that
/// error immediately and no later members in the same collection are processed.
/// Accepted NoAction targets resolve through this invocation's saved source anchors.
/// In practice, an abandoned staged target can therefore prevent otherwise
/// valid sibling links in the same relationship collection from being
/// persisted during this commit pass.
///
/// This guarantees local inverse materialization only. Cross-space inverse
/// propagation is outside this function's responsibility and belongs at the
/// outbound-proxy boundary represented by `cache_request_router.rs`.
fn save_smartlinks_for_collection(
    source: &RelationshipCommitSource,
    name: RelationshipName,
    inverse_name: RelationshipName,
    collection: &HolonCollection,
    (forward_binding, inverse_binding): (TargetBinding, TargetBinding),
    no_action_targets: &NoActionTargetAnchors,
    smartlink_write_context: &mut SmartLinkWriteContext<'_>,
    descriptor_effects: &mut DescriptorCommitEffects,
    lineage_roots: &mut LineageRoots<'_>,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<(), HolonError> {
    let source_id = source.source_local_id();

    let members = collection.get_members();

    // Resolve targets first so schema and endpoint errors are reported before
    // any SmartLink write for this relationship collection.
    let endpoints_started_at = performance_timestamp_micros();
    let mut resolved_targets = Vec::with_capacity(members.len());
    for (target_index, holon_reference) in members.iter().enumerate() {
        let target_id = match no_action_targets.resolve(holon_reference) {
            Ok(id) => id,
            Err(err) => {
                warn!(
                    "Failed to get holon_id for relationship {:?} at index {}: {:?}",
                    name.0 .0, target_index, err
                );
                return Err(err);
            }
        };
        let target_local_id = require_local_target(&name, target_index, target_id)?;

        let key_option = match holon_reference.key() {
            Ok(k) => k,
            Err(err) => {
                error!(
                    "Error getting key for relationship {:?} at index {}: {:?}",
                    name.0 .0, target_index, err
                );
                return Err(err);
            }
        };

        resolved_targets
            .push(ResolvedRelationshipTarget { target_local_id, target_key: key_option });
    }

    performance_metrics.endpoint_resolution_count += resolved_targets.len();
    record_elapsed_micros(
        endpoints_started_at,
        &mut performance_metrics.endpoint_resolution_micros,
    );
    let inverse_canonical_key = canonical_key_from_optional_key(source.source_key.clone())?;

    for resolved_target in resolved_targets.iter() {
        // Persist both directions from one resolved endpoint pair so the forward
        // and inverse SmartLinks stay anchored to the same committed source.
        //
        // Both directions pass `occurrence_id: None` because commit processing only
        // emits set-style links today. That is a coordinator choice, not a storage
        // limitation: storage persists supplied occurrences as distinct identities
        // (Storage SL3). Assigning and pairing them is deferred coordinator work.
        let forward_target_id = materialize_target_binding(
            &resolved_target.target_local_id,
            forward_binding,
            lineage_roots,
            performance_metrics,
        )?;
        let forward_smartlink = PreparedSmartLink {
            source_id: source_id.clone(),
            target_id: HolonId::Local(forward_target_id),
            relationship_name: name.clone(),
            canonical_key: canonical_key_from_optional_key(resolved_target.target_key.clone())?,
            occurrence_id: None,
            relationship_property_values: PropertyMap::new(),
            target_property_cache_candidates: Vec::new(),
        };

        descriptor_effects.record_relationship_write(&forward_smartlink.source_id, &name);
        performance_metrics.relationship_write_effects += 1;
        persist_smartlink(
            smartlink_write_context,
            forward_smartlink,
            SmartLinkWriteCategory::SemanticForward,
            performance_metrics,
        )?;

        // Resolve the inverse target after the forward write so a lookup failure preserves that link.
        let inverse_target_id = HolonId::Local(materialize_target_binding(
            source_id,
            inverse_binding,
            lineage_roots,
            performance_metrics,
        )?);
        // A version-bound forward relationship can map to one lineage-bound inverse
        // membership. The physical inverse must therefore be deduplicated by its normalized
        // `(source, relationship, lineage-root)` identity, including when a successor changes its key.
        if inverse_binding == TargetBinding::Lineage {
            let inverse_source_id = &resolved_target.target_local_id;
            let (present, access) = smartlink_write_context.contains_occurrence_free_member(
                inverse_source_id,
                &inverse_name,
                &inverse_target_id,
                || {
                    let started_at = performance_timestamp_micros();
                    let links = expand_from_source(inverse_source_id, &inverse_name)?;
                    performance_metrics.inverse_dedup_candidate_count += links.len();
                    record_elapsed_micros(
                        started_at,
                        &mut performance_metrics.inverse_dedup_expansion_micros,
                    );
                    Ok(links)
                },
            )?;
            match access {
                BucketAccess::Expanded { .. } => {
                    performance_metrics.inverse_dedup_expansion_count += 1;
                    performance_metrics.record_owns_bucket_load(inverse_source_id, &inverse_name);
                }
                BucketAccess::SkippedFirstExpansion => {
                    performance_metrics.inverse_dedup_expansion_skip_count += 1;
                }
                BucketAccess::Reused => {}
            }
            performance_metrics.inverse_dedup_membership_check_count += 1;
            if present {
                performance_metrics.inverse_dedup_skip_count += 1;
                continue;
            }
        }
        let inverse_smartlink = PreparedSmartLink {
            source_id: resolved_target.target_local_id.clone(),
            target_id: inverse_target_id,
            relationship_name: inverse_name.clone(),
            canonical_key: inverse_canonical_key.clone(),
            occurrence_id: None,
            relationship_property_values: PropertyMap::new(),
            target_property_cache_candidates: Vec::new(),
        };

        descriptor_effects.record_relationship_write(&inverse_smartlink.source_id, &inverse_name);
        performance_metrics.relationship_write_effects += 1;
        persist_smartlink(
            smartlink_write_context,
            inverse_smartlink,
            SmartLinkWriteCategory::SemanticInverse,
            performance_metrics,
        )?;
    }

    Ok(())
}

/// Persists one SmartLink through the storage API and applies commit's outcome policy.
///
/// `Inserted` and `AlreadyPresent` are both success: the requested link is live either
/// way, and commit needs no identity back from it. A `Conflict` is an error: a live link
/// already shares this insertion identity but differs in canonical key or authoritative
/// relationship properties, so the requested SmartLink was *not* persisted. Pass 2 turns
/// that error into an `Incomplete` commit response rather than a failed commit — the
/// holon itself is already persisted by then. Reporting success instead would claim a
/// relationship was committed when it was not.
///
/// This is deliberately defensive, and the window is narrow. Staging hydrates a holon's
/// persisted relationships, and `add_related_holons` treats an entry whose reference
/// identity already exists as an idempotent no-op, so a link that is live *before*
/// staging never reaches this function at all. A conflict therefore requires the
/// colliding link to appear between staging and commit — a concurrent writer, or a
/// legacy DHT row surfacing under the old dedup, which matched only exact tag bytes.
///
/// Note that no write happens either way: `put_smartlink` declines before authoring. The
/// entire observable effect of this arm is the reported outcome, which is why
/// `commit_conflict_tests.rs` asserts the response status rather than the DHT state.
fn persist_smartlink(
    smartlink_write_context: &mut SmartLinkWriteContext<'_>,
    prepared: PreparedSmartLink,
    category: SmartLinkWriteCategory,
    performance_metrics: &mut CommitPerformanceMetrics,
) -> Result<(), HolonError> {
    let source_id = prepared.source_id.clone();
    let target_id = prepared.target_id.clone();
    let relationship_name = prepared.relationship_name.clone();

    let started_at = performance_timestamp_micros();
    let result = put_smartlink_cached(smartlink_write_context, prepared);
    performance_metrics.smartlink_persist_count += 1;
    record_elapsed_micros(started_at, &mut performance_metrics.smartlink_persist_micros);
    match category {
        SmartLinkWriteCategory::SemanticForward => {
            performance_metrics.semantic_forward_attempt_count += 1;
        }
        SmartLinkWriteCategory::SemanticInverse => {
            performance_metrics.semantic_inverse_attempt_count += 1;
        }
        SmartLinkWriteCategory::KeyedOwnsIndex => {
            performance_metrics.keyed_owns_index_attempt_count += 1
        }
    }

    let result = result?;
    match result.bucket_access {
        BucketAccess::Expanded { identity_count } => {
            performance_metrics.smartlink_expansion_count += 1;
            performance_metrics.record_owns_bucket_load(&source_id, &relationship_name);
            performance_metrics.smartlink_expansion_micros +=
                result.expansion_micros.unwrap_or_default();
            performance_metrics.smartlink_expansion_links += identity_count;
        }
        BucketAccess::SkippedFirstExpansion => {
            performance_metrics.smartlink_expansion_skip_count += 1;
        }
        BucketAccess::Reused => {}
    }
    if let Some(action_create_micros) = result.action_create_micros {
        performance_metrics.smartlink_action_create_count += 1;
        performance_metrics.smartlink_action_create_micros += action_create_micros;
    }

    match result.outcome {
        PutSmartLinkOutcome::Inserted(_) => {
            performance_metrics.smartlink_inserted_count += 1;
            Ok(())
        }
        PutSmartLinkOutcome::AlreadyPresent(_) => {
            performance_metrics.smartlink_already_present_count += 1;
            Ok(())
        }
        PutSmartLinkOutcome::Conflict(existing) => Err(HolonError::CommitFailure(format!(
            "SmartLink conflict: a live link {existing:?} already shares the insertion identity \
             (source={source_id:?}, target={target_id:?}, relationship={relationship_name:?}) \
             but differs in canonical key or relationship properties; requested link not persisted"
        ))),
    }
}

/// Requires relationship targets to be local before SmartLink persistence.
///
/// Issue 442 guarantees local inverse SmartLink materialization only. External
/// targets require multi-space resolution and cross-space inverse propagation at
/// the outbound-proxy seam in `cache_request_router.rs`, which is not implemented.
fn require_local_target(
    relationship_name: &RelationshipName,
    target_index: usize,
    target_id: HolonId,
) -> Result<LocalId, HolonError> {
    match target_id {
        HolonId::Local(local_id) => Ok(local_id),
        HolonId::External(external_id) => Err(HolonError::NotImplemented(format!(
            "Multi-space relationship persistence is not implemented for relationship {:?} \
             target index {} ({})",
            relationship_name.0 .0, target_index, external_id
        ))),
    }
}

fn canonical_key_from_optional_key(key: Option<MapString>) -> Result<CanonicalKey, HolonError> {
    CanonicalKey::new(key.map_or_else(String::new, |value| value.0))
}

/// Attribute logical reads to one preparation operation invocation in diagnostic builds only.
fn emit_operation_read_inventory(
    operation: &str,
    role: &str,
    invocation: usize,
    before: Vec<holons_core::core_shared_objects::read_observations::CacheReadObservation>,
    after: Vec<holons_core::core_shared_objects::read_observations::CacheReadObservation>,
) {
    let before: std::collections::HashMap<_, _> = before
        .into_iter()
        .map(|read| ((read.source, read.relationship, read.outcome), read.requests))
        .collect();
    for read in after {
        let requests = read.requests
            - before
                .get(&(read.source.clone(), read.relationship.clone(), read.outcome))
                .copied()
                .unwrap_or(0);
        if requests == 0 {
            continue;
        }
        let source = read
            .source
            .to_canonical_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        info!("[commit-operation-read] operation={} role={} invocation={} source={} relationship={} outcome={} requests={}", operation, role, invocation, source, read.relationship.map(|name| name.to_string()).unwrap_or_else(|| "Node".into()), read.outcome, requests);
    }
}

/// Emit one closed phase's evidence before another probe (including Pass 2) can start.
fn emit_assessment_observations(
    phase: holons_validation::AssessmentPhase,
    reads: Option<holons_core::core_shared_objects::read_observations::CacheReadProbe>,
    derivations: Option<holons_core::core_shared_objects::read_observations::DerivationProbe>,
) {
    if let Some(probe) = reads {
        let observations = probe.finish();
        let summary = holons_core::core_shared_objects::read_observations::CacheReadSummary::from_observations(&observations);
        info!("[commit-logical-reads] phase={:?} requests={} distinct_memberships={} membership_requests={} content_requests={} hits={} misses={}", phase, summary.requests, summary.distinct_memberships, summary.membership_requests, summary.content_requests, summary.hits, summary.misses);
        if cfg!(feature = "commit-read-inventory") {
            for read in observations {
                let source = read
                    .source
                    .to_canonical_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                info!(
                "[commit-logical-read] phase={:?} source={} relationship={} outcome={} requests={}",
                phase,
                source,
                read.relationship.map(|name| name.to_string()).unwrap_or_else(|| "Node".into()),
                read.outcome,
                read.requests
            );
            }
        }
    }
    if let Some(probe) = derivations {
        let counts = probe.finish().0;
        // Graph-only overlap classification runs during prepared-product construction.
        if phase == holons_validation::AssessmentPhase::PreparedProducts {
            info!("[commit-graph-only] phase={:?} overlap_buckets={} binding_interpretations={} target_identities={} target_keys={}", phase, counts.get("graph_overlap_buckets").copied().unwrap_or(0), counts.get("graph_binding_interpretations").copied().unwrap_or(0), counts.get("graph_target_identities").copied().unwrap_or(0), counts.get("graph_target_keys").copied().unwrap_or(0));
        }

        info!("[commit-derivation] phase={:?} schema_resolution_requests={} schema_builder_attempts={} schema_builder_successes={} saved_restoration_attempts={} saved_restoration_successes={} contract_contribution_resolutions={} constraint_contribution_resolutions={} structural_diagnoses={} role_walks={} registry_lookups={} frozen_product_reuses={} registry_hits={} name_index_builds={} derived_registry_lookups={} derived_registry_hits={} derived_builder_attempts={} derived_builder_successes={} derived_projection_attempts={} derived_projection_successes={}",
            phase, counts.get("schema_resolution_requests").copied().unwrap_or(0), counts.get("schema_builder_attempts").copied().unwrap_or(0), counts.get("schema_builder_successes").copied().unwrap_or(0), counts.get("saved_restoration_attempts").copied().unwrap_or(0), counts.get("saved_restoration_successes").copied().unwrap_or(0), counts.get("contract_contribution_resolutions").copied().unwrap_or(0), counts.get("constraint_contribution_resolutions").copied().unwrap_or(0), counts.get("structural_diagnoses").copied().unwrap_or(0), counts.get("role_walks").copied().unwrap_or(0), counts.get("registry_lookups").copied().unwrap_or(0), counts.get("frozen_product_reuses").copied().unwrap_or(0), counts.get("registry_hits").copied().unwrap_or(0), counts.get("name_index_builds").copied().unwrap_or(0), counts.get("derived_registry_lookups").copied().unwrap_or(0), counts.get("derived_registry_hits").copied().unwrap_or(0), counts.get("derived_builder_attempts").copied().unwrap_or(0), counts.get("derived_builder_successes").copied().unwrap_or(0), counts.get("derived_projection_attempts").copied().unwrap_or(0), counts.get("derived_projection_successes").copied().unwrap_or(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base_types::MapEnumValue;
    use holons_core::core_shared_objects::holon::ValidationState;

    #[test]
    fn sources_sharing_a_descriptor_resolve_relationship_facts_once() -> Result<(), HolonError> {
        use holons_core::core_shared_objects::{
            space_manager::HolonSpaceManager, ServiceRoutingPolicy,
        };
        let space = HolonSpaceManager::new_with_managers(
            None,
            Arc::new(super::super::guest_holon_service::GuestHolonService::new()),
            None,
            ServiceRoutingPolicy::BlockExternal,
        );
        let context = space.get_transaction_manager().open_public_transaction(space.clone())?;
        // This construction graph deliberately has no Descriptor Runtime result schema.
        let node = |key: &str, name: &str| -> Result<HolonReference, HolonError> {
            let mut reference = context.mutation().new_holon(Some(key.into()))?;
            reference.with_property_value("TypeName", name)?;
            Ok(context.mutation().stage_new_holon(reference)?.into())
        };
        let declared_type =
            node("DeclaredRelationshipType.RelationshipType", "DeclaredRelationshipType")?;
        let inverse_type =
            node("InverseRelationshipType.RelationshipType", "InverseRelationshipType")?;
        let descriptor = |key: &str, inverse_name: &str| -> Result<HolonReference, HolonError> {
            let mut inverse = node(inverse_name, inverse_name)?;
            inverse.with_property_value(
                CorePropertyTypeName::TargetBinding,
                MapEnumValue("Lineage".into()),
            )?;
            inverse.add_related_holons(
                CoreRelationshipTypeName::Extends,
                vec![inverse_type.clone()],
            )?;
            let mut forward = node(&format!("Forward.{key}"), "Forward")?;
            forward.with_property_value(
                CorePropertyTypeName::TargetBinding,
                MapEnumValue("Version".into()),
            )?;
            forward.add_related_holons(
                CoreRelationshipTypeName::Extends,
                vec![declared_type.clone()],
            )?;
            forward.add_related_holons(CoreRelationshipTypeName::HasInverse, vec![inverse])?;
            let mut descriptor = node(key, "SourceType")?;
            descriptor.add_related_holons(
                CoreRelationshipTypeName::InstanceRelationships,
                vec![forward],
            )?;
            Ok(descriptor)
        };
        let shared = descriptor("SourceType", "Reverse")?;
        let distinct = descriptor("OtherSourceType", "OtherReverse")?;
        let source = |id: u8, key: &str, descriptor: HolonReference| -> Result<_, HolonError> {
            let mut reference = node(key, "Subject")?;
            reference
                .add_related_holons(CoreRelationshipTypeName::DescribedBy, vec![descriptor])?;
            Ok(RelationshipCommitSource {
                source_local_id: LocalId(vec![id]),
                source_key: None,
                source_reference: reference,
                governing_descriptor: std::sync::OnceLock::new(),
                schema: std::sync::OnceLock::new(),
                removed_targets: Default::default(),
            })
        };
        let first = source(1, "first", shared.clone())?;
        let second = source(2, "second", shared)?;
        let third = source(3, "third", distinct)?;

        let mut facts = RelationshipDescriptorFacts::default();
        let mut metrics = CommitPerformanceMetrics::default();
        let name = RelationshipName("Forward".into());
        let first_entry = facts.for_relationship(first.governing_descriptor()?, &name);
        assert_eq!(
            relationship_inverse_name(&first, &name, first_entry, &mut metrics)?,
            RelationshipName("Reverse".into())
        );
        assert!(first_entry.bindings.is_none());
        let projection = first.schema.get().unwrap().as_ref().unwrap();
        let expected_bindings = (TargetBinding::Version, TargetBinding::Lineage);
        assert_eq!(
            relationship_target_bindings(&first, &name, first_entry, &mut metrics)?,
            expected_bindings
        );
        assert!(std::ptr::eq(projection, first.schema.get().unwrap().as_ref().unwrap()));

        let second_entry = facts.for_relationship(second.governing_descriptor()?, &name);
        assert_eq!(
            relationship_inverse_name(&second, &name, second_entry, &mut metrics)?,
            RelationshipName("Reverse".into())
        );
        assert_eq!(
            relationship_target_bindings(&second, &name, second_entry, &mut metrics)?,
            expected_bindings
        );
        assert!(second.schema.get().is_none());
        assert_eq!(metrics.inverse_resolution_count, 1);
        assert_eq!(metrics.relationship_descriptor_resolution_count, 1);
        assert_eq!(metrics.inverse_resolution_skip_count, 1);
        assert_eq!(metrics.relationship_descriptor_resolution_skip_count, 1);

        let third_entry = facts.for_relationship(third.governing_descriptor()?, &name);
        assert_eq!(
            relationship_inverse_name(&third, &name, third_entry, &mut metrics)?,
            RelationshipName("OtherReverse".into())
        );
        assert_eq!(
            relationship_target_bindings(&third, &name, third_entry, &mut metrics)?,
            expected_bindings
        );
        assert_eq!(metrics.inverse_resolution_count, 2);
        assert_eq!(metrics.relationship_descriptor_resolution_count, 2);
        Ok(())
    }

    #[test]
    fn committed_graph_only_retry_requests_no_key_index_lookup() -> Result<(), HolonError> {
        use holons_core::core_shared_objects::{
            space_manager::HolonSpaceManager, ServiceRoutingPolicy,
        };
        let space = HolonSpaceManager::new_with_managers(
            None,
            Arc::new(super::super::guest_holon_service::GuestHolonService::new()),
            None,
            ServiceRoutingPolicy::BlockExternal,
        );
        let context = space.get_transaction_manager().open_public_transaction(space.clone())?;
        let mut references = Vec::new();
        for (key, source, committed) in [
            ("graph", Some(LocalId(vec![1])), LocalId(vec![1])),
            ("version", Some(LocalId(vec![1])), LocalId(vec![2])),
            ("root", None, LocalId(vec![3])),
        ] {
            let input = context.mutation().new_holon(Some(key.into()))?;
            let reference = context.mutation().stage_new_holon(input)?;
            let rc = reference.get_holon_to_commit(&context)?;
            let mut holon = rc.write().unwrap();
            let model = holon.holon_clone_model();
            let mut staged = if let Some(source) = source {
                StagedHolon::new_for_update_from_clone_model(model, source)?
            } else {
                StagedHolon::new_from_clone_model(model)?
            };
            if staged.versioned_source_id_ref() == Some(&committed) {
                staged.note_relationship_mutation(false)?;
                staged.prepare_touched_relationship_commit_scope()?;
            } else if staged.versioned_source_id_ref().is_some() {
                staged.note_property_mutation()?;
                staged.prepare_full_relationship_commit_scope()?;
            }
            staged.to_committed(committed)?;
            *holon = Holon::Staged(staged);
            references.push(reference);
        }
        let before = crate::persistence_layer::smartlink::relationship_read_metrics();
        assert!(key_index_retry_sources(&context, &references[..1])?.is_empty());
        assert_eq!(
            key_index_retry_sources(&context, &references)?,
            HashSet::from([LocalId(vec![2]), LocalId(vec![3])])
        );
        assert_eq!(crate::persistence_layer::smartlink::relationship_read_metrics(), before);
        Ok(())
    }

    #[test]
    fn accepted_no_action_targets_resolve_without_changing_their_lifecycle(
    ) -> Result<(), HolonError> {
        use holons_core::core_shared_objects::{
            space_manager::HolonSpaceManager, ServiceRoutingPolicy,
        };

        let space = HolonSpaceManager::new_with_managers(
            None,
            Arc::new(super::super::guest_holon_service::GuestHolonService::new()),
            None,
            ServiceRoutingPolicy::BlockExternal,
        );
        let context = space.get_transaction_manager().open_public_transaction(space.clone())?;
        let transient = context.mutation().new_holon(Some("unchanged-target".into()))?;
        let target = context.mutation().stage_new_holon(transient)?;
        let rc_holon = target.get_holon_to_commit(&context)?;
        {
            let mut holon = rc_holon.write().unwrap();
            let model = holon.holon_clone_model();
            *holon = Holon::Staged(StagedHolon::new_for_update_from_clone_model(
                model,
                LocalId(vec![1]),
            )?);
        }
        let reference = HolonReference::from(&target);
        let mut anchors = NoActionTargetAnchors::default();
        assert!(matches!(anchors.resolve(&reference), Err(HolonError::NotImplemented(_))));
        anchors.remember(&target)?;
        assert_eq!(anchors.resolve(&reference)?, HolonId::Local(LocalId(vec![1])));
        assert!(target.is_in_state(&context, StagedState::ForUpdate)?);
        assert!(matches!(target.holon_id(), Err(HolonError::NotImplemented(_))));

        let transient = context.mutation().new_holon(Some("uncommitted-create".into()))?;
        let created = context.mutation().stage_new_holon(transient)?;
        assert!(matches!(
            anchors.resolve(&created.clone().into()),
            Err(HolonError::NotImplemented(_))
        ));
        assert!(anchors.remember(&created).is_err());

        let mut holon = rc_holon.write().unwrap();
        let Holon::Staged(staged) = &mut *holon else { unreachable!() };
        staged.to_committed(LocalId(vec![2]))?;
        drop(holon);
        assert_eq!(anchors.resolve(&reference)?, HolonId::Local(LocalId(vec![2])));
        Ok(())
    }

    #[test]
    fn persistence_error_writeback_preserves_lifecycle_and_validation() -> Result<(), HolonError> {
        for committed in [false, true] {
            let mut staged = StagedHolon::new_for_create();
            staged.replace_validation_outcome(ValidationState::Validated, Vec::new())?;
            staged.add_error(HolonError::CommitFailure("earlier attempt".into()))?;
            // Pass 1 failures leave the source live; Pass 2 failures retain its committed id.
            if committed {
                staged.to_committed(LocalId(vec![1]))?;
            }
            let original_state = staged.get_staged_state();
            let rc_holon = Arc::new(RwLock::new(Holon::Staged(staged)));
            record_staged_error(&rc_holon, HolonError::CommitFailure("current attempt".into()))?;

            let holon = rc_holon.read().expect("test staged holon lock");
            let Holon::Staged(staged) = &*holon else {
                unreachable!("error writeback must preserve the staged holon");
            };
            assert_eq!(staged.get_staged_state(), original_state);
            assert_eq!(staged.validation_state(), &ValidationState::Validated);
            assert!(staged.validation_findings().is_empty());
            assert_eq!(
                staged.errors(),
                &[
                    HolonError::CommitFailure("earlier attempt".into()),
                    HolonError::CommitFailure("current attempt".into()),
                ]
            );
        }
        Ok(())
    }

    #[test]
    fn owns_key_index_occurrence_is_stable_per_key_and_distinct_between_keys() {
        let alpha = MapString("lineage.alpha".to_string());
        let beta = MapString("lineage.beta".to_string());

        assert_eq!(owns_key_index_occurrence_id(&alpha), owns_key_index_occurrence_id(&alpha));
        assert_ne!(owns_key_index_occurrence_id(&alpha), owns_key_index_occurrence_id(&beta));
    }

    #[test]
    fn rejected_response_requires_at_least_one_diagnostic_carrier() {
        assert!(matches!(ensure_rejected_diagnostics(0, 0), Err(HolonError::CommitFailure(_))));
        assert!(ensure_rejected_diagnostics(1, 0).is_ok());
        assert!(ensure_rejected_diagnostics(0, 1).is_ok());
    }
}
