use crate::RelationshipReadHint;
use core_types::{HolonError, LineageId, LocalId};
use std::collections::{HashMap, HashSet};

/// Exact native evidence. Implementations must propagate acquisition failures and
/// never route topology through selected-version navigation.
pub trait LineageEvidence {
    /// Establishes that the supplied identity is a known lineage-root Create.
    fn validate_root(
        &self,
        root: &LineageId,
        freshness: RelationshipReadHint,
    ) -> Result<(), HolonError>;
    /// Returns immediate successors, including retracted versions.
    fn successors(
        &self,
        id: &LocalId,
        freshness: RelationshipReadHint,
    ) -> Result<Vec<LocalId>, HolonError>;
    /// Returns authoritative immediate predecessors.
    fn predecessors(
        &self,
        id: &LocalId,
        freshness: RelationshipReadHint,
    ) -> Result<Vec<LocalId>, HolonError>;
    /// Reads native Delete evidence; unknown versions are errors.
    fn retracted(&self, id: &LocalId, freshness: RelationshipReadHint) -> Result<bool, HolonError>;
}

fn invalid(message: &str) -> HolonError {
    HolonError::InvalidState(format!("Invalid lineage topology: {message}"))
}

/// Validates native root evidence before selecting a committed exact version.
pub fn calculate_latest_settled(
    evidence: &impl LineageEvidence,
    root: &LineageId,
    freshness: RelationshipReadHint,
) -> Result<Option<LocalId>, HolonError> {
    evidence.validate_root(root, freshness)?;
    select_settled_version(
        root.as_local_id(),
        |id| evidence.successors(id, freshness),
        |id| evidence.predecessors(id, freshness),
        |id| evidence.retracted(id, freshness),
    )
}

/// Pure selection over caller-owned version identities and validated root evidence.
/// Prospective assessment can use a saved/proposed identity enum containing
/// TemporaryId, without fabricating LocalIds or publishing staged state into the
/// committed registry. Required evidence failures propagate unchanged.
pub fn select_settled_version<V: Clone + Eq + std::hash::Hash>(
    root: &V,
    mut successors: impl FnMut(&V) -> Result<Vec<V>, HolonError>,
    mut predecessors: impl FnMut(&V) -> Result<Vec<V>, HolonError>,
    mut retracted: impl FnMut(&V) -> Result<bool, HolonError>,
) -> Result<Option<V>, HolonError> {
    // Iterative DFS distinguishes convergence from a cycle without stack growth.
    let mut visited = HashSet::new();
    let mut active = HashSet::new();
    let mut heads = HashSet::new();
    let mut stack = vec![(root.clone(), false)];
    while let Some((id, exiting)) = stack.pop() {
        if exiting {
            active.remove(&id);
            visited.insert(id);
            continue;
        }
        if active.contains(&id) {
            return Err(invalid("Successor cycle"));
        }
        if visited.contains(&id) {
            continue;
        }
        active.insert(id.clone());
        let next: HashSet<_> = successors(&id)?.into_iter().collect();
        if next.is_empty() {
            heads.insert(id.clone());
        }
        stack.push((id, true));
        stack.extend(next.into_iter().map(|id| (id, false)));
    }
    if heads.is_empty() {
        return Err(invalid("no structural heads"));
    }
    let mut deletes = HashMap::new();
    for head in &heads {
        deletes.insert(head.clone(), retracted(head)?);
    }
    if deletes.values().all(|deleted| *deleted) {
        return Ok(None);
    }

    let mut parents: HashMap<V, HashSet<V>> = HashMap::new();
    let mut frontier = heads;
    while frontier.len() > 1 {
        let previous = frontier.clone();
        let mut common: Option<HashSet<V>> = None;
        for start in &frontier {
            let mut ancestors = HashSet::new();
            let mut path = HashSet::new();
            let mut stack = vec![(start.clone(), false)];
            while let Some((id, exiting)) = stack.pop() {
                if exiting {
                    path.remove(&id);
                    ancestors.insert(id);
                    continue;
                }
                if path.contains(&id) {
                    return Err(invalid("Predecessor cycle"));
                }
                if ancestors.contains(&id) {
                    continue;
                }
                if !visited.contains(&id) {
                    return Err(invalid("ancestry outside observed root"));
                }
                path.insert(id.clone());
                if !parents.contains_key(&id) {
                    let value: HashSet<_> = predecessors(&id)?.into_iter().collect();
                    if (id == *root) != value.is_empty() {
                        return Err(invalid("root or predecessor evidence is inconsistent"));
                    }
                    parents.insert(id.clone(), value);
                }
                stack.push((id.clone(), true));
                stack.extend(parents[&id].iter().cloned().map(|p| (p, false)));
            }
            common = Some(match common {
                None => ancestors,
                Some(set) => set.intersection(&ancestors).cloned().collect(),
            });
        }
        let common = common.unwrap_or_default();
        if common.is_empty() {
            return Err(invalid("no common ancestor"));
        }
        let non_maximal: HashSet<_> = common
            .iter()
            .flat_map(|id| parents[id].iter())
            .filter(|id| common.contains(*id))
            .cloned()
            .collect();
        frontier = common.difference(&non_maximal).cloned().collect();
        if frontier.is_empty() || frontier == previous {
            return Err(invalid("settlement did not retreat"));
        }
    }
    let selected = frontier.into_iter().next().ok_or_else(|| invalid("empty settlement"))?;
    let deleted = match deletes.get(&selected) {
        Some(value) => *value,
        None => retracted(&selected)?,
    };
    Ok((!deleted).then_some(selected))
}
