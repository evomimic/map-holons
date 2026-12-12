//! Freeze physical deletion identities before publication. Saved evidence is scoped
//! to this attempt and is never reused after a rollback.
use super::*;
use crate::persistence_layer::local_removal_bucket;
use core_types::{
    CommitValidationViolation, CommitValidationViolationKind, ValidationSeverity,
    ValidationSubjectPath,
};
use holons_core::core_shared_objects::holon::ValidationState;
use holons_core::core_shared_objects::pending_relationship_deltas::PendingDelta;
use holons_guest_integrity::type_conversions::holon_error_from_wasm_error;
use Failure::Refused;

#[derive(Default)]
pub(super) struct GraphChanges {
    // Presence, including an empty map, distinguishes a delta from a full publication.
    pub(super) additions: HashMap<TemporaryId, BTreeMap<RelationshipName, Vec<HolonReference>>>,
    pub(super) deletions: Vec<(TemporaryId, SmartLink)>,
}

#[derive(Debug)]
enum Failure {
    Refused(&'static str),
    CoordinationRequired,
    Operational(HolonError),
}

impl From<HolonError> for Failure {
    fn from(error: HolonError) -> Self {
        Self::Operational(error)
    }
}

#[derive(Default)]
struct Evidence {
    author: Option<AgentPubKey>,
    buckets: HashMap<(LocalId, RelationshipName), Vec<SmartLink>>,
    versions: HashMap<LocalId, Vec<LocalId>>,
}

impl Evidence {
    fn bucket(
        &mut self,
        source: &LocalId,
        name: &RelationshipName,
    ) -> Result<&[SmartLink], Failure> {
        let entry = self.buckets.entry((source.clone(), name.clone()));
        Ok(match entry {
            std::collections::hash_map::Entry::Occupied(value) => value.into_mut(),
            std::collections::hash_map::Entry::Vacant(slot) => {
                let author = match &self.author {
                    Some(author) => author,
                    None => self.author.insert(
                        agent_info().map_err(holon_error_from_wasm_error)?.agent_initial_pubkey,
                    ),
                };
                slot.insert(
                    local_removal_bucket(source, name, author)?
                        .ok_or(Failure::CoordinationRequired)?,
                )
            }
        })
    }

    fn anchors(&mut self, id: &LocalId, binding: TargetBinding) -> Result<Vec<LocalId>, Failure> {
        if binding == TargetBinding::Version {
            return Ok(vec![id.clone()]);
        }
        if !self.versions.contains_key(id) {
            self.versions.insert(id.clone(), relationship_source_versions(id)?);
        }
        Ok(self.versions[id].clone())
    }
}

/// A set member has exactly one occurrence-free physical representative.
/// Never treat an occurrence (including a historical key index) as a set member.
fn unique_member<'a>(
    links: &'a [SmartLink],
    target: &LocalId,
) -> Result<Option<&'a SmartLink>, Failure> {
    let id = HolonId::Local(target.clone());
    let mut matches = links.iter().filter(|link| link.target_id == id);
    let first = matches.next();
    if first.is_some_and(|link| link.occurrence_id.is_some()) || matches.next().is_some() {
        return Err(Refused("Ambiguous or occurrence-specific SmartLink removal"));
    }
    Ok(first)
}

/// Returns the identity that can match a pre-existing anchor. A new root or a
/// new exact version cannot match any already-published Version target.
fn existing_anchor(
    target: &HolonReference,
    binding: TargetBinding,
    roots: &mut LineageRoots<'_>,
    metrics: &mut CommitPerformanceMetrics,
) -> Result<Option<LocalId>, Failure> {
    let id = match target {
        HolonReference::Staged(staged) => match staged.staged_state()? {
            StagedState::ForCreate => return Ok(None),
            StagedState::ForUpdateNewVersion if binding == TargetBinding::Version => {
                return Ok(None)
            }
            StagedState::ForUpdate
            | StagedState::ForUpdateGraphOnly
            | StagedState::ForUpdateNewVersion => {
                staged.versioned_source_id()?.ok_or(Refused("Missing saved target anchor"))?
            }
            StagedState::Committed(id) => id,
            StagedState::Abandoned => return Err(Refused("Abandoned replacement target")),
        },
        _ => match target.holon_id()? {
            HolonId::Local(id) => id,
            _ => return Err(Refused("Removal and replacement require local endpoints")),
        },
    };
    Ok(Some(materialize_target_binding(&id, binding, roots, metrics)?))
}

