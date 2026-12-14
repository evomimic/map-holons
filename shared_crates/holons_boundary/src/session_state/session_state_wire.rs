use crate::SerializableHolonPool;
use crate::{HolonReferenceWire, StagedReferenceWire};
use holons_core::core_shared_objects::transactions::TxId;
use serde::{Deserialize, Serialize};

/// `SessionStateWire` represents **transaction-scoped, serializable execution state**
/// that is explicitly transported across IPC boundaries.
///
/// It captures **provisional state owned by the current transaction**—such as
/// staged and transient holons—and enough identifying information to restore
/// that state on the receiving side.
///
/// `SessionStateWire` is intentionally:
/// - **Context-free**: it contains no runtime handles or live references
/// - **Serializable**: suitable for host ↔ guest and UI ↔ host IPC
/// - **Rebindable**: wire-level references are explicitly bound to the active
///   `TransactionContext` at ingress
///
/// This structure is not a general-purpose context object and does not model
/// long-lived space state. It exists solely to support **safe, explicit
/// transfer of transaction-local state** during request/response flows, and
/// may evolve toward token-based or indirect state transfer mechanisms in the future.
#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
pub struct SessionStateWire {
    tx_id: Option<TxId>,
    transient_holons: SerializableHolonPool,
    staged_holons: SerializableHolonPool,
    local_holon_space: Option<HolonReferenceWire>,
    bootstrap_provisioning: bool,
    #[serde(default)]
    bootstrap_space: Option<StagedReferenceWire>,
    #[serde(default)]
    restricted_cache_read: bool,
}

impl SessionStateWire {
    /// Projects one transaction's pools without changing their reference ownership.
    pub fn from_context(
        context: &std::sync::Arc<
            holons_core::core_shared_objects::transactions::TransactionContext,
        >,
    ) -> Result<Self, core_types::HolonError> {
        context.ensure_state_transfer_allowed()?;
        let (saved, staged) = match context.get_space_holon()? {
            Some(holons_core::HolonReference::Staged(space)) => (None, Some(space.into())),
            other => (other.map(HolonReferenceWire::from), None),
        };
        let mut state = Self::new(
            SerializableHolonPool::from(context.export_transient_holons()?),
            SerializableHolonPool::from(context.export_staged_holons()?),
            saved,
            Some(context.tx_id()),
        );
        state.bootstrap_space = staged;
        state.set_bootstrap_provisioning(context.is_bootstrap_provisioning());
        state.set_restricted_cache_read(context.is_restricted_cache_read());
        Ok(state)
    }

    /// Creates a new session state with the provided staged and transient holons and local holon space.
    pub fn new(
        transient_holons: SerializableHolonPool,
        staged_holons: SerializableHolonPool,
        local_holon_space: Option<HolonReferenceWire>,
        tx_id: Option<TxId>,
    ) -> Self {
        Self {
            tx_id,
            transient_holons,
            staged_holons,
            local_holon_space,
            bootstrap_provisioning: false,
            bootstrap_space: None,
            restricted_cache_read: false,
        }
    }

    pub fn get_tx_id(&self) -> Option<TxId> {
        self.tx_id
    }

    pub fn set_tx_id(&mut self, tx_id: TxId) {
        self.tx_id = Some(tx_id);
    }

    pub fn get_local_space_holon_wire(&self) -> Option<HolonReferenceWire> {
        self.local_holon_space.clone()
    }

    /// Sets a new local holon space reference.
    pub fn set_local_holon_space(&mut self, local_holon_space: Option<HolonReferenceWire>) {
        self.local_holon_space = local_holon_space;
    }

    /// First-publication designation, separate from the persisted local anchor.
    pub fn bootstrap_space(&self) -> Option<StagedReferenceWire> {
        self.bootstrap_space.clone()
    }

    pub fn is_bootstrap_provisioning(&self) -> bool {
        self.bootstrap_provisioning
    }

    pub fn set_bootstrap_provisioning(&mut self, bootstrap_provisioning: bool) {
        self.bootstrap_provisioning = bootstrap_provisioning;
    }

    pub fn is_restricted_cache_read(&self) -> bool {
        self.restricted_cache_read
    }

    pub fn set_restricted_cache_read(&mut self, restricted_cache_read: bool) {
        self.restricted_cache_read = restricted_cache_read;
    }

    /// Retrieves the staged holon pool.
    pub fn get_staged_holons(&self) -> &SerializableHolonPool {
        &self.staged_holons
    }

    /// Retrieves a mutable reference to the staged holon pool.
    pub fn get_staged_holons_mut(&mut self) -> &mut SerializableHolonPool {
        &mut self.staged_holons
    }

    /// Retrieves the transient holon pool.
    pub fn get_transient_holons(&self) -> &SerializableHolonPool {
        &self.transient_holons
    }

    /// Retrieves a mutable reference to the transient holon pool.
    pub fn get_transient_holons_mut(&mut self) -> &mut SerializableHolonPool {
        &mut self.transient_holons
    }

    /// Sets a new staged holon pool.
    pub fn set_staged_holons(&mut self, staged_holons: SerializableHolonPool) {
        self.staged_holons = staged_holons;
    }

    /// Sets a new transient holon pool.
    pub fn set_transient_holons(&mut self, transient_holons: SerializableHolonPool) {
        self.transient_holons = transient_holons;
    }

    /// Summarizes the session state.
    pub fn summarize(&self) -> String {
        format!(
            "\n   tx_id: {:?}, \n   local_holon_space: {:?}, \n  staged holons: {} }}",
            self.tx_id,
            self.local_holon_space,
            self.staged_holons.holons.len(),
        )
    }
}
