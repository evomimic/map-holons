//! Admission against the exact saved state that an update proposes to change.
use super::support::path;
use crate::{diagnostics::finding, ValidationCollector};
use core_types::{CommitValidationViolationKind, HolonError, HolonId, RelationshipName};
use holons_core::{
    core_shared_objects::{holon::StagedState, transactions::TransactionContext, Holon},
    descriptors::{
        resolve_describing_type, ComputedEffectiveSchema, RelationshipDescriptor, TargetBinding,
    },
    DescribingTypeResolution, HolonReference, ReadableHolon, SmartReference, StagedReference,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use type_names::CoreRelationshipTypeName as R;

#[derive(Default)]
pub(crate) struct SavedUpdates<'a> {
    sources: BTreeMap<Vec<u8>, (SmartReference, Vec<&'a StagedReference>)>,
    pub(super) governors: HashMap<HolonReference, HolonReference>,
}

/// A Nursery is scoped to one Space. Compare the constructor's saved predecessor
/// as a bound reference before grouping by the full local identity in that Space.
pub(crate) fn group_updates<'a>(
    context: &Arc<TransactionContext>,
    candidates: &'a [StagedReference],
) -> Result<SavedUpdates<'a>, HolonError> {
    let predecessor = R::Predecessor.as_relationship_name();
    let mut groups = SavedUpdates::default();
    for candidate in candidates {
        holons_core::assert_reference_transaction_compatible(&candidate.into(), context)?;
        let rc = candidate.get_holon_to_commit(context)?;
        let holon =
            rc.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
        let Holon::Staged(staged) = &*holon else {
            return Err(HolonError::InvalidType("Expected a staged candidate".into()));
        };
        if !matches!(
            staged.staged_state(),
            StagedState::ForUpdate
                | StagedState::ForUpdateGraphOnly
                | StagedState::ForUpdateNewVersion
        ) {
            continue;
        }
        let local_id = staged.get_versioned_source_id()?;
        let source = SmartReference::new_from_id(
            context.space_read_handle(),
            HolonId::Local(local_id.clone()),
        );
        let collection = staged.get_staged_relationship(&predecessor)?;
        let collection = collection.read().map_err(|error| {
            HolonError::FailedToAcquireLock(format!("Reading staged Predecessor: {error}"))
        })?;
        let exact_source = matches!(
            collection.get_members().as_slice(),
            [HolonReference::Smart(reference)] if reference == &source
        );
        let touched = staged.touched_relationship_names().contains(&predecessor);
        if !exact_source || touched {
            return Err(HolonError::InvalidState(format!(
                "Candidate {} requires one untouched Predecessor naming saved source {}; \
                 observed Predecessor {:?}, touched={touched}",
                candidate.reference_id_string(),
                HolonReference::from(source.clone()).full_reference_id_string(),
                collection
                    .get_members()
                    .iter()
                    .map(HolonReference::reference_id_string)
                    .collect::<Vec<_>>(),
            )));
        }
        groups.sources.entry(local_id.0).or_insert_with(|| (source, Vec::new())).1.push(candidate);
    }
    for (_, participants) in groups.sources.values_mut() {
        participants.sort_by_key(|candidate| candidate.temporary_id());
    }
    Ok(groups)
}

/// Duplicate updates reject even when neither candidate intends to write.
pub(crate) fn reject_duplicate_updates(
    context: &Arc<TransactionContext>,
    groups: &SavedUpdates<'_>,
    collector: &mut ValidationCollector,
) -> Result<bool, HolonError> {
    let mut rejected = false;
    for (source, participants) in groups.sources.values() {
        let committed = context.committed_source_registration(source.holon_id().local_id())?;
        if participants.len() == 1 && committed.is_none() {
            continue;
        }
        rejected = true;
        let ids = participants
            .iter()
            .map(|candidate| candidate.reference_id_string())
            .chain(committed.map(|id| format!("Committed TemporaryId={id}")))
            .collect::<Vec<_>>()
            .join(", ");
        for candidate in participants {
            rule_violation(
                collector,
                &HolonReference::from(*candidate),
                "DuplicateSavedSource",
                format!(
                    "Saved source {} has multiple staged candidates: {ids}.",
                    HolonReference::from(source.clone()).full_reference_id_string()
                ),
            );
        }
    }
    Ok(rejected)
}

struct FixedRelationship {
    name: RelationshipName,
    target_binding: Result<TargetBinding, HolonError>,
    declaration: RelationshipDescriptor,
}

struct SavedLifecyclePolicy {
    versioning: Result<bool, HolonError>,
    fixed: Vec<FixedRelationship>,
    defects: Vec<String>,
}

