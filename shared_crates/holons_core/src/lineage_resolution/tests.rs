use super::*;
use crate::RelationshipReadHint;
use core_types::{HolonError, LineageId, LocalId};
use std::collections::{HashMap, HashSet};
pub(super) fn id(n: u8) -> LocalId {
    LocalId(vec![n; 39])
}
#[derive(Debug, Default)]
pub(super) struct Graph {
    next: HashMap<LocalId, Vec<LocalId>>,
    previous: HashMap<LocalId, Vec<LocalId>>,
    pub(super) deleted: HashSet<LocalId>,
    pub(super) failed: Option<LocalId>,
}
impl Graph {
    pub(super) fn new(edges: &[(u8, u8)]) -> Self {
        let mut graph = Self::default();
        graph.next.insert(id(1), vec![]);
        for (a, b) in edges {
            graph.next.entry(id(*a)).or_default().push(id(*b));
            graph.next.entry(id(*b)).or_default();
            graph.previous.entry(id(*b)).or_default().push(id(*a));
        }
        graph
    }
    fn select(&self) -> Result<Option<LocalId>, HolonError> {
        calculate_latest_settled(self, &LineageId(id(1)), RelationshipReadHint::RequireFresh)
    }
    fn check(&self, id: &LocalId) -> Result<(), HolonError> {
        if self.failed.as_ref() == Some(id) {
            Err(HolonError::ServiceNotAvailable("evidence read failed".into()))
        } else {
            Ok(())
        }
    }
}
impl LineageEvidence for Graph {
    fn validate_root(&self, root: &LineageId, _: RelationshipReadHint) -> Result<(), HolonError> {
        if self.next.contains_key(root.as_local_id()) {
            Ok(())
        } else {
            Err(HolonError::HolonNotFound("root".into()))
        }
    }
    fn successors(
        &self,
        id: &LocalId,
        _: RelationshipReadHint,
    ) -> Result<Vec<LocalId>, HolonError> {
        self.check(id)?;
        Ok(self.next.get(id).cloned().unwrap_or_default())
    }
    fn predecessors(
        &self,
        id: &LocalId,
        _: RelationshipReadHint,
    ) -> Result<Vec<LocalId>, HolonError> {
        self.check(id)?;
        Ok(self.previous.get(id).cloned().unwrap_or_default())
    }
    fn retracted(&self, id: &LocalId, _: RelationshipReadHint) -> Result<bool, HolonError> {
        self.check(id)?;
        Ok(self.deleted.contains(id))
    }
}
#[test]
fn settlement_matrix_and_order_independence() {
    for (edges, expected) in [
        (vec![], 1),
        (vec![(1, 2), (2, 3)], 3),
        (vec![(1, 2), (1, 3)], 1),
        (vec![(1, 2), (1, 3), (2, 4), (3, 4)], 4),
        (vec![(1, 2), (1, 3), (2, 4), (3, 4), (2, 5), (3, 5)], 1),
        (vec![(1, 2), (2, 3), (2, 4), (3, 5), (4, 5), (3, 6), (4, 6)], 2),
    ] {
        assert_eq!(Graph::new(&edges).select().unwrap(), Some(id(expected)));
        let mut reversed = Graph::new(&edges.iter().rev().copied().collect::<Vec<_>>());
        for list in reversed.next.values_mut() {
            list.reverse();
            list.extend(list.clone());
        }
        assert_eq!(reversed.select().unwrap(), Some(id(expected)));
    }
}
#[test]
fn retraction_is_availability_gate_without_predecessor_promotion() {
    let mut graph = Graph::new(&[(1, 2), (2, 3)]);
    graph.deleted.insert(id(3));
    assert_eq!(graph.select().unwrap(), None);
    let mut graph = Graph::new(&[(1, 2), (1, 3)]);
    graph.deleted.insert(id(3));
    assert_eq!(graph.select().unwrap(), Some(id(1)));
    graph.deleted.insert(id(1));
    assert_eq!(graph.select().unwrap(), None);
    graph.deleted.remove(&id(1));
    graph.deleted.insert(id(2));
    assert_eq!(graph.select().unwrap(), None);
}
#[test]
fn unknown_root_cycles_malformed_ancestry_and_read_failures_are_errors() {
    assert!(Graph::default().select().is_err());
    assert!(Graph::new(&[(1, 2), (2, 1)]).select().is_err());
    let mut graph = Graph::new(&[(1, 2), (1, 3)]);
    graph.previous.insert(id(2), vec![id(2)]);
    assert!(graph.select().is_err());
    graph.previous.insert(id(2), vec![id(8)]);
    assert!(graph.select().is_err());
    graph.previous.insert(id(2), vec![]);
    assert!(graph.select().is_err());
    let mut graph = Graph::new(&[(1, 2), (1, 3)]);
    graph.failed = Some(id(3));
    assert!(graph.select().is_err());
}

#[test]
fn prospective_selection_keeps_temporary_and_committed_identities_distinct() {
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    enum Version {
        Saved(LocalId),
        Proposed(core_types::TemporaryId),
    }
    let root = Version::Saved(id(1));
    let proposed = Version::Proposed(core_types::TemporaryId(uuid::Uuid::from_u128(2)));
    let selected = select_settled_version(
        &root,
        |v| Ok(if v == &root { vec![proposed.clone()] } else { vec![] }),
        |v| Ok(if v == &proposed { vec![root.clone()] } else { vec![] }),
        |_| Ok(false),
    )
    .unwrap();
    assert_eq!(selected, Some(proposed));
    // The committed registry accepts Option<LocalId>, never a proposed identity.
}
