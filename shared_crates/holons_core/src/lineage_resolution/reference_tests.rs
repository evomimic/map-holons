use super::tests::{id, Graph};
use crate::core_shared_objects::{
    space_manager::HolonSpaceManager, transactions::TransactionContext, Holon, HolonCollection,
    SavedHolon, ServiceRoutingPolicy,
};
use crate::{
    AdoptedEuConfiguration, EuAffiliation, HolonServiceApi, ReadableHolon, RelationshipReadHint,
    SmartReference,
};
use core_types::{HolonError, HolonId, LineageId, LocalId, PropertyMap, RelationshipName};
use std::sync::{
    atomic::{AtomicU64, AtomicU8, Ordering},
    Arc, RwLock,
};
#[derive(Debug, Default)]
struct Service {
    clock: AtomicU64,
    affiliation: AtomicU8,
    eligibility_reads: AtomicU64,
    topology_reads: AtomicU64,
    membership_reads: AtomicU64,
    graph: RwLock<Graph>,
}
impl HolonServiceApi for Service {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn relationship_cache_time_millis(&self) -> Option<u64> {
        Some(self.clock.load(Ordering::Relaxed))
    }
    fn lineage_affiliation_internal(
        &self,
        context: &Arc<TransactionContext>,
        _: &HolonId,
    ) -> Result<EuAffiliation, HolonError> {
        self.eligibility_reads.fetch_add(1, Ordering::Relaxed);
        match self.affiliation.load(Ordering::Relaxed) {
            0 => Ok(EuAffiliation::Unaffiliated),
            2 => Ok(EuAffiliation::Affiliated(
                SmartReference::new_from_id(context.space_read_handle(), HolonId::Local(id(10)))
                    .lineage_reference()?,
            )),
            _ => Err(HolonError::ServiceNotAvailable("unknown affiliation".into())),
        }
    }
    fn calculate_latest_settled_internal(
        &self,
        _: &Arc<TransactionContext>,
        root: &LineageId,
        hint: RelationshipReadHint,
    ) -> Result<Option<LocalId>, HolonError> {
        self.topology_reads.fetch_add(1, Ordering::Relaxed);
        super::calculate_latest_settled(&*self.graph.read().unwrap(), root, hint)
    }
    fn fetch_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        holon: &HolonId,
    ) -> Result<Holon, HolonError> {
        let HolonId::Local(local) = holon else {
            return Err(HolonError::NotImplemented("external test route".into()));
        };
        let n = local.0[0];
        if n == 99 {
            return Err(HolonError::HolonNotFound("unreadable exact record".into()));
        }
        let original = match n {
            2 | 3 => Some(id(1)),
            11 => Some(id(10)),
            _ => None,
        };
        Ok(Holon::Saved(SavedHolon::new(
            local.clone(),
            PropertyMap::new(),
            original,
            base_types::MapInteger(1),
        )))
    }
    fn commit_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &[crate::StagedReference],
    ) -> Result<crate::TransientReference, HolonError> {
        unimplemented!()
    }
    fn delete_holon_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &LocalId,
    ) -> Result<(), HolonError> {
        unimplemented!()
    }
    fn fetch_all_related_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
    ) -> Result<crate::RelationshipMap, HolonError> {
        unimplemented!()
    }
    fn fetch_related_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
        _: &RelationshipName,
    ) -> Result<HolonCollection, HolonError> {
        self.membership_reads.fetch_add(1, Ordering::Relaxed);
        Ok(HolonCollection::new_existing())
    }
    fn relationship_cache_policy(
        &self,
        _: &Arc<TransactionContext>,
        _: &HolonId,
        _: &RelationshipName,
    ) -> Result<Option<crate::RelationshipCachePolicy>, HolonError> {
        Ok(Some(crate::RelationshipCachePolicy::Fresh))
    }
    fn get_all_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
    ) -> Result<HolonCollection, HolonError> {
        unimplemented!()
    }
    fn load_holons_internal(
        &self,
        _: &Arc<TransactionContext>,
        _: crate::TransientReference,
    ) -> Result<crate::TransientReference, HolonError> {
        unimplemented!()
    }
}
fn setup() -> (Arc<TransactionContext>, Arc<Service>) {
    let service = Arc::new(Service::default());
    *service.graph.write().unwrap() = Graph::new(&[(1, 2)]);
    let space = HolonSpaceManager::new_with_managers(
        None,
        service.clone(),
        None,
        ServiceRoutingPolicy::BlockExternal,
    );
    let context = space.get_transaction_manager().open_public_transaction(space.clone()).unwrap();
    (context, service)
}
fn exact(context: &Arc<TransactionContext>, n: u8) -> SmartReference {
    SmartReference::new_from_id(context.space_read_handle(), HolonId::Local(id(n)))
}
#[test]
fn warm_some_none_and_forced_refresh_need_no_repeated_eligibility_reads() {
    for none in [false, true] {
        let (context, service) = setup();
        if none {
            service.graph.write().unwrap().deleted.insert(id(2));
        }
        let exact = exact(&context, 1);
        let lineage = exact.lineage_reference().unwrap();
        let selected = lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap();
        assert_eq!(
            selected.as_ref().map(|r| r.holon_id().unwrap()),
            (!none).then(|| HolonId::Local(id(2)))
        );
        assert_eq!(service.eligibility_reads.load(Ordering::Relaxed), 1);
        lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap();
        lineage.resolve(None, RelationshipReadHint::RequireFresh).unwrap();
        assert_eq!(service.eligibility_reads.load(Ordering::Relaxed), 1);
        assert_eq!(service.topology_reads.load(Ordering::Relaxed), 2);
        assert_eq!(exact.holon_id(), HolonId::Local(id(1)));
        *service.graph.write().unwrap() = Graph::new(&[(1, 2), (2, 3)]);
        service.clock.store(90_000, Ordering::Relaxed);
        assert_eq!(
            lineage
                .resolve(None, RelationshipReadHint::SchemaDefault)
                .unwrap()
                .unwrap()
                .holon_id()
                .unwrap(),
            HolonId::Local(id(3))
        );
        assert_eq!(
            selected.as_ref().map(|r| r.holon_id().unwrap()),
            (!none).then(|| HolonId::Local(id(2))),
            "old results remain pinned"
        );
    }
}
#[test]
fn unknown_eligibility_and_operational_errors_are_not_admitted() {
    let (context, service) = setup();
    let lineage = exact(&context, 1).lineage_reference().unwrap();
    service.affiliation.store(1, Ordering::Relaxed);
    assert!(lineage.resolve(None, RelationshipReadHint::SchemaDefault).is_err());
    assert_eq!(service.topology_reads.load(Ordering::Relaxed), 0);
    assert_eq!(context.lineage_registry().get(&LineageId(id(1))).unwrap(), None);
    assert!(exact(&context, 99).lineage_reference().is_err());
    service.affiliation.store(0, Ordering::Relaxed);
    service.graph.write().unwrap().failed = Some(id(2));
    assert!(lineage.resolve(None, RelationshipReadHint::SchemaDefault).is_err());
    assert_eq!(context.lineage_registry().get(&LineageId(id(1))).unwrap(), None);
}
#[test]
fn adopted_exact_eu_configuration_selects_or_excludes_without_independent_fallback() {
    let (context, service) = setup();
    service.affiliation.store(2, Ordering::Relaxed);
    let lineage = exact(&context, 1).lineage_reference().unwrap();
    assert!(lineage.resolve(None, RelationshipReadHint::SchemaDefault).is_err());
    let mut adopted =
        AdoptedEuConfiguration { configuration: exact(&context, 11), selections: vec![] };
    assert!(lineage
        .resolve(Some(&adopted), RelationshipReadHint::SchemaDefault)
        .unwrap()
        .is_none());
    adopted.selections.push((lineage.clone(), exact(&context, 2)));
    assert_eq!(
        lineage
            .resolve(Some(&adopted), RelationshipReadHint::RequireFresh)
            .unwrap()
            .unwrap()
            .holon_id()
            .unwrap(),
        HolonId::Local(id(2))
    );
    assert_eq!(service.topology_reads.load(Ordering::Relaxed), 0);
    assert_eq!(context.lineage_registry().get(&LineageId(id(1))).unwrap(), None);
    let (other, _) = setup();
    adopted.configuration = exact(&other, 11);
    assert!(
        lineage.resolve(Some(&adopted), RelationshipReadHint::SchemaDefault).is_err(),
        "access contexts cannot share EU adoption"
    );
}
#[test]
fn registry_owner_is_disposed_at_space_teardown() {
    let (context, _) = setup();
    let weak = Arc::downgrade(&context.space_manager());
    let lineage = exact(&context, 1).lineage_reference().unwrap();
    lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap();
    context.dispose().unwrap();
    drop(context);
    drop(lineage);
    assert!(weak.upgrade().is_none());
}