/// Directional identities for one declared bucket, resolved under its exact governor.
struct RemovalScope<'a> {
    source: &'a LocalId,
    name: RelationshipName,
    inverse_name: RelationshipName,
    inverse_target: LocalId,
    forward_binding: TargetBinding,
    inverse_binding: TargetBinding,
}

struct Pair {
    forward: SmartLink,
    inverse: SmartLink,
    shared: bool,
}

struct CollectionChange {
    delta: PendingDelta,
    collection: holons_core::HolonCollectionHandle,
    touched: bool,
}

#[derive(Default)]
struct CollectionPlan {
    additions: Vec<HolonReference>,
    removals: Vec<Pair>,
}

impl Evidence {
    fn plan_collection(
        &mut self,
        source: &RelationshipCommitSource,
        name: &RelationshipName,
        change: CollectionChange,
        facts: &mut RelationshipDescriptorFacts,
        roots: &mut LineageRoots<'_>,
        metrics: &mut CommitPerformanceMetrics,
    ) -> Result<CollectionPlan, Failure> {
        let CollectionChange { delta, collection, touched } = change;
        let collection = commit_collection_snapshot(&collection)?;
        let mut plan = CollectionPlan::default();
        let mut unmatched = delta.added;
        for member in collection.get_members() {
            let identity = PendingRelationshipTarget::for_reference(member);
            if unmatched.remove(&identity) {
                plan.additions.push(member.clone());
            }
        }
        if !touched || !unmatched.is_empty() {
            return Err(Refused("Relationship delta does not match the staged collection"));
        }
        // A repeated removal followed by a single re-add can cancel both
        // target sets while still changing multiplicity. Preserve that warning.
        let warning_only = delta.repeated_occurrence && plan.additions.is_empty();
        if delta.removed.is_empty() && !warning_only {
            return Ok(plan);
        }
        if collection.occurrence_ids().is_some() {
            return Err(Refused("Removal requires unambiguous set membership"));
        }
        let members = collection.get_members();
        let declaration = match source.declared_relationship(name) {
            Err(HolonError::DescriptorDeclarationNotFound { .. }) => {
                return Err(Refused("Removal requires a declared relationship"))
            }
            result => result?,
        };
        let inverse = declaration.required_inverse()?;
        if declaration.is_definitional()?
            || declaration.is_ordered()?
            || declaration.allows_duplicates()?
            || inverse.is_ordered()?
            || inverse.allows_duplicates()?
        {
            return Err(Refused(
                "Graph removal requires unordered, duplicate-disallowing mutable membership",
            ));
        }
        let entry = facts.for_relationship(source.governing_descriptor()?, name);
        let inverse_name = relationship_inverse_name(source, name, entry, metrics)?;
        let (forward_binding, inverse_binding) =
            relationship_target_bindings(source, name, entry, metrics)?;
        let inverse_target =
            materialize_target_binding(source.source_local_id(), inverse_binding, roots, metrics)?;
        let mut retained = HashMap::new();
        for member in members {
            if let Some(anchor) = existing_anchor(member, forward_binding, roots, metrics)? {
                if retained.insert(anchor, member).is_some() {
                    return Err(Refused("Multiple retained members have the same target anchor"));
                }
            }
        }
        if delta.repeated_occurrence {
            let bucket = self.bucket(source.source_local_id(), name)?;
            for anchor in retained.keys() {
                unique_member(bucket, anchor)?;
            }
        }
        let scope = RemovalScope {
            source: source.source_local_id(),
            name: name.clone(),
            inverse_name,
            inverse_target,
            forward_binding,
            inverse_binding,
        };
        let mut seen = HashSet::new();
        for removed in &delta.removed {
            let PendingRelationshipTarget::Saved(HolonId::Local(target)) = removed else {
                return Err(Refused("Removal requires an exact local saved target"));
            };
            let anchor = materialize_target_binding(target, forward_binding, roots, metrics)?;
            if !seen.insert(anchor.clone()) {
                return Err(Refused("Multiple removals identify the same anchor"));
            }
            if let Some(member) = retained.get(&anchor) {
                // A binding-equivalent remove/add has no physical effect in either direction.
                plan.additions.retain(|reference| reference != *member);
                continue;
            }
            if let Some(pair) = self.select_pair(&scope, &anchor, delta.repeated_occurrence)? {
                plan.removals.push(pair);
            }
        }
        Ok(plan)
    }

