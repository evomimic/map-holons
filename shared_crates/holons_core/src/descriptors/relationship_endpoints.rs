//! Authored endpoint declarations of relationship descriptors.
//!
//! Resolution separates a readable declaration defect (a missing or ambiguous endpoint)
//! from a failure to read the declaration, which remains an error. Each consumer decides
//! what a defect means for it; no fallback endpoint is ever selected.
use core_types::HolonError;
use type_names::CoreRelationshipTypeName;

use super::{
    accessor_helpers,
    inheritance::{effective_relationship_targets, inheritance_rule, InheritanceRule},
    EffectiveRelationshipMember,
};
use crate::{DefinitionIdentity, HolonReference};

/// One end of a relationship descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RelationshipEndpoint {
    Source,
    Target,
}

impl RelationshipEndpoint {
    /// Both endpoints, source first.
    pub const ALL: [Self; 2] = [Self::Source, Self::Target];

    /// The relationship through which a descriptor declares this endpoint.
    pub fn relationship(self) -> CoreRelationshipTypeName {
        match self {
            Self::Source => CoreRelationshipTypeName::SourceType,
            Self::Target => CoreRelationshipTypeName::TargetType,
        }
    }
}

/// One authored endpoint target and the descriptor that declares it.
#[derive(Clone, Debug)]
pub struct EndpointDeclaration {
    /// Exact definition selected as the endpoint.
    pub identity: DefinitionIdentity,
    pub reference: HolonReference,
    pub declared_on: HolonReference,
}

/// Readable outcome of resolving one endpoint, before any check of the selected definition.
#[derive(Clone, Debug)]
pub enum EndpointResolution {
    Missing,
    Unique(EndpointDeclaration),
    /// Every authored occurrence. Repeating one target is still ambiguous.
    Ambiguous(Vec<EndpointDeclaration>),
}

impl EndpointResolution {
    fn from_targets(targets: Vec<EffectiveRelationshipMember>) -> Result<Self, HolonError> {
        let declare = |target: EffectiveRelationshipMember| {
            Ok(EndpointDeclaration {
                identity: DefinitionIdentity::for_optional_context(
                    &target.member,
                    target.member.transaction_context().as_ref(),
                )?,
                reference: target.member,
                declared_on: target.declared_on,
            })
        };
        let mut targets = targets.into_iter();
        Ok(match (targets.next(), targets.next()) {
            (None, _) => Self::Missing,
            (Some(only), None) => Self::Unique(declare(only)?),
            (Some(first), Some(second)) => Self::Ambiguous(
                [first, second]
                    .into_iter()
                    .chain(targets)
                    .map(declare)
                    .collect::<Result<_, HolonError>>()?,
            ),
        })
    }

    /// Counts the authored occurrences.
    pub fn occurrences(&self) -> usize {
        match self {
            Self::Missing => 0,
            Self::Unique(_) => 1,
            Self::Ambiguous(declarations) => declarations.len(),
        }
    }

    /// Returns the unique declaration, or this defect as the error reported by strict
    /// descriptor accessors.
    pub(crate) fn require_unique(
        &self,
        member: &HolonReference,
        endpoint: RelationshipEndpoint,
    ) -> Result<&EndpointDeclaration, HolonError> {
        let relationship = || endpoint.relationship().as_relationship_name().to_string();
        match self {
            Self::Unique(declaration) => Ok(declaration),
            Self::Missing => Err(HolonError::MissingRequiredRelationship {
                relationship: relationship(),
                descriptor: accessor_helpers::descriptor_label(member),
            }),
            Self::Ambiguous(declarations) => Err(HolonError::MultipleRelatedHolons {
                relationship: relationship(),
                descriptor: accessor_helpers::descriptor_label(member),
                count: declarations.len(),
            }),
        }
    }
}

/// Resolves one authored endpoint of a relationship descriptor under the kernel's
/// inheritance rule for that endpoint. Only failures to read the evidence are errors.
pub fn resolve_relationship_endpoint(
    member: &HolonReference,
    endpoint: RelationshipEndpoint,
) -> Result<EndpointResolution, HolonError> {
    EndpointResolution::from_targets(effective_relationship_targets(
        member,
        endpoint.relationship(),
    )?)
}

/// Resolves several endpoints of one relationship descriptor, in the order requested.
/// A saved descriptor supplies them all from one membership request.
pub fn resolve_relationship_endpoints(
    member: &HolonReference,
    endpoints: &[RelationshipEndpoint],
) -> Result<Vec<EndpointResolution>, HolonError> {
    let local = endpoints
        .iter()
        .all(|end| matches!(inheritance_rule(&end.relationship()), InheritanceRule::Local));
    let saved = match member {
        HolonReference::Smart(saved) if local => saved,
        _ => {
            return endpoints
                .iter()
                .map(|end| resolve_relationship_endpoint(member, *end))
                .collect()
        }
    };
    let names: Vec<_> =
        endpoints.iter().map(|end| end.relationship().as_relationship_name()).collect();
    let memberships = saved.prepare_relationships(&names)?;
    names
        .iter()
        .map(|name| {
            let collection =
                memberships.get_collection_for_relationship(name).ok_or_else(|| {
                    HolonError::InvalidState(format!(
                        "{name} was not returned by its membership read"
                    ))
                })?;
            let targets = collection
                .read()
                .map_err(accessor_helpers::lock_error)?
                .get_members()
                .iter()
                .map(|target| EffectiveRelationshipMember {
                    member: target.clone(),
                    declared_on: member.clone(),
                })
                .collect();
            EndpointResolution::from_targets(targets)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::{
        same_definition,
        test_support::{build_context, new_test_holon},
    };
    use crate::WritableHolon;

    #[test]
    fn endpoint_defects_are_evidence_and_repeated_targets_stay_ambiguous() -> Result<(), HolonError>
    {
        for endpoint in [RelationshipEndpoint::Source, RelationshipEndpoint::Target] {
            let context = build_context();
            let target = new_test_holon(&context, "endpoint")?;
            let mut parent = new_test_holon(&context, "parent-relationship")?;
            parent.add_related_holons(endpoint.relationship(), vec![target.clone().into()])?;
            let mut member = new_test_holon(&context, "relationship")?;
            member.add_related_holons(CoreRelationshipTypeName::Extends, vec![parent.into()])?;
            let reference: HolonReference = member.clone().into();

            // Endpoint declarations are local, so the parent's does not apply.
            let missing = resolve_relationship_endpoint(&reference, endpoint)?;
            assert!(matches!(missing, EndpointResolution::Missing));
            assert!(matches!(
                missing.require_unique(&reference, endpoint),
                Err(HolonError::MissingRequiredRelationship { .. })
            ));

            member.add_related_holons(endpoint.relationship(), vec![target.clone().into()])?;
            let unique = resolve_relationship_endpoint(&reference, endpoint)?;
            let declaration = unique.require_unique(&reference, endpoint)?;
            assert!(same_definition(&declaration.reference, &target.clone().into())?);
            assert!(same_definition(&declaration.declared_on, &reference)?);

            member.add_related_holons(endpoint.relationship(), vec![target.into()])?;
            let repeated = resolve_relationship_endpoint(&reference, endpoint)?;
            assert_eq!(repeated.occurrences(), 2);
            assert!(matches!(
                repeated.require_unique(&reference, endpoint),
                Err(HolonError::MultipleRelatedHolons { count: 2, .. })
            ));
        }
        Ok(())
    }
}
