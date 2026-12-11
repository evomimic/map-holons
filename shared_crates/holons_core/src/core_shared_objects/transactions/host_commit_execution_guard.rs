use core_types::HolonError;

use super::transaction_context::TransactionContext;

/// RAII guard for host-ingress commit execution.
///
/// Host-ingress concurrency guard only:
/// Prevents external mutation requests from racing an in-flight commit.
/// Read/query requests may still proceed while this guard is held.
/// Not used by guest commit execution logic.
#[derive(Debug)]
pub struct HostCommitExecutionGuard<'a> {
    context: &'a TransactionContext,
}

impl<'a> HostCommitExecutionGuard<'a> {
    pub(crate) fn acquire(context: &'a TransactionContext) -> Result<Self, HolonError> {
        if !context.try_begin_host_commit_ingress() {
            return Err(HolonError::TransactionCommitInProgress { tx_id: context.tx_id().value() });
        }

        Ok(Self { context })
    }
}

impl Drop for HostCommitExecutionGuard<'_> {
    fn drop(&mut self) {
        self.context.end_host_commit_ingress();
    }
}

/// Owns publication uncertainty from possible transport submission through response adoption.
#[derive(Debug)]
pub struct PersistenceAttemptGuard<'a> {
    context: &'a std::sync::Arc<TransactionContext>,
    dispatched: bool,
}

impl<'a> PersistenceAttemptGuard<'a> {
    pub(super) fn new(context: &'a std::sync::Arc<TransactionContext>) -> Self {
        Self { context, dispatched: false }
    }

    /// Starts tracking uncertainty immediately before the transport is polled.
    pub fn dispatch(&mut self) {
        self.dispatched = true;
    }

    /// Records a definite outcome. The transport fence remains held until drop.
    pub fn settle(&mut self) {
        self.dispatched = false;
    }
}

impl Drop for PersistenceAttemptGuard<'_> {
    fn drop(&mut self) {
        if self.dispatched {
            self.context.mark_outcome_unknown();
        }
        self.context.finish_persistence_attempt();
    }
}