impl SavedLifecyclePolicy {
    fn prepare(schema: &ComputedEffectiveSchema) -> Result<Self, HolonError> {
        let mut fixed = Vec::new();
        let mut defects = Vec::new();
        let restored = schema.restored_relationships().map(|facts| {
            facts.iter().map(|fact| (fact.identity.as_str(), fact)).collect::<HashMap<_, _>>()
        });
        for occurrence in schema.contributions(R::InstanceRelationships) {
            let declaration = RelationshipDescriptor::from_holon(occurrence.member.clone());
            let prepared = if let Some(index) = &restored {
                let identity = occurrence.member.full_reference_id_string();
                match index.get(identity.as_str()) {
                    Some(fact) if fact.updateable => Some(*fact),
                    _ => {
                        defects.push(format!(
                            "Missing prepared declared lifecycle facts for {identity}."
                        ));
                        continue;
                    }
                }
            } else {
                None
            };
            let name = match prepared {
                Some(fact) => fact.name.clone(),
                None => declaration.base_relationship_name()?,
            };
            // Exact governor continuity is established before package construction.
            if name == R::DescribedBy.as_relationship_name() {
                continue;
            }
            let policy = match prepared {
                Some(fact) => fact.membership_fixed_at_first_commit(),
                None => declaration.prepare_declared_membership_fixed()?,
            };
            match policy {
                Ok(false) => {}
                Ok(true) => fixed.push(FixedRelationship {
                    name,
                    target_binding: match prepared {
                        Some(fact) => fact.target_binding(),
                        None => declaration.prepare_target_binding()?,
                    },
                    declaration,
                }),
                Err(error) => defects.push(format!("{name}: {error}")),
            }
        }
        Ok(Self { versioning: schema.prepare_instance_versioning_allowed()?, fixed, defects })
    }
}

/// Counts saved membership requests separately from candidate snapshots and cache misses.
#[derive(Default)]
pub(crate) struct SavedReads(BTreeMap<RelationshipName, (usize, usize)>);

impl SavedReads {
    fn record(&mut self, name: RelationshipName, members: usize) {
        let counts = self.0.entry(name).or_default();
        counts.0 += 1;
        counts.1 += members;
    }

    pub(super) fn observe(self, observer: &mut impl FnMut(crate::AssessmentEvent)) {
        for (name, (requests, members)) in self.0 {
            observer(crate::AssessmentEvent::PreparationEdge {
                role: "SavedLifecycle",
                edge: name.to_string(),
                requests,
                members,
            });
        }
    }
}

/// Establish the authoritative governor before allowing it to drive package discovery.
pub(crate) fn resolve_governors(
    groups: &mut SavedUpdates<'_>,
    collector: &mut ValidationCollector,
) -> Result<SavedReads, HolonError> {
    let mut reads = SavedReads::default();
    let governors = &mut groups.governors;
    for (source, candidates) in groups.sources.values() {
        let subject = HolonReference::from(candidates[0]);
        let saved = HolonReference::from(source.clone());
        let governing = resolve_describing_type(&saved)?;
        reads.record(
            R::DescribedBy.as_relationship_name(),
            match &governing {
                DescribingTypeResolution::Unique(_) => 1,
                DescribingTypeResolution::Missing => 0,
                DescribingTypeResolution::Multiple(members) => members.len(),
            },
        );
        let candidate_governor = resolve_describing_type(&subject)?;
        let DescribingTypeResolution::Unique(governor) = governing else {
            rule_violation(
                collector,
                &subject,
                "GoverningDescriptorContinuity",
                "The saved source does not have exactly one governing descriptor.".into(),
            );
            continue;
        };
        let exact_governor = match candidate_governor {
            DescribingTypeResolution::Unique(proposed) => {
                governor.relationship_target_identity(TargetBinding::Version)?
                    == proposed.relationship_target_identity(TargetBinding::Version)?
            }
            _ => false,
        };
        if !exact_governor {
            rule_violation(
                collector,
                &subject,
                "GoverningDescriptorContinuity",
                format!(
                    "This update must retain the exact saved governing descriptor {}.",
                    governor.full_reference_id_string()
                ),
            );
            continue;
        }

        governors.insert(saved, governor.clone());
        governors.insert(subject, governor);
    }
    Ok(reads)
}

