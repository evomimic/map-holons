//! Opt-in request diagnostics for Commit validation and persistence.
use crate::guest_shared_objects::commit_functions::CommitPerformanceMetrics;

#[cfg(feature = "commit-audit")]
mod enabled {
    use super::CommitPerformanceMetrics;
    use hdk::prelude::*;
    use holons_validation::{AssessmentEvent, ValidationObservations};
    use std::{cell::RefCell, collections::BTreeSet};

    #[derive(Debug, Default, Serialize)]
    pub(super) struct Audit {
        kind: &'static str,
        node_creates: u64,
        node_updates: u64,
        smartlink_creates: u64,
        smartlink_deletes: u64,
        pub(super) graph_preparation_queries: u64,
        pub(super) graph_preparation_node_reads: u64,
        /// Expansions reported by the Pass 2 write context.
        smartlink_bucket_loads: usize,
        smartlink_write_bucket_loads: usize,
        smartlink_already_present: usize,
        owns_bucket_loads: usize,
        owns_key_lookups: usize,
        lineage_root_reads: usize,
        inverse_resolutions: usize,
        relationship_descriptor_resolutions: usize,
        semantic_forward_attempts: usize,
        semantic_inverse_attempts: usize,
        successful_removal_effects: usize,
        relationship_write_effects: usize,
        prepared_parameters: usize,
        pub(super) violations: Option<usize>,
        reached_constraints: usize,
        evaluated_constraints: usize,
        /// Rule keys whose compatible handlers ran, in lexical order.
        dispatched_rule_keys: BTreeSet<String>,
    }
    thread_local! { pub(super) static AUDIT: RefCell<Option<Audit>> = const { RefCell::new(None) }; }

    pub(super) fn pass_2(metrics: &CommitPerformanceMetrics) {
        AUDIT.with_borrow_mut(|audit| {
            if let Some(audit) = audit {
                audit.smartlink_bucket_loads =
                    metrics.smartlink_expansion_count + metrics.inverse_dedup_expansion_count;
                audit.smartlink_write_bucket_loads = metrics.smartlink_expansion_count;
                audit.smartlink_already_present = metrics.smartlink_already_present_count;
                audit.owns_bucket_loads = metrics.owns_bucket_loads;
                audit.owns_key_lookups = metrics.owns_key_lookup_count;
                audit.lineage_root_reads = metrics.lineage_target_materialization_count;
                audit.inverse_resolutions = metrics.inverse_resolution_count;
                audit.relationship_descriptor_resolutions =
                    metrics.relationship_descriptor_resolution_count;
                audit.semantic_forward_attempts = metrics.semantic_forward_attempt_count;
                audit.semantic_inverse_attempts = metrics.semantic_inverse_attempt_count;
                audit.successful_removal_effects = metrics.successful_removal_effects;
                audit.relationship_write_effects = metrics.relationship_write_effects;
            }
        });
    }

    pub(super) fn observe(event: &AssessmentEvent) {
        AUDIT.with_borrow_mut(|audit| {
            let Some(audit) = audit else { return };
            match event {
                AssessmentEvent::Preparation(metrics) => {
                    audit.prepared_parameters = metrics.prepared_constraint_parameters
                }
                AssessmentEvent::Coverage(ValidationObservations {
                    effective_constraint_count,
                    evaluated_value_constraint_count,
                    dispatched_rule_keys,
                    ..
                }) => {
                    audit.reached_constraints = *effective_constraint_count;
                    audit.evaluated_constraints = *evaluated_value_constraint_count;
                    audit.dispatched_rule_keys = dispatched_rule_keys.clone();
                }
                _ => {}
            }
        });
    }
    pub(super) enum WriteKind {
        NodeCreate,
        NodeUpdate,
        SmartLinkCreate,
        SmartLinkDelete,
    }
    pub(super) fn count(kind: WriteKind) {
        AUDIT.with_borrow_mut(|audit| {
            if let Some(audit) = audit {
                match kind {
                    WriteKind::NodeCreate => audit.node_creates += 1,
                    WriteKind::NodeUpdate => audit.node_updates += 1,
                    WriteKind::SmartLinkDelete => audit.smartlink_deletes += 1,
                    WriteKind::SmartLinkCreate => audit.smartlink_creates += 1,
                }
            }
        });
    }
    pub(super) fn start() {
        AUDIT.with_borrow_mut(|audit| {
            *audit = Some(Audit { kind: "CommitAudit", ..Audit::default() })
        });
    }
    pub(super) fn finish() {
        if let Some(audit) = AUDIT.with_borrow_mut(Option::take) {
            // Diagnostics never change Commit acceptance or persistence behavior.
            if let Err(error) = emit_signal(audit) {
                warn!("Commit audit signal failed: {error:?}");
            }
        }
    }
}

/// Emits one diagnostic at every Commit exit without retaining state between calls.
pub(crate) struct Scope;
impl Scope {
    pub(crate) fn start() -> Self {
        #[cfg(feature = "commit-audit")]
        enabled::start();
        Self
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        #[cfg(feature = "commit-audit")]
        enabled::finish();
    }
}

#[inline]
pub(crate) fn node_create() {
    #[cfg(feature = "commit-audit")]
    enabled::count(enabled::WriteKind::NodeCreate);
}
#[inline]
pub(crate) fn node_update() {
    #[cfg(feature = "commit-audit")]
    enabled::count(enabled::WriteKind::NodeUpdate);
}
#[inline]
pub(crate) fn smartlink_create() {
    #[cfg(feature = "commit-audit")]
    enabled::count(enabled::WriteKind::SmartLinkCreate);
}

#[inline]
pub(crate) fn smartlink_delete() {
    #[cfg(feature = "commit-audit")]
    enabled::count(enabled::WriteKind::SmartLinkDelete);
}

#[inline]
pub(crate) fn pass_2(_metrics: &CommitPerformanceMetrics) {
    #[cfg(feature = "commit-audit")]
    enabled::pass_2(_metrics);
}

#[inline]
pub(crate) fn observe(_event: &holons_validation::AssessmentEvent) {
    #[cfg(feature = "commit-audit")]
    enabled::observe(_event);
}

pub(crate) fn violations(_count: usize) {
    #[cfg(feature = "commit-audit")]
    enabled::AUDIT.with_borrow_mut(|audit| {
        if let Some(audit) = audit {
            audit.violations = Some(_count);
        }
    });
}

/// Storage demand for the graph delta plan, excluding validation and publication.
pub(crate) fn graph_preparation(_queries: u64, _nodes: u64) {
    #[cfg(feature = "commit-audit")]
    enabled::AUDIT.with_borrow_mut(|audit| {
        if let Some(audit) = audit {
            audit.graph_preparation_queries = _queries;
            audit.graph_preparation_node_reads = _nodes;
        }
    });
}
