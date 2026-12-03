//! Exact, authored forward evidence for owner-dependent key rules.
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use base_types::MapString;
use core_types::{HolonError, TemporaryId};
use type_names::CorePropertyTypeName as P;

use super::{
    resolve_describing_type, ComputedEffectiveSchema, DescribingTypeResolution,
    EffectiveHolonDescriptor, EffectiveVocabulary, ExtendsLineageDiagnosis, RelationshipDescriptor,
};
use crate::{
    core_shared_objects::{holon::StagedState, transactions::TransactionContext},
    DefinitionIdentity, HolonReference, LineageIdentity, ReadableHolon, StagedReference,
};

/// A qualifying declaring candidate and its final stored key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaringOwner {
    pub owner: HolonReference,
    pub owner_lineage: LineageIdentity,
    pub owner_key: Option<MapString>,
}

/// A reason the supplied cohort cannot establish a declaring owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeclaringOwnerIncomplete {
    CandidatesOutsideAssessment,
    CandidateContract { candidate: TemporaryId },
    RequestNotPrepared,
}

/// Evidence for one exact subject and authoritative relationship definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeclaringOwnerEvidence {
    Found(DeclaringOwner),
    Missing,
    Ambiguous { owners: Vec<DeclaringOwner> },
    Unevaluable { reason: DeclaringOwnerIncomplete },
}

/// Supplies declaring-owner evidence for a publishing subject and a forward declaration.
pub trait DeclaringOwnerView {
    fn declaring_owner(
        &self,
        subject: &StagedReference,
        declaration: &HolonReference,
    ) -> Result<DeclaringOwnerEvidence, HolonError>;
}

pub(super) struct TransactionDeclaringOwners;

impl DeclaringOwnerView for TransactionDeclaringOwners {
    fn declaring_owner(
        &self,
        subject: &StagedReference,
        declaration: &HolonReference,
    ) -> Result<DeclaringOwnerEvidence, HolonError> {
        let reference = HolonReference::from(subject);
        let context = reference.transaction_context().ok_or_else(|| {
            HolonError::InvalidState("Publishing candidate has no transaction".into())
        })?;
        // Per-subject producer composition repeats this contract preparation.
        // Share it across calls in one publication scope if that cost matters.
        let mut candidates = context.staged_references()?;
        candidates.sort_by_key(StagedReference::temporary_id);
        let mut schemas = HashMap::new();
        let mut contracts = Vec::new();
        for candidate in &candidates {
            if !candidate.is_live_validation_candidate()? {
                continue;
            }
            let owner = HolonReference::from(candidate);
            let governor = match resolve_describing_type(&owner)? {
                DescribingTypeResolution::Unique(governor) => {
                    let identity = DefinitionIdentity::for_reference(&governor, &context)?;
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        schemas.entry(identity.clone())
                    {
                        let schema = if let Some(prepared) =
                            EffectiveHolonDescriptor::find_for_instance(&owner)?
                        {
                            Some(ComputedEffectiveSchema::from_prepared(&prepared)?)
                        } else {
                            let diagnosis = ExtendsLineageDiagnosis::assess(&governor)?;
                            diagnosis
                                .valid_lineage()
                                .map(ComputedEffectiveSchema::from_valid_lineage)
                                .transpose()?
                        };
                        entry.insert(schema);
                    }
                    Some(identity)
                }
                _ => None,
            };
            contracts.push((candidate, governor));
        }
        let subject = DefinitionIdentity::for_reference(&reference, &context)?;
        let index = index_declaring_owners(
            &context,
            declaration,
            &HashSet::from([subject.clone()]),
            contracts.iter().map(|(candidate, governor)| {
                (*candidate, governor.as_ref().and_then(|identity| schemas[identity].as_ref()))
            }),
        )?;
        Ok(index.evidence_for(&subject))
    }
}

/// Whether this exact candidate will publish a new immutable node.
pub fn publishes_new_version(subject: &HolonReference) -> Result<bool, HolonError> {
    let HolonReference::Staged(candidate) = subject else { return Ok(false) };
    Ok(matches!(
        candidate.staged_state()?,
        StagedState::ForCreate | StagedState::ForUpdateNewVersion
    ))
}

/// Final authored owner occurrences for one declaration, grouped by requested target.
pub struct DeclaringOwnerIndex(
    Result<HashMap<DefinitionIdentity, Vec<DeclaringOwner>>, DeclaringOwnerIncomplete>,
);

impl DeclaringOwnerIndex {
    /// Applies the shared owner-evidence rule to an exact target in this cohort.
    pub fn evidence_for(&self, subject: &DefinitionIdentity) -> DeclaringOwnerEvidence {
        match &self.0 {
            Ok(owners) => aggregate_owners(owners.get(subject).cloned().unwrap_or_default()),
            Err(reason) => DeclaringOwnerEvidence::Unevaluable { reason: reason.clone() },
        }
    }
}

