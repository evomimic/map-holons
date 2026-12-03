//! Prepared declaring-owner evidence consumed without reading the graph during assessment.
use core_types::HolonError;
use holons_core::{
    core_shared_objects::transactions::TransactionContext,
    descriptors::{
        index_declaring_owners, ComputedEffectiveSchema, DeclaringOwnerEvidence,
        DeclaringOwnerIncomplete, DeclaringOwnerView,
    },
    same_definition, DefinitionIdentity, HolonReference, StagedReference,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};
use type_names::CoreRelationshipTypeName as R;

/// One prospective Commit observation for an exact subject and forward descriptor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeclaringOwnerObservation {
    pub subject: HolonReference,
    pub declaration: HolonReference,
    pub evidence: DeclaringOwnerEvidence,
}

/// Report-only owner evidence retained for the shared composer.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PreparedDeclaringOwners {
    pub observations: Vec<DeclaringOwnerObservation>,
}

impl DeclaringOwnerView for PreparedDeclaringOwners {
    fn declaring_owner(
        &self,
        subject: &StagedReference,
        declaration: &HolonReference,
    ) -> Result<DeclaringOwnerEvidence, HolonError> {
        let subject = HolonReference::from(subject);
        // Definition identity also recognizes a saved declaration's graph-only handle.
        // Comparing the handles requires only their bound identities and staged state.
        for entry in &self.observations {
            if entry.subject == subject
                && (entry.declaration == *declaration
                    || same_definition(&entry.declaration, declaration)?)
            {
                return Ok(entry.evidence.clone());
            }
        }
        Ok(DeclaringOwnerEvidence::Unevaluable {
            reason: DeclaringOwnerIncomplete::RequestNotPrepared,
        })
    }
}

/// Prepares one product per publishing subject in the supplied assessment cohort.
pub(super) fn prepare(
    context: &Arc<TransactionContext>,
    candidates: &[StagedReference],
    contracts: &[Option<&ComputedEffectiveSchema>],
    observer: &mut impl FnMut(crate::AssessmentEvent),
) -> Result<Vec<PreparedDeclaringOwners>, HolonError> {
    let requests = declaring_owner_requests(candidates, contracts, observer)?;
    let complete = if requests.iter().any(|requests| !requests.is_empty()) {
        let included: HashSet<_> = candidates.iter().map(StagedReference::temporary_id).collect();
        let mut complete = true;
        for candidate in context.staged_references()? {
            if candidate.is_live_validation_candidate()?
                && !included.contains(&candidate.temporary_id())
            {
                complete = false;
                break;
            }
        }
        complete
    } else {
        true
    };

    let mut declarations = Vec::<(HolonReference, HashSet<DefinitionIdentity>)>::new();
    let mut declaration_indices = HashMap::new();
    let mut lookups = Vec::with_capacity(candidates.len());
    for (candidate, requests) in candidates.iter().zip(requests) {
        let subject = HolonReference::from(candidate);
        let mut subject_lookups = Vec::with_capacity(requests.len());
        if complete && !requests.is_empty() {
            let subject_identity = DefinitionIdentity::for_reference(&subject, context)?;
            for declaration in requests {
                let identity = DefinitionIdentity::for_reference(&declaration, context)?;
                let index = *declaration_indices.entry(identity).or_insert_with(|| {
                    let index = declarations.len();
                    declarations.push((declaration.clone(), HashSet::new()));
                    index
                });
                declarations[index].1.insert(subject_identity.clone());
                subject_lookups.push((declaration, Some((index, subject_identity.clone()))));
            }
        } else {
            subject_lookups.extend(requests.into_iter().map(|declaration| (declaration, None)));
        }
        lookups.push((subject, subject_lookups));
    }

    let owners = declarations
        .iter()
        .map(|(declaration, subjects)| {
            index_declaring_owners(
                context,
                declaration,
                subjects,
                candidates.iter().zip(contracts.iter().copied()),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(lookups
        .into_iter()
        .map(|(subject, lookups)| {
            let observations = lookups
                .into_iter()
                .map(|(declaration, lookup)| {
                    let evidence = match lookup {
                        Some((index, identity)) => owners[index].evidence_for(&identity),
                        None => DeclaringOwnerEvidence::Unevaluable {
                            reason: DeclaringOwnerIncomplete::CandidatesOutsideAssessment,
                        },
                    };
                    DeclaringOwnerObservation { subject: subject.clone(), declaration, evidence }
                })
                .collect();
            PreparedDeclaringOwners { observations }
        })
        .collect())
}

/// Discovers demands from the effective selection and the selector graph. The ordinary
/// template parameters and related key inputs have no Commit consumer at this stage.
fn declaring_owner_requests(
    candidates: &[holons_core::StagedReference],
    contracts: &[Option<&holons_core::ComputedEffectiveSchema>],
    observer: &mut impl FnMut(crate::AssessmentEvent),
) -> Result<Vec<Vec<HolonReference>>, HolonError> {
    use holons_core::descriptors::{
        declaring_owner_relationships, publishes_new_version, KeyRuleDescriptor,
        KeyRuleResolutionError,
    };
    let mut demand = BTreeMap::<(&str, String), (usize, usize)>::new();
    let mut record = |role, edge: R, members| {
        let counts = demand.entry((role, edge.as_relationship_name().to_string())).or_default();
        counts.0 += 1;
        counts.1 += members;
    };
    let mut strategies = HashMap::new();
    let mut requests = Vec::with_capacity(candidates.len());
    for (candidate, contract) in candidates.iter().zip(contracts) {
        let subject = HolonReference::from(candidate);
        let mut relationships = Vec::new();
        if let Some(schema) = contract {
            if publishes_new_version(&subject)? {
                let members = schema.contributions(R::InstanceKeyRule);
                record("KeyRuleSelection", R::EffectiveInstanceKeyRule, members.len());
                if let [entry] = members {
                    let rule = match strategies.entry(entry.member.clone()) {
                        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            let result = KeyRuleDescriptor::from_holon(entry.key().clone())
                                .resolve_with_observer(&mut |edge, count| {
                                    let role = if matches!(edge, R::DescribedBy) {
                                        "KeyRuleInstance"
                                    } else {
                                        "KeyRuleStrategy"
                                    };
                                    record(role, edge, count);
                                });
                            entry.insert(match result {
                                Ok(rule) => Some(rule),
                                Err(KeyRuleResolutionError::Selection(_)) => None,
                                // Structural diagnosis already reports these graph defects.
                                Err(KeyRuleResolutionError::Read(
                                    HolonError::MultipleDescribedBy { .. }
                                    | HolonError::MultipleExtends { .. }
                                    | HolonError::CyclicExtends { .. },
                                )) => None,
                                Err(KeyRuleResolutionError::Read(error)) => return Err(error),
                            })
                        }
                    };
                    if let Some(rule) = rule {
                        relationships =
                            declaring_owner_relationships(&subject, rule, &mut |edge, count| {
                                record("DeclaringOwnerSelector", edge, count);
                            })?;
                    }
                }
            }
        }
        requests.push(relationships);
    }
    if requests.iter().any(|relationships| !relationships.is_empty()) {
        for schema in contracts.iter().flatten() {
            record(
                "DeclaringOwnerContract",
                R::EffectiveInstanceRelationships,
                schema.contributions(R::InstanceRelationships).len(),
            );
        }
    }
    for ((role, edge), (requests, members)) in demand {
        observer(crate::AssessmentEvent::PreparationEdge { role, edge, requests, members });
    }
    Ok(requests)
}
