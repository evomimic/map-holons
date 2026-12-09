//! Space-owned successful determinations with monotonic age and per-lineage fences.
use crate::core_shared_objects::{
    space_manager::HolonSpaceManager,
    transactions::{TransactionContext, TxId},
    HolonPool,
};
use crate::{ReadableHolon, TransientReference, WritableHolon};
use core_types::{HolonError, LineageId, LocalId, TemporaryId};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

/// Independent selection reuse limit, unrelated to relationship retention policy.
pub const DEFAULT_MAX_AGE_MILLIS: u64 = 90_000;
#[derive(Clone, Debug)]
struct Entry {
    selected: Option<LocalId>,
    observed: u64,
    lifetime: u64,
}
#[derive(Default)]
struct State {
    revision: u64,
    invalidated_all_at: u64,
    invalidations: std::collections::HashSet<LineageId>,
    changed: HashMap<LineageId, u64>,
    entries: HashMap<LineageId, Entry>,
    owner: Option<Arc<TransactionContext>>,
    root: Option<TemporaryId>,
    outbound: Option<RegistryData>,
    guest_changes: HashMap<LineageId, Option<Option<LocalId>>>,
}
/// Captured host state; absent-entry invalidations are covered by the revision.
#[derive(Clone, Debug)]
pub struct RegistryBasis {
    space: Weak<HolonSpaceManager>,
    revision: u64,
    dispatched: u64,
    entries: HashMap<LineageId, Entry>,
    owner: TxId,
    root: TemporaryId,
}
/// Transported determinations have a diminishing lifetime, never a shared wall clock.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct RegistryData {
    max_age_millis: u64,
    entries: Vec<TransportEntry>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct TransportEntry {
    root: LineageId,
    outcome: Outcome,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
enum Outcome {
    Echo { selected: Option<LocalId>, remaining_millis: u64 },
    Determined { selected: Option<LocalId> },
    FailedRefresh,
}
/// Owns a transient registry holon in a separate long-lived restricted transaction.
/// Locks protect only bookkeeping; no evidence acquisition happens under this lock.
pub struct LineageResolutionRegistry {
    #[cfg(test)]
    test_clock: Mutex<Option<Arc<std::sync::atomic::AtomicU64>>>,
    space: Weak<HolonSpaceManager>,
    state: Mutex<State>,
    max_age: std::sync::atomic::AtomicU64,
}
impl std::fmt::Debug for LineageResolutionRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LineageResolutionRegistry").finish_non_exhaustive()
    }
}
fn lock_error<T>(e: std::sync::PoisonError<T>) -> HolonError {
    HolonError::FailedToAcquireLock(e.to_string())
}
impl LineageResolutionRegistry {
    pub(crate) fn new(space: Weak<HolonSpaceManager>) -> Self {
        Self {
            #[cfg(test)]
            test_clock: Mutex::new(None),
            space,
            state: Default::default(),
            max_age: std::sync::atomic::AtomicU64::new(DEFAULT_MAX_AGE_MILLIS),
        }
    }
    /// Retained successful selections, including expired observations awaiting demand.
    pub fn population(&self) -> Result<usize, HolonError> {
        Ok(self.state.lock().map_err(lock_error)?.entries.len())
    }