/// Reads qualifying forward occurrences and owner facts once for this declaration.
/// The caller establishes cohort completeness before invoking this function.
pub fn index_declaring_owners<'a>(
    context: &Arc<TransactionContext>,
    declaration: &HolonReference,
    subjects: &HashSet<DefinitionIdentity>,
    candidates: impl IntoIterator<Item = (&'a StagedReference, Option<&'a ComputedEffectiveSchema>)>,
) -> Result<DeclaringOwnerIndex, HolonError> {
    let expected = DefinitionIdentity::for_reference(declaration, context)?;
    let name = RelationshipDescriptor::from_holon(declaration.clone()).base_relationship_name()?;
    let mut owners = HashMap::<_, Vec<_>>::new();

    for (candidate, schema) in candidates {
        if !candidate.is_live_validation_candidate()? {
            continue;
        }
        let incomplete = || {
            DeclaringOwnerIndex(Err(DeclaringOwnerIncomplete::CandidateContract {
                candidate: candidate.temporary_id(),
            }))
        };
        let Some(schema) = schema else { return Ok(incomplete()) };
        let index = schema.name_index(EffectiveVocabulary::DeclaredRelationships)?;
        if !index.unnamed.is_empty() {
            return Ok(incomplete());
        }
        let Some(members) = index.entries.get(&name.0) else { continue };
        let mut matching = false;
        let mut other = false;
        for member in members {
            let identity = DefinitionIdentity::for_reference(&member.member, context)?;
            matching |= identity == expected;
            other |= identity != expected;
        }
        if !matching {
            continue;
        }
        if other {
            return Ok(incomplete());
        }

        let owner = HolonReference::from(candidate);
        let mut targets = HashSet::new();
        // The staged relationship contains the final local occurrences, including removals.
        for target in super::accessor_helpers::related_members(&owner, &name)? {
            if matches!(&target, HolonReference::Staged(staged) if staged.staged_state()? == StagedState::Abandoned)
            {
                continue;
            }
            let identity = DefinitionIdentity::for_reference(&target, context)?;
            if subjects.contains(&identity) {
                targets.insert(identity);
                if targets.len() == subjects.len() {
                    break;
                }
            }
        }
        if !targets.is_empty() {
            let evidence = DeclaringOwner {
                owner_lineage: LineageIdentity::for_reference(&owner, context)?,
                owner_key: owner.key()?,
                owner,
            };
            for target in targets {
                owners.entry(target).or_default().push(evidence.clone());
            }
        }
    }
    Ok(DeclaringOwnerIndex(Ok(owners)))
}

fn aggregate_owners(owners: Vec<DeclaringOwner>) -> DeclaringOwnerEvidence {
    let Some(first) = owners.first() else { return DeclaringOwnerEvidence::Missing };
    if owners.iter().any(|owner| {
        owner.owner_lineage != first.owner_lineage || owner.owner_key != first.owner_key
    }) {
        DeclaringOwnerEvidence::Ambiguous { owners }
    } else {
        DeclaringOwnerEvidence::Found(first.clone())
    }
}

/// Identifies the concrete enum form without using the subject's type name.
pub(super) fn is_concrete_enum_variant(subject: &HolonReference) -> Result<bool, HolonError> {
    Ok(
        matches!(subject.property_value(P::IsAbstractType)?, Some(base_types::BaseValue::BooleanValue(value)) if !value.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::test_support::{build_context, new_test_holon};
    use core_types::{HolonId, LocalId};

    #[test]
    fn repeated_declarations_agree_only_when_lineage_and_final_keys_match() -> Result<(), HolonError>
    {
        let context = build_context();
        let owner = |key: &str| -> Result<HolonReference, HolonError> {
            Ok(context.mutation().stage_new_holon(new_test_holon(&context, key)?)?.into())
        };
        let lineage = |id| LineageIdentity::Saved(HolonId::Local(LocalId(vec![id; 39])));
        let first = DeclaringOwner {
            owner: owner("one")?,
            owner_lineage: lineage(1),
            owner_key: Some("shared".into()),
        };
        let mut second = DeclaringOwner { owner: owner("two")?, ..first.clone() };
        assert_eq!(
            aggregate_owners(vec![first.clone(), second.clone()]),
            DeclaringOwnerEvidence::Found(first.clone())
        );

        second.owner_key = Some("changed".into());
        assert!(matches!(
            aggregate_owners(vec![first.clone(), second.clone()]),
            DeclaringOwnerEvidence::Ambiguous { owners } if owners.len() == 2
        ));
        second.owner_key = first.owner_key.clone();
        second.owner_lineage = lineage(2);
        assert!(matches!(
            aggregate_owners(vec![first, second]),
            DeclaringOwnerEvidence::Ambiguous { owners } if owners.len() == 2
        ));
        Ok(())
    }
}