    /// The forward row is authoritative. An absent set member authorizes no
    /// deletes, even if another source version still supports a shared inverse.
    fn select_pair(
        &mut self,
        scope: &RemovalScope<'_>,
        anchor: &LocalId,
        repeated: bool,
    ) -> Result<Option<Pair>, Failure> {
        let forward = unique_member(self.bucket(scope.source, &scope.name)?, anchor)?.cloned();
        let shared = scope.inverse_binding == TargetBinding::Lineage;
        if forward.is_none() && shared {
            return Ok(None);
        }
        // A conservative add/add/remove may have no saved effect. Never use
        // that summary to delete a live occurrence.
        if repeated && forward.is_some() {
            return Err(Refused("Repeated occurrences do not identify an exact removal"));
        }
        let mut paired = None;
        // The current codec can place the inverse on any exact version of a
        // Lineage-bound target. A single matching physical anchor is required.
        for id in self.anchors(anchor, scope.forward_binding)? {
            if let Some(link) =
                unique_member(self.bucket(&id, &scope.inverse_name)?, &scope.inverse_target)?
            {
                if paired.replace(link.clone()).is_some() {
                    return Err(Refused("Multiple inverse anchors match the removal"));
                }
            }
        }
        match (forward, paired) {
            (Some(forward), Some(inverse)) => Ok(Some(Pair { forward, inverse, shared })),
            (None, None) => Ok(None),
            _ => Err(Refused("Cannot establish both sides of the relationship")),
        }
    }
}

impl GraphChanges {
    pub(super) fn prepare(
        &mut self,
        context: &Arc<TransactionContext>,
        candidates: &[StagedReference],
        facts: &mut RelationshipDescriptorFacts,
        roots: &mut LineageRoots<'_>,
        metrics: &mut CommitPerformanceMetrics,
    ) -> Result<Option<CommitValidationViolation>, HolonError> {
        let mut evidence = Evidence::default();
        let mut pairs = Vec::new();
        for candidate in candidates {
            if candidate.staged_state()? != StagedState::ForUpdateGraphOnly {
                continue;
            }
            let additions = self.additions.entry(candidate.temporary_id()).or_default();
            let handle = candidate.get_holon_to_commit(context)?;
            let (source, changes) = {
                let guard =
                    handle.read().map_err(|e| HolonError::FailedToAcquireLock(e.to_string()))?;
                let Holon::Staged(staged) = &*guard else {
                    return Err(HolonError::InvalidType("Expected staged graph update".into()));
                };
                let source = RelationshipCommitSource {
                    source_local_id: staged.get_versioned_source_id()?,
                    source_reference: candidate.into(),
                    source_key: staged.key(),
                    governing_descriptor: Default::default(),
                    schema: Default::default(),
                };
                let changes = staged
                    .pending_relationship_deltas()
                    .iter()
                    .map(|(name, delta)| {
                        Ok((
                            name.clone(),
                            CollectionChange {
                                delta: delta.clone(),
                                collection: staged.get_staged_relationship(name)?,
                                touched: staged.touched_relationship_names().contains(name),
                            },
                        ))
                    })
                    .collect::<Result<Vec<_>, HolonError>>()?;
                (source, changes)
            };
            for (name, change) in changes {
                let plan =
                    match evidence.plan_collection(&source, &name, change, facts, roots, metrics) {
                        Ok(plan) => plan,
                        Err(error) => return reject(candidate, &name, error),
                    };
                pairs.extend(plan.removals.into_iter().map(|pair| (candidate, pair)));
                if !plan.additions.is_empty() {
                    additions.insert(name, plan.additions);
                }
            }
        }

        // Evaluate shared support against all accepted changes, independent of
        // Nursery iteration order. Only a final loss of support deletes the inverse.
        let removed: HashSet<_> =
            pairs.iter().map(|(_, p)| p.forward.smartlink_id.clone()).collect();
        let mut assessed = HashSet::new();
        let mut inverses = Vec::new();
        for (candidate, pair) in pairs {
            if assessed.insert(pair.inverse.smartlink_id.clone()) {
                let supported = if pair.shared {
                    match self.has_support(
                        &pair,
                        &removed,
                        &mut evidence,
                        candidates,
                        roots,
                        metrics,
                    ) {
                        Ok(value) => value,
                        Err(error) => {
                            return reject(candidate, &pair.forward.relationship_name, error)
                        }
                    }
                } else {
                    false
                };
                if !supported {
                    inverses.push((candidate.temporary_id(), pair.inverse));
                }
            }
            self.deletions.push((candidate.temporary_id(), pair.forward));
        }
        self.deletions.extend(inverses);
        Ok(None)
    }