    /// Changes the Space-wide upper bound; existing observations never become younger.
    pub fn set_max_age_millis(&self, millis: u64) {
        self.max_age.store(millis, std::sync::atomic::Ordering::Relaxed);
    }
    /// Current Space-wide observation reuse bound.
    pub fn max_age_millis(&self) -> u64 {
        self.max_age.load(std::sync::atomic::Ordering::Relaxed)
    }
    fn now(&self) -> Result<u64, HolonError> {
        #[cfg(test)]
        if let Some(clock) = self.test_clock.lock().unwrap().as_ref() {
            return Ok(clock.load(std::sync::atomic::Ordering::Relaxed));
        }
        use crate::HolonSpaceBehavior;
        self.space
            .upgrade()
            .and_then(|s| s.get_holon_service().relationship_cache_time_millis())
            .ok_or_else(|| {
                HolonError::ServiceNotAvailable("Monotonic lineage observation clock".into())
            })
    }
    fn remaining(&self, entry: &Entry, now: u64) -> u64 {
        entry.lifetime.min(self.max_age_millis()).saturating_sub(now.saturating_sub(entry.observed))
    }
    /// Eligibility is immutable even when the selection needs recalculation.
    pub(crate) fn has_admission(&self, root: &LineageId) -> Result<bool, HolonError> {
        Ok(self.state.lock().map_err(lock_error)?.entries.contains_key(root))
    }
    /// Both Some and None prove independent admission; expired selections are not reused.
    pub fn get(&self, root: &LineageId) -> Result<Option<Option<LocalId>>, HolonError> {
        let now = self.now()?;
        Ok(self
            .state
            .lock()
            .map_err(lock_error)?
            .entries
            .get(root)
            .filter(|e| self.remaining(e, now) > 0)
            .map(|e| e.selected.clone()))
    }
    /// Revisions survive deletion, fencing old responses for previously absent roots too.
    pub fn invalidate(&self, root: &LineageId) -> Result<(), HolonError> {
        let mut state = self.state.lock().map_err(lock_error)?;
        Self::bump(&mut state, root);
        state.invalidations.insert(root.clone());
        state.entries.remove(root);
        state.guest_changes.remove(root);
        if let Err(error) = self.sync_retained(&mut state) {
            tracing::warn!("Lineage carrier update failed: {error}");
        }
        Ok(())
    }
    /// Persistence effects collected by a request-local guest, independently of
    /// whether the registry itself needed to cross the boundary.
    pub fn invalidated_lineages(&self) -> Result<Vec<LineageId>, HolonError> {
        Ok(self.state.lock().map_err(lock_error)?.invalidations.iter().cloned().collect())
    }
    /// Missing persistence evidence fences every older return, including roots
    /// that were absent at dispatch. This is only an uncertain-outcome fallback.
    pub fn invalidate_all(&self) -> Result<(), HolonError> {
        let mut state = self.state.lock().map_err(lock_error)?;
        state.revision = state.revision.checked_add(1).expect("lineage revision exhausted");
        state.invalidated_all_at = state.revision;
        state.entries.clear();
        state.guest_changes.clear();
        if let Err(error) = self.sync_retained(&mut state) {
            tracing::warn!("Lineage carrier update failed: {error}");
        }
        Ok(())
    }
    fn bump(state: &mut State, root: &LineageId) -> u64 {
        state.revision = state.revision.checked_add(1).expect("lineage revision exhausted");
        let revision = state.revision;
        state.changed.insert(root.clone(), revision);
        revision
    }
    /// Calculates outside the lock. Later invalidation/refresh fences installation,
    /// while the operation's exact result is still returned without retry.
    pub(crate) fn resolve(
        &self,
        root: &LineageId,
        fresh: bool,
        calculate: impl FnOnce() -> Result<Option<LocalId>, HolonError>,
    ) -> Result<Option<LocalId>, HolonError> {
        let started = self.now()?;
        let basis = {
            let mut state = self.state.lock().map_err(lock_error)?;
            if !fresh {
                if let Some(entry) =
                    state.entries.get(root).filter(|e| self.remaining(e, started) > 0)
                {
                    return Ok(entry.selected.clone());
                }
            }
            Self::bump(&mut state, root)
        };
        let result = calculate();
        let now = self.now()?;
        let mut state = self.state.lock().map_err(lock_error)?;
        if state.changed.get(root) == Some(&basis) && state.invalidated_all_at <= basis {
            Self::bump(&mut state, root);
            state.entries.remove(root);
            match &result {
                Ok(selected) => {
                    if now.saturating_sub(started) < self.max_age_millis() {
                        state.entries.insert(
                            root.clone(),
                            Entry {
                                selected: selected.clone(),
                                observed: started,
                                lifetime: self.max_age_millis(),
                            },
                        );
                    }
                    state.guest_changes.insert(root.clone(), Some(selected.clone()));
                }
                Err(_) => {
                    state.guest_changes.insert(root.clone(), None);
                }
            }
            if let Err(error) = self.sync_retained(&mut state) {
                tracing::warn!("Lineage carrier update failed: {error}");
            }
        }
        result
    }
    /// Captures once per consuming request. Exact/stored requests never call this.
    pub fn capture<T>(
        &self,
        project: impl FnOnce(&Arc<TransactionContext>, &TemporaryId) -> Result<T, HolonError>,
    ) -> Result<(RegistryBasis, T), HolonError> {
        let now = self.now()?;
        let mut state = self.state.lock().map_err(lock_error)?;
        self.ensure_owner(&mut state)?;
        let entries: HashMap<_, _> = state
            .entries
            .iter()
            .filter(|(_, e)| self.remaining(e, now) > 0)
            .map(|(r, e)| (r.clone(), e.clone()))
            .collect();
        let data = RegistryData {
            max_age_millis: self.max_age_millis(),
            entries: entries
                .iter()
                .map(|(root, e)| TransportEntry {
                    root: root.clone(),
                    outcome: Outcome::Echo {
                        selected: e.selected.clone(),
                        remaining_millis: self.remaining(e, now),
                    },
                })
                .collect(),
        };
        self.write_data(&state, &data)?;
        let owner = state.owner.as_ref().unwrap();
        let root = state.root.as_ref().unwrap();
        let basis = RegistryBasis {
            space: self.space.clone(),
            revision: state.revision,
            dispatched: now,
            entries,
            owner: owner.tx_id(),
            root: root.clone(),
        };
        Ok((basis, project(owner, root)?))
    }
    fn sync_retained(&self, state: &mut State) -> Result<(), HolonError> {
        self.ensure_owner(state)?;
        let data = RegistryData {
            max_age_millis: self.max_age_millis(),
            entries: state
                .entries
                .iter()
                .map(|(root, entry)| TransportEntry {
                    root: root.clone(),
                    outcome: Outcome::Echo {
                        selected: entry.selected.clone(),
                        remaining_millis: entry.lifetime,
                    },
                })
                .collect(),
        };
        self.write_data(state, &data)
    }
    fn ensure_owner(&self, state: &mut State) -> Result<(), HolonError> {
        if state.owner.is_none() {
            let space = self
                .space
                .upgrade()
                .ok_or_else(|| HolonError::ServiceNotAvailable("Lineage Space".into()))?;
            state.owner =
                Some(space.get_transaction_manager().open_session_derived_transaction(space)?);
        }
        if state.root.is_none() {
            state.root =
                Some(state.owner.as_ref().unwrap().mutation().new_holon(None)?.temporary_id());
        }
        Ok(())
    }
    fn write_data(&self, state: &State, data: &RegistryData) -> Result<(), HolonError> {
        let owner = state.owner.as_ref().unwrap();
        TransientReference::from_temporary_id(owner.context_handle(), state.root.as_ref().unwrap())
            .with_property_value(
                "LineageResolutionData",
                serde_json::to_string(data)
                    .map_err(|e| HolonError::InvalidParameter(e.to_string()))?,
            )?;
        Ok(())
    }
    /// Restores a request participant into a detached private owner, never a domain pool.
    pub fn restore(
        agent: &Arc<TransactionContext>,
        owner_id: TxId,
        root: TemporaryId,
        bind: impl FnOnce(&Arc<TransactionContext>) -> Result<HolonPool, HolonError>,
    ) -> Result<Arc<Self>, HolonError> {
        if owner_id == agent.tx_id()
            || agent.descriptor_registry().and_then(|r| r.owned_context(owner_id)).is_some()
        {
            return Err(HolonError::InvalidParameter(
                "Lineage registry needs a separate owner".into(),
            ));
        }
        let space = agent.space_manager();
        let registry = Arc::new(Self::new(Arc::downgrade(&space)));
        #[cfg(test)]
        {
            *registry.test_clock.lock().unwrap() =
                agent.lineage_registry().test_clock.lock().unwrap().clone();
        }
        let owner = space
            .get_transaction_manager()
            .open_private_restricted_cache_read_transaction_with_id(space, owner_id)?;
        registry.state.lock().map_err(lock_error)?.owner = Some(owner.clone());
        let pool = bind(&owner)?;
        if pool.len() != 1 {
            return Err(HolonError::InvalidParameter(
                "Lineage carrier must contain only its root".into(),
            ));
        }
        owner.import_transient_holons(pool)?;
        let reference = TransientReference::from_temporary_id(owner.context_handle(), &root);
        if reference.all_related_holons()?.count() != 0
            || reference.into_model()?.property_map.len() != 1
        {
            return Err(HolonError::InvalidParameter(
                "Lineage carrier must contain scalar determinations only".into(),
            ));
        }
        let Some(base_types::BaseValue::StringValue(value)) =
            reference.property_value("LineageResolutionData")?
        else {
            return Err(HolonError::InvalidParameter("Missing lineage determinations".into()));
        };
        let data: RegistryData = serde_json::from_str(&value.0)
            .map_err(|e| HolonError::InvalidParameter(e.to_string()))?;
        registry.set_max_age_millis(data.max_age_millis);
        let now = registry.now()?;
        let mut state = registry.state.lock().map_err(lock_error)?;
        let mut seen = std::collections::HashSet::new();
        for entry in &data.entries {
            if !seen.insert(&entry.root) {
                return Err(HolonError::InvalidParameter("Duplicate lineage determination".into()));
            }
            if let Outcome::Echo { selected, remaining_millis } = &entry.outcome {
                state.entries.insert(
                    entry.root.clone(),
                    Entry {
                        selected: selected.clone(),
                        observed: now,
                        lifetime: *remaining_millis,
                    },
                );
            }
        }
        state.outbound = Some(data);
        state.root = Some(root);
        drop(state);
        Ok(registry)
    }
    /// Returns only actual determinations/failures plus unchanged input echoes.
    pub fn capture_return<T>(
        &self,
        project: impl FnOnce(&Arc<TransactionContext>, &TemporaryId) -> Result<T, HolonError>,
    ) -> Result<T, HolonError> {
        let mut state = self.state.lock().map_err(lock_error)?;
        self.ensure_owner(&mut state)?;
        let mut data = state
            .outbound
            .clone()
            .unwrap_or(RegistryData { max_age_millis: self.max_age_millis(), entries: vec![] });
        data.entries.retain(|e| !state.guest_changes.contains_key(&e.root));
        data.entries.extend(state.guest_changes.iter().map(|(root, result)| TransportEntry {
            root: root.clone(),
            outcome: match result {
                Some(selected) => Outcome::Determined { selected: selected.clone() },
                None => Outcome::FailedRefresh,
            },
        }));
        self.write_data(&state, &data)?;
        project(state.owner.as_ref().unwrap(), state.root.as_ref().unwrap())
    }
    /// Optional cache adoption never changes or retries the operation result.
    /// Call only after applying persisted effects and targeted invalidations.
    pub fn adopt(&self, basis: &RegistryBasis, returned: &Self) -> Result<usize, HolonError> {
        if !Weak::ptr_eq(&self.space, &basis.space) || !Weak::ptr_eq(&self.space, &returned.space) {
            return Err(HolonError::InvalidParameter(
                "Lineage registry access context changed".into(),
            ));
        }
        let incoming = returned.state.lock().map_err(lock_error)?;
        if incoming.owner.as_ref().map(|o| o.tx_id()) != Some(basis.owner)
            || incoming.root.as_ref() != Some(&basis.root)
        {
            return Err(HolonError::InvalidParameter("Returned lineage owner changed".into()));
        }
        let Some(data) = &incoming.outbound else {
            return Ok(0);
        };
        let now = self.now()?;
        let mut state = self.state.lock().map_err(lock_error)?;
        let mut adopted = 0;
        for entry in &data.entries {
            if state.changed.get(&entry.root).copied().unwrap_or(0).max(state.invalidated_all_at)
                > basis.revision
            {
                continue;
            }
            let value = match &entry.outcome {
                Outcome::Echo { selected, .. } => {
                    let Some(original) = basis.entries.get(&entry.root) else {
                        continue;
                    };
                    if &original.selected != selected {
                        continue;
                    }
                    // Echoes do not mutate revisions or observations.
                    continue;
                }
                Outcome::Determined { selected } => {
                    if now.saturating_sub(basis.dispatched) >= self.max_age_millis() {
                        continue;
                    }
                    Some(Entry {
                        selected: selected.clone(),
                        observed: basis.dispatched,
                        lifetime: self.max_age_millis(),
                    })
                }
                Outcome::FailedRefresh => None,
            };
            Self::bump(&mut state, &entry.root);
            if let Some(value) = value {
                state.entries.insert(entry.root.clone(), value);
            } else {
                state.entries.remove(&entry.root);
            }
            adopted += 1;
        }
        if let Err(error) = self.sync_retained(&mut state) {
            tracing::warn!("Lineage carrier update failed: {error}");
        }
        Ok(adopted)
    }
}
impl Drop for LineageResolutionRegistry {
    fn drop(&mut self) {
        if let Ok(state) = self.state.get_mut() {
            if let Some(owner) = state.owner.take() {
                let _ = owner.dispose();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    fn id(n: u8) -> LocalId {
        LocalId(vec![n; 39])
    }
    fn setup() -> (Arc<TransactionContext>, Arc<LineageResolutionRegistry>, Arc<AtomicU64>) {
        let context = crate::descriptors::test_support::build_context();
        let registry = context.lineage_registry();
        let clock = Arc::new(AtomicU64::new(0));
        *registry.test_clock.lock().unwrap() = Some(clock.clone());
        (context, registry, clock)
    }
    fn returned(
        context: &Arc<TransactionContext>,
        registry: &LineageResolutionRegistry,
    ) -> (RegistryBasis, Arc<LineageResolutionRegistry>) {
        let (basis, (owner_id, root, pool)) = registry
            .capture(|owner, root| {
                Ok((owner.tx_id(), root.clone(), owner.export_transient_holons()?))
            })
            .unwrap();
        let candidate =
            LineageResolutionRegistry::restore(context, owner_id, root, |_| Ok(pool)).unwrap();
        (basis, candidate)
    }
    #[test]
    fn caches_some_and_none_until_exact_expiry_and_refresh_failure_is_not_none() {
        for selected in [Some(id(2)), None] {
            let (_context, r, clock) = setup();
            let root = LineageId(id(1));
            assert_eq!(r.max_age_millis(), 90_000);
            assert_eq!(r.resolve(&root, false, || Ok(selected.clone())).unwrap(), selected);
            clock.store(89_999, Ordering::Relaxed);
            assert_eq!(
                r.resolve(&root, false, || panic!("warm entry must not calculate")).unwrap(),
                selected
            );
            clock.store(90_000, Ordering::Relaxed);
            assert_eq!(r.get(&root).unwrap(), None);
            assert!(r.has_admission(&root).unwrap());
            r.resolve(&root, false, || Ok(selected.clone())).unwrap();
            assert!(r
                .resolve(&root, true, || Err(HolonError::ServiceNotAvailable(
                    "refresh failed".into()
                )))
                .is_err());
            assert_eq!(r.get(&root).unwrap(), None);
            r.set_max_age_millis(10);
            r.resolve(&root, false, || Ok(selected.clone())).unwrap();
            clock.store(90_009, Ordering::Relaxed);
            assert_eq!(r.get(&root).unwrap(), Some(selected));
            clock.store(90_010, Ordering::Relaxed);
            assert_eq!(r.get(&root).unwrap(), None);
        }
    }
    #[test]
    fn invalidation_and_competing_refresh_fence_installation_without_retry() {
        let (_context, r, _) = setup();
        let root = LineageId(id(1));
        let exact = r
            .resolve(&root, false, || {
                r.invalidate(&root)?;
                Ok(Some(id(2)))
            })
            .unwrap();
        assert_eq!(exact, Some(id(2)));
        assert_eq!(r.get(&root).unwrap(), None);
        let exact = r
            .resolve(&root, false, || {
                r.resolve(&root, true, || Ok(Some(id(3))))?;
                Ok(Some(id(2)))
            })
            .unwrap();
        assert_eq!(exact, Some(id(2)));
        assert_eq!(r.get(&root).unwrap(), Some(Some(id(3))));
        assert!(r
            .resolve(&root, true, || {
                r.resolve(&root, true, || Ok(None))?;
                Err(HolonError::InvalidState("older failure".into()))
            })
            .is_err());
        assert_eq!(r.get(&root).unwrap(), Some(None));
    }
    #[test]
    fn owner_survives_domain_disposal_and_session_reset() {
        let (context, r, _) = setup();
        let root = LineageId(id(1));
        r.resolve(&root, false, || Ok(None)).unwrap();
        let (basis, _) = r
            .capture(|owner, _| {
                assert_ne!(owner.tx_id(), context.tx_id());
                assert!(context
                    .space_manager()
                    .get_transaction_manager()
                    .get_transaction(&owner.tx_id())?
                    .is_none());
                Ok(())
            })
            .unwrap();
        context.space_read_handle().reset_session().unwrap();
        context.dispose().unwrap();
        assert_eq!(r.get(&root).unwrap(), Some(None));
        assert_eq!(r.capture(|_, _| Ok(())).unwrap().0.owner, basis.owner);
    }
    #[test]
    fn transport_guards_absent_entries_echoes_omission_and_independent_lineages() {
        let (context, r, _) = setup();
        let a = LineageId(id(1));
        let b = LineageId(id(2));
        let (basis, guest) = returned(&context, &r);
        r.invalidate(&a).unwrap();
        guest.resolve(&a, false, || Ok(Some(id(3)))).unwrap();
        guest.resolve(&b, false, || Ok(None)).unwrap();
        // Project and rebind the actual return, rather than adopting guest working state.
        let incoming = roundtrip_return(&context, &guest);
        assert_eq!(r.adopt(&basis, &incoming).unwrap(), 1);
        assert_eq!(r.get(&a).unwrap(), None);
        assert_eq!(r.get(&b).unwrap(), Some(None));
        let (basis, guest) = returned(&context, &r);
        guest.resolve(&b, true, || Ok(Some(id(4)))).unwrap();
        let incoming = roundtrip_return(&context, &guest);
        assert_eq!(r.adopt(&basis, &incoming).unwrap(), 1);
        assert_eq!(r.get(&b).unwrap(), Some(Some(id(4))));
        let (old, guest) = returned(&context, &r);
        guest.resolve(&b, true, || Err(HolonError::InvalidState("failed".into()))).unwrap_err();
        r.resolve(&b, true, || Ok(Some(id(5)))).unwrap();
        assert_eq!(r.adopt(&old, &roundtrip_return(&context, &guest)).unwrap(), 0);
        assert_eq!(r.get(&b).unwrap(), Some(Some(id(5))));
    }
    fn roundtrip_return(
        context: &Arc<TransactionContext>,
        registry: &LineageResolutionRegistry,
    ) -> Arc<LineageResolutionRegistry> {
        let (owner, root, pool) = registry
            .capture_return(|owner, root| {
                Ok((owner.tx_id(), root.clone(), owner.export_transient_holons()?))
            })
            .unwrap();
        LineageResolutionRegistry::restore(context, owner, root, |_| Ok(pool)).unwrap()
    }
    #[test]
    fn echoes_keep_age_refreshes_date_from_dispatch_and_long_requests_discard_optional_state() {
        let (context, r, clock) = setup();
        let root = LineageId(id(1));
        r.resolve(&root, false, || Ok(Some(id(2)))).unwrap();
        clock.store(60_000, Ordering::Relaxed);
        let (basis, guest) = returned(&context, &r);
        clock.store(70_000, Ordering::Relaxed);
        r.adopt(&basis, &roundtrip_return(&context, &guest)).unwrap();
        clock.store(89_999, Ordering::Relaxed);
        assert!(r.get(&root).unwrap().is_some());
        clock.store(90_000, Ordering::Relaxed);
        assert_eq!(r.get(&root).unwrap(), None);
        clock.store(60_000, Ordering::Relaxed);
        let (basis, guest) = returned(&context, &r);
        guest.resolve(&root, true, || Ok(Some(id(3)))).unwrap();
        clock.store(70_000, Ordering::Relaxed);
        assert_eq!(r.adopt(&basis, &roundtrip_return(&context, &guest)).unwrap(), 1);
        clock.store(149_999, Ordering::Relaxed);
        assert_eq!(r.get(&root).unwrap(), Some(Some(id(3))));
        clock.store(150_000, Ordering::Relaxed);
        assert_eq!(r.get(&root).unwrap(), None);
        let (basis, guest) = returned(&context, &r);
        let exact = guest.resolve(&root, true, || Ok(Some(id(4)))).unwrap();
        clock.store(330_000, Ordering::Relaxed);
        assert_eq!(r.adopt(&basis, &roundtrip_return(&context, &guest)).unwrap(), 0);
        assert_eq!(exact, Some(id(4)));
        assert_eq!(r.get(&root).unwrap(), None);
    }
    #[test]
    fn competing_returns_omission_and_conditional_failure_preserve_newer_state() {
        let (context, r, _) = setup();
        let root = LineageId(id(1));
        r.resolve(&root, false, || Ok(Some(id(2)))).unwrap();
        let (first, a) = returned(&context, &r);
        let (second, b) = returned(&context, &r);
        a.resolve(&root, true, || Ok(Some(id(3)))).unwrap();
        b.resolve(&root, true, || Ok(Some(id(4)))).unwrap();
        assert_eq!(r.adopt(&second, &roundtrip_return(&context, &b)).unwrap(), 1);
        assert_eq!(r.adopt(&first, &roundtrip_return(&context, &a)).unwrap(), 0);
        assert_eq!(r.get(&root).unwrap(), Some(Some(id(4))));
        let (basis, guest) = returned(&context, &r);
        guest.state.lock().unwrap().outbound.as_mut().unwrap().entries.clear();
        assert_eq!(r.adopt(&basis, &roundtrip_return(&context, &guest)).unwrap(), 0);
        assert_eq!(r.get(&root).unwrap(), Some(Some(id(4))));
        let (basis, guest) = returned(&context, &r);
        guest
            .resolve(&root, true, || Err(HolonError::InvalidState("failed refresh".into())))
            .unwrap_err();
        assert_eq!(r.adopt(&basis, &roundtrip_return(&context, &guest)).unwrap(), 1);
        assert_eq!(r.get(&root).unwrap(), None);
        let (_other, wrong, _) = setup();
        assert!(wrong.adopt(&basis, &guest).is_err());
    }
    #[test]
    fn uncertain_persistence_fences_absent_returns_and_inflight_local_calculations() {
        let (context, r, _) = setup();
        let root = LineageId(id(1));
        let (basis, guest) = returned(&context, &r);
        guest.resolve(&root, false, || Ok(Some(id(2)))).unwrap();
        r.invalidate_all().unwrap();
        assert_eq!(r.adopt(&basis, &roundtrip_return(&context, &guest)).unwrap(), 0);
        let exact = r
            .resolve(&root, false, || {
                r.invalidate_all()?;
                Ok(Some(id(3)))
            })
            .unwrap();
        assert_eq!(exact, Some(id(3)));
        assert_eq!(r.get(&root).unwrap(), None);
    }
}
