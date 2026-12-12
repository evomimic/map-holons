use super::transaction_context::TransactionOperation;
use super::{HolonServiceApi, HolonStagingBehavior, TransactionContext, TransientHolonBehavior};
use crate::{HolonCollection, SmartReference, StagedReference, TransientReference};
use base_types::MapString;
use core_types::{HolonError, LocalId};
use std::sync::Arc;

/// Semantic facade for transaction-scoped lookup operations.
#[derive(Clone)]
pub struct LookupFacade {
    pub(crate) context: Arc<TransactionContext>,
    pub(crate) holon_service: Arc<dyn HolonServiceApi + Send + Sync>,
    pub(crate) staging_service: Arc<dyn HolonStagingBehavior + Send + Sync>,
    pub(crate) transient_service: Arc<dyn TransientHolonBehavior + Send + Sync>,
}

impl LookupFacade {
    pub fn get_all_holons(&self) -> Result<HolonCollection, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadState)?;
        self.holon_service.get_all_holons_internal(&self.context)
    }

    /// Returns distinct saved local lineage roots associated with the exact key.
    /// Historical associations are retained; no lineage head is selected.
    pub fn get_saved_lineage_roots_by_key(
        &self,
        key: &MapString,
    ) -> Result<Vec<LocalId>, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadState)?;
        if self.has_unpublished_space()? {
            return Ok(Vec::new());
        }
        self.holon_service.get_saved_lineage_roots_by_key_internal(&self.context, key)
    }

    /// Resolves an exact key in the current persisted holon space to its sole visible head.
    pub fn get_saved_holon_by_key(&self, key: &MapString) -> Result<SmartReference, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadState)?;
        if self.has_unpublished_space()? {
            return Err(HolonError::HolonNotFound(key.to_string()));
        }
        self.holon_service.get_saved_holon_by_key_internal(&self.context, key)
    }

    /// Bootstrap can resolve staged definitions before there is a saved namespace.
    /// Avoid dispatching a separate host lookup during this interval.
    fn has_unpublished_space(&self) -> Result<bool, HolonError> {
        if self.context.is_bootstrap_provisioning() {
            if let Some(crate::HolonReference::Staged(space)) = self.context.get_space_holon()? {
                return Ok(space.saved_lookup_id()?.is_none());
            }
        }
        Ok(false)
    }

    /// Convenience method for retrieving a single StagedReference for a base key, when the caller expects there to only be one.
    /// Returns a duplicate error if multiple found.
    pub fn get_staged_holon_by_base_key(
        &self,
        key: &MapString,
    ) -> Result<StagedReference, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadState)?;
        self.staging_service.get_staged_holon_by_base_key(key)
    }

    /// Returns StagedReference's for all Holons that have the same base key.
    /// This can be useful if multiple versions of the same Holon are being staged at the same time.
    pub fn get_staged_holons_by_base_key(
        &self,
        key: &MapString,
    ) -> Result<Vec<StagedReference>, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadState)?;
        self.staging_service.get_staged_holons_by_base_key(key)
    }

    /// Does a lookup by full (unique) key on staged holons.
    pub fn get_staged_holon_by_versioned_key(
        &self,
        key: &MapString,
    ) -> Result<StagedReference, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadState)?;
        self.staging_service.get_staged_holon_by_versioned_key(key)
    }

    /// Convenience method for retrieving a single TransientReference for a base key, when the caller expects there to only be one.
    /// Returns a duplicate error if multiple found.
    pub fn get_transient_holon_by_base_key(
        &self,
        key: &MapString,
    ) -> Result<TransientReference, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadTransient)?;
        self.transient_service.get_transient_holon_by_base_key(key)
    }

    /// Does a lookup by full (unique) key on transient holons.
    pub fn get_transient_holon_by_versioned_key(
        &self,
        key: &MapString,
    ) -> Result<TransientReference, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadTransient)?;
        self.transient_service.get_transient_holon_by_versioned_key(key)
    }

    // Helpers

    // Gets total count of Staged Holons present in the Nursery
    pub fn staged_count(&self) -> Result<i64, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadState)?;
        self.staging_service.staged_count()
    }

    // Gets total count of Transient Holons present in the TransientHolonManager
    pub fn transient_count(&self) -> Result<i64, HolonError> {
        self.context.assert_allowed(TransactionOperation::ReadTransient)?;
        self.transient_service.transient_count()
    }
}