    fn has_support(
        &self,
        pair: &Pair,
        removed: &HashSet<core_types::SmartLinkId>,
        evidence: &mut Evidence,
        candidates: &[StagedReference],
        roots: &mut LineageRoots<'_>,
        metrics: &mut CommitPerformanceMetrics,
    ) -> Result<bool, Failure> {
        let name = &pair.forward.relationship_name;
        let root = pair.inverse.target_id.local_id();
        let versions = evidence.anchors(root, TargetBinding::Lineage)?;
        if !versions.contains(&pair.forward.source_id) {
            return Err(Refused("Incomplete source lineage evidence"));
        }
        for version in &versions {
            if let Some(link) =
                unique_member(evidence.bucket(version, name)?, pair.forward.target_id.local_id())?
            {
                if !removed.contains(&link.smartlink_id) {
                    return Ok(true);
                }
            }
        }
        for candidate in candidates {
            if !candidate.versioned_source_id()?.is_some_and(|id| versions.contains(&id)) {
                continue;
            }
            let members = match candidate.staged_state()? {
                StagedState::ForUpdateGraphOnly => {
                    let Some(added) = self.additions[&candidate.temporary_id()].get(name) else {
                        continue;
                    };
                    added.clone()
                }
                StagedState::ForUpdateNewVersion => {
                    candidate.related_holons(name.clone())?.read()?.get_members().clone()
                }
                _ => continue,
            };
            for member in members {
                // The inverse source is still the exact authored target in this codec.
                let id = existing_anchor(&member, TargetBinding::Version, roots, metrics)?;
                if id.as_ref() == Some(&pair.inverse.source_id) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

fn reject(
    candidate: &StagedReference,
    name: &RelationshipName,
    error: Failure,
) -> Result<Option<CommitValidationViolation>, HolonError> {
    let (kind, reason) = match error {
        Failure::Operational(error) => return Err(error),
        Failure::CoordinationRequired => (
            CommitValidationViolationKind::RelationshipCoordinationRequired,
            "Removal requires authority over both local buckets",
        ),
        Refused(reason) => (
            CommitValidationViolationKind::RuleViolation {
                code: "UnsupportedRelationshipRemoval".into(),
            },
            reason,
        ),
    };
    let finding = CommitValidationViolation {
        kind,
        rule_key: None,
        severity: ValidationSeverity::Error,
        subject: ValidationSubjectPath::Holon {
            holon_identity: candidate.full_reference_id_string(),
        },
        descriptor_identity: None,
        message: format!("{name}: {reason}"),
    };
    candidate.replace_validation_outcome(ValidationState::Invalid, vec![finding.clone()])?;
    Ok(Some(finding))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(id: u8, source: u8, target: u8) -> SmartLink {
        SmartLink {
            smartlink_id: LocalId(vec![id]).into(),
            source_id: LocalId(vec![source]),
            target_id: HolonId::Local(LocalId(vec![target])),
            relationship_name: "Member".to_relationship_name(),
            canonical_key: CanonicalKey::new("key").unwrap(),
            occurrence_id: None,
            relationship_property_values: PropertyMap::new(),
            target_property_values: PropertyMap::new(),
        }
    }

    fn scope(source: &LocalId) -> RemovalScope<'_> {
        RemovalScope {
            source,
            name: "Member".to_relationship_name(),
            inverse_name: "Reverse".to_relationship_name(),
            inverse_target: source.clone(),
            forward_binding: TargetBinding::Version,
            inverse_binding: TargetBinding::Version,
        }
    }

    fn inverse(id: u8, from: u8, to: u8) -> SmartLink {
        SmartLink { relationship_name: "Reverse".to_relationship_name(), ..link(id, from, to) }
    }

    #[test]
    fn either_direction_can_require_occurrence_aware_editing() -> Result<(), HolonError> {
        for (ordered, duplicates) in [(true, false), (false, true)] {
            for on_inverse in [false, true] {
                let [source, _, _] = super::super::tests::relationship_sources()?;
                let name = "Forward".to_relationship_name();
                let declared = source.declared_relationship(&name)?;
                let inverse = declared.required_inverse()?;
                for (mut direction, affected) in
                    [(declared.holon().clone(), !on_inverse), (inverse.holon().clone(), on_inverse)]
                {
                    direction.with_property_value(CorePropertyTypeName::IsDefinitional, false)?;
                    direction.with_property_value(
                        CorePropertyTypeName::IsOrdered,
                        affected && ordered,
                    )?;
                    direction.with_property_value(
                        CorePropertyTypeName::AllowsDuplicates,
                        affected && duplicates,
                    )?;
                }
                let change = CollectionChange {
                    touched: true,
                    collection: holons_core::HolonCollectionHandle::from_owned(
                        holons_core::core_shared_objects::HolonCollection::new_staged(),
                    ),
                    delta: PendingDelta {
                        removed: [PendingRelationshipTarget::Saved(HolonId::Local(LocalId(vec![
                            3,
                        ])))]
                        .into(),
                        ..Default::default()
                    },
                };
                let mut evidence = Evidence::default();
                let result = evidence.plan_collection(
                    &source,
                    &name,
                    change,
                    &mut RelationshipDescriptorFacts::default(),
                    &mut LineageRoots::new(&CommitPublications::default()),
                    &mut CommitPerformanceMetrics::default(),
                );
                assert!(
                    matches!(result, Err(Refused(_))),
                    "ordered={ordered}, inverse={on_inverse}, failure={:?}",
                    result.err()
                );
                assert!(evidence.buckets.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn graph_plan_selects_only_net_additions_and_the_removed_pair() -> Result<(), HolonError> {
        let [source, retained, added] = super::super::tests::relationship_sources()?;
        let name = "Forward".to_relationship_name();
        let declared = source.declared_relationship(&name)?;
        let inverse_type = declared.required_inverse()?;
        for mut direction in [declared.holon().clone(), inverse_type.holon().clone()] {
            direction.with_property_value(CorePropertyTypeName::IsDefinitional, false)?;
            direction.with_property_value(CorePropertyTypeName::IsOrdered, false)?;
            direction.with_property_value(CorePropertyTypeName::AllowsDuplicates, false)?;
            direction.with_property_value(
                CorePropertyTypeName::TargetBinding,
                base_types::MapEnumValue("Version".into()),
            )?;
        }
        let mut collection = holons_core::HolonCollection::new_staged();
        collection.add_reference_with_key(None, &retained.source_reference)?;
        collection.add_reference_with_key(None, &added.source_reference)?;
        let mut forward = link(1, 1, 4);
        forward.relationship_name = name.clone();
        let reverse = inverse(2, 4, 1);
        let mut evidence = Evidence::default();
        for row in [&forward, &reverse] {
            evidence
                .buckets
                .insert((row.source_id.clone(), row.relationship_name.clone()), vec![row.clone()]);
        }
        let change = CollectionChange {
            touched: true,
            collection: holons_core::HolonCollectionHandle::from_owned(collection),
            delta: PendingDelta {
                added: [PendingRelationshipTarget::for_reference(&added.source_reference)].into(),
                removed: [PendingRelationshipTarget::Saved(forward.target_id.clone())].into(),
                repeated_occurrence: false,
            },
        };
        let plan = evidence
            .plan_collection(
                &source,
                &name,
                change,
                &mut RelationshipDescriptorFacts::default(),
                &mut LineageRoots::new(&CommitPublications::default()),
                &mut CommitPerformanceMetrics::default(),
            )
            .expect("valid set replacement");
        assert_eq!(plan.additions, vec![added.source_reference]);
        assert_eq!(plan.removals.len(), 1);
        assert_eq!(plan.removals[0].forward, forward);
        assert_eq!(plan.removals[0].inverse, reverse);
        Ok(())
    }

    #[test]
    fn version_pair_preserves_predecessor_and_rejects_missing_or_ambiguous_effects() {
        let source = LocalId(vec![2]);
        let target = LocalId(vec![3]);
        let scope = scope(&source);
        let mut evidence = Evidence::default();
        let forward = link(1, 2, 3);
        let predecessor = inverse(2, 3, 1);
        let exact = inverse(3, 3, 2);
        evidence.buckets.insert((source.clone(), scope.name.clone()), vec![forward.clone()]);
        let bucket = (target.clone(), scope.inverse_name.clone());
        evidence.buckets.insert(bucket.clone(), vec![predecessor.clone(), exact.clone()]);
        let Ok(Some(pair)) = evidence.select_pair(&scope, &target, false) else {
            panic!("expected the exact version pair")
        };
        assert_eq!(pair.forward, forward);
        assert_eq!(pair.inverse, exact);
        assert!(!pair.shared);
        assert!(matches!(evidence.select_pair(&scope, &target, true), Err(Refused(_))));
        for rows in [vec![predecessor], vec![exact.clone(), inverse(4, 3, 2)]] {
            evidence.buckets.insert(bucket.clone(), rows);
            assert!(matches!(evidence.select_pair(&scope, &target, false), Err(Refused(_))));
        }
    }

    #[test]
    fn lineage_forward_requires_one_exact_inverse_anchor() {
        let source = LocalId(vec![1]);
        let root = LocalId(vec![2]);
        let version = LocalId(vec![3]);
        let mut scope = scope(&source);
        scope.forward_binding = TargetBinding::Lineage;
        let mut evidence = Evidence::default();
        evidence.versions.insert(root.clone(), vec![root.clone(), version.clone()]);
        evidence.buckets.insert((source.clone(), scope.name.clone()), vec![link(1, 1, 2)]);
        let root_bucket = (root.clone(), scope.inverse_name.clone());
        evidence.buckets.insert(root_bucket.clone(), vec![]);
        evidence.buckets.insert((version, scope.inverse_name.clone()), vec![inverse(2, 3, 1)]);
        assert!(
            matches!(evidence.select_pair(&scope,&root,false), Ok(Some(pair)) if pair.inverse == inverse(2,3,1))
        );
        evidence.buckets.insert(root_bucket, vec![inverse(3, 2, 1)]);
        assert!(matches!(evidence.select_pair(&scope, &root, false), Err(Refused(_))));
    }

    #[test]
    fn absent_set_member_never_deletes_shared_evidence_even_with_a_multiplicity_warning() {
        let source = LocalId(vec![2]);
        let target = LocalId(vec![3]);
        let mut scope = scope(&source);
        let mut evidence = Evidence::default();
        evidence.buckets.insert((source.clone(), scope.name.clone()), vec![]);
        let bucket = (target.clone(), scope.inverse_name.clone());
        evidence.buckets.insert(bucket.clone(), vec![]);
        assert!(matches!(evidence.select_pair(&scope, &target, true), Ok(None)));
        scope.inverse_binding = TargetBinding::Lineage;
        scope.inverse_target = LocalId(vec![1]);
        evidence.buckets.insert(bucket, vec![inverse(1, 3, 1)]);
        assert!(matches!(evidence.select_pair(&scope, &target, false), Ok(None)));
    }

    #[test]
    fn removal_requires_one_occurrence_free_link_and_ignores_unrelated_targets() {
        let target = LocalId(vec![2]);
        let member = link(1, 1, 2);
        let mut index = link(2, 1, 2);
        index.occurrence_id = Some(owns_key_index_occurrence_id(&"historical".into()));
        assert!(matches!(unique_member(&[link(3, 1, 3)], &target), Ok(None)));
        assert!(
            matches!(unique_member(&[link(3,1,3), member.clone()], &target), Ok(Some(found)) if found == &member)
        );
        for rows in [
            vec![index.clone()],
            vec![member.clone(), index],
            vec![member.clone(), link(4, 1, 2)],
            vec![link(4, 1, 2), member],
        ] {
            assert!(matches!(unique_member(&rows, &target), Err(Refused(_))));
        }
    }

    #[test]
    fn shared_inverse_counts_only_surviving_saved_support_in_either_order() {
        let first = link(1, 1, 3);
        let second = link(2, 2, 3);
        let pair = Pair { forward: first.clone(), inverse: link(3, 3, 1), shared: true };
        let mut evidence = Evidence::default();
        for row in [&first, &second] {
            evidence
                .buckets
                .insert((row.source_id.clone(), row.relationship_name.clone()), vec![row.clone()]);
        }
        for order in [[&first, &second], [&second, &first]] {
            evidence.versions.insert(
                first.source_id.clone(),
                order.iter().map(|row| row.source_id.clone()).collect(),
            );
            let mut removed = HashSet::new();
            for row in order {
                removed.insert(row.smartlink_id.clone());
                let result = GraphChanges::default().has_support(
                    &pair,
                    &removed,
                    &mut evidence,
                    &[],
                    &mut LineageRoots::new(&CommitPublications::default()),
                    &mut CommitPerformanceMetrics::default(),
                );
                assert!(matches!(result, Ok(supported) if supported == (removed.len()==1)));
            }
        }
    }
}