/// Use the package already prepared for the exact governor, including cache misses.
pub(crate) fn assess_updates(
    context: &Arc<TransactionContext>,
    groups: &SavedUpdates<'_>,
    packages: &super::descriptor_package::DescriptorPackages,
    collector: &mut ValidationCollector,
) -> Result<SavedReads, HolonError> {
    let mut reads = SavedReads::default();
    let mut policies = HashMap::new();
    for (source, candidates) in groups.sources.values() {
        let subject = HolonReference::from(candidates[0]);
        let saved = HolonReference::from(source.clone());
        let Some(governor) = groups.governors.get(&saved) else {
            return Err(HolonError::InvalidState("Missing saved governor during admission".into()));
        };
        let policy = match policies.entry(governor.clone()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let Some(schema) = packages.governing_contract(governor)? else {
                    rule_violation(
                        collector,
                        &subject,
                        "FixedMembershipPolicyUnavailable",
                        "Cannot establish the saved governing contract.".into(),
                    );
                    continue;
                };
                entry.insert(SavedLifecyclePolicy::prepare(schema)?)
            }
        };
        for defect in &policy.defects {
            rule_violation(collector, &subject, "FixedMembershipPolicyUnavailable", defect.clone());
        }

        let candidate = candidates[0];
        let (state, requested_removals) = {
            let rc = candidate.get_holon_to_commit(context)?;
            let holon =
                rc.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
            let Holon::Staged(staged) = &*holon else {
                return Err(HolonError::InvalidType("Expected a staged candidate".into()));
            };
            let names = staged
                .pending_relationship_deltas()
                .iter()
                .filter(|(_, delta)| !delta.removed.is_empty() || delta.repeated_occurrence)
                .map(|(name, _)| name.clone())
                .collect::<std::collections::HashSet<_>>();
            (staged.get_staged_state(), names)
        };
        if state == StagedState::ForUpdateNewVersion {
            let denial = match &policy.versioning {
                Ok(true) => None,
                Ok(false) => {
                    Some("The saved governing type prohibits publishing a successor.".into())
                }
                Err(error) => Some(format!(
                    "Cannot establish the saved governing type's versioning policy: {error}"
                )),
            };
            if let Some(message) = denial {
                rule_violation(collector, &subject, "InstanceVersioningDenied", message);
            }
        }
        // Pass 2 can consume removal instructions independently of the authored snapshot.
        if state == StagedState::ForUpdateGraphOnly
            && requested_removals.contains(&R::DescribedBy.as_relationship_name())
        {
            rule_violation(
                collector,
                &subject,
                "GoverningDescriptorContinuity",
                "Graph-only persistence cannot remove the saved governing descriptor.".into(),
            );
        }
        for relationship in &policy.fixed {
            let Ok(binding) = &relationship.target_binding else {
                rule_violation(
                    collector,
                    &subject,
                    "FixedMembershipPolicyUnavailable",
                    format!(
                        "Cannot establish binding for fixed relationship {}.",
                        relationship.name
                    ),
                );
                continue;
            };
            let before = membership(&saved, &relationship.name)?;
            reads.record(relationship.name.clone(), before.len());
            let after = membership(&subject, &relationship.name)?;
            // Ordering matters only when the same number of members might have moved.
            let ordered = if before != after && before.len() == after.len() && before.len() > 1 {
                match relationship.declaration.prepare_is_ordered()? {
                    Ok(ordered) => ordered,
                    Err(error) => {
                        rule_violation(
                            collector,
                            &subject,
                            "FixedMembershipPolicyUnavailable",
                            error.to_string(),
                        );
                        continue;
                    }
                }
            } else {
                false
            };
            if !same_membership(before, after, *binding, ordered)?
                || (state == StagedState::ForUpdateGraphOnly
                    && requested_removals.contains(&relationship.name))
            {
                rule_violation(
                    collector,
                    &subject,
                    "FixedMembershipChanged",
                    format!(
                        "{} must retain the membership established at first Commit.",
                        relationship.name
                    ),
                );
            }
        }
    }
    Ok(reads)
}

fn membership(
    subject: &HolonReference,
    name: &RelationshipName,
) -> Result<Vec<HolonReference>, HolonError> {
    let collection = subject.related_holons(name)?;
    let members =
        collection.read().map_err(|error| HolonError::FailedToAcquireLock(error.to_string()))?;
    Ok(members.get_members().clone())
}

fn same_membership(
    before: Vec<HolonReference>,
    after: Vec<HolonReference>,
    binding: TargetBinding,
    ordered: bool,
) -> Result<bool, HolonError> {
    // The ordinary update retains the saved references exactly. Only a different
    // representation needs lineage-root resolution or collection comparison.
    if before == after {
        return Ok(true);
    }
    if before.len() != after.len() {
        return Ok(false);
    }
    if ordered {
        for (left, right) in before.iter().zip(&after) {
            if left != right
                && left.relationship_target_identity(binding)?
                    != right.relationship_target_identity(binding)?
            {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    let mut counts = HashMap::new();
    for target in before {
        *counts.entry(target.relationship_target_identity(binding)?).or_insert(0) += 1;
    }
    for target in after {
        let identity = target.relationship_target_identity(binding)?;
        let Some(count) = counts.get_mut(&identity) else {
            return Ok(false);
        };
        if *count == 0 {
            return Ok(false);
        }
        *count -= 1;
    }
    Ok(true)
}

fn rule_violation(
    collector: &mut ValidationCollector,
    subject: &HolonReference,
    code: &str,
    message: String,
) {
    finding(
        collector,
        CommitValidationViolationKind::RuleViolation { code: code.into() },
        None,
        &path(subject),
        None,
        message,
    );
}