#[test]
fn fresh_membership_does_not_force_selection_refresh() {
    let (context, service) = setup();
    let root = exact(&context, 1);
    let lineage = root.lineage_reference().unwrap();
    lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap();
    root.related_holons_with_hint("Example", RelationshipReadHint::RequireFresh).unwrap();
    root.related_holons("Example").unwrap();
    lineage.resolve(None, RelationshipReadHint::SchemaDefault).unwrap();
    assert_eq!(service.membership_reads.load(Ordering::Relaxed), 2);
    assert_eq!(service.topology_reads.load(Ordering::Relaxed), 1);
}

#[test]
fn root_affiliation_fixes_presence_and_absence_and_successors_cannot_author_it() {
    use super::{validate_affiliation_publication as validate, AffiliationPublication::*};
    let (context, _) = setup();
    let eu = exact(&context, 10);
    let other_eu = exact(&context, 20);
    assert!(matches!(validate(FirstRoot, None).unwrap(), EuAffiliation::Unaffiliated));
    let unaffiliated = EuAffiliation::Unaffiliated;
    assert!(
        validate(PublishedRoot(&unaffiliated), Some(&eu)).is_err(),
        "published absence is fixed, including retained Incomplete retries"
    );
    let affiliated = validate(FirstRoot, Some(&eu)).unwrap();
    assert!(validate(PublishedRoot(&affiliated), Some(&eu)).is_ok());
    assert!(validate(PublishedRoot(&affiliated), None).is_err());
    assert!(validate(PublishedRoot(&affiliated), Some(&other_eu)).is_err());
    assert!(
        validate(Successor(&affiliated), Some(&eu)).is_err(),
        "successors do not copy root-only associations"
    );
    assert!(matches!(
        validate(Successor(&affiliated), None).unwrap(),
        EuAffiliation::Affiliated(_)
    ));
    assert!(matches!(
        validate(Successor(&unaffiliated), None).unwrap(),
        EuAffiliation::Unaffiliated
    ));
    assert!(
        validate(FirstRoot, Some(&exact(&context, 11))).is_err(),
        "configuration versions do not denote affiliation"
    );
}
