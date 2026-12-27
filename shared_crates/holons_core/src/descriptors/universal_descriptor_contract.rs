use std::cell::OnceCell;
use std::collections::HashSet;
use std::sync::Arc;

use core_types::HolonError;
use type_names::CorePropertyTypeName;

use crate::core_shared_objects::transactions::TransactionContext;
use crate::descriptors::prepared_schema::prepare_boolean_fact;
use crate::reference_layer::{assert_reference_transaction_compatible, HolonReference};

/// Universal property and relationship identities for one validation pass.
///
/// Membership comes from the effective instance contract of
/// `MetaTypeDescriptor.HolonType`, including member inheritance policies. It is
/// computed once, never inferred from a member's name or declaration provenance.
/// Discard this value after the pass, before changing the schema snapshot.
#[derive(Clone, Debug)]
pub struct UniversalDescriptorContract {
    member_ids: HashSet<crate::DefinitionIdentity>,
    context: Arc<TransactionContext>,
}

impl UniversalDescriptorContract {
    /// Computes universal member identities from the exact meta-type definition reached
    /// through a subject's governing lineage. Prepare this before consuming conformance.
    pub fn from_meta_type(
        context: &Arc<TransactionContext>,
        meta_type: &HolonReference,
    ) -> Result<Self, HolonError> {
        assert_reference_transaction_compatible(meta_type, context)?;
        let contributions = super::ContractContributions::resolve(meta_type)?;
        Self::from_contributions(context, &contributions)
    }

    /// Uses the exact prepared meta-type contract without repeating inheritance reads.
    pub fn from_effective_schema(
        context: &Arc<TransactionContext>,
        schema: &super::ComputedEffectiveSchema,
    ) -> Result<Self, HolonError> {
        assert_reference_transaction_compatible(&schema.target, context)?;
        Self::from_contributions(context, &schema.contract_contributions())
    }

    fn from_contributions(
        context: &Arc<TransactionContext>,
        contributions: &super::ContractContributions,
    ) -> Result<Self, HolonError> {
        let member_ids = contributions
            .properties
            .iter()
            .chain(&contributions.relationships)
            .map(|contribution| {
                crate::DefinitionIdentity::for_reference(&contribution.member, context)
            })
            .collect::<Result<_, HolonError>>()?;
        Ok(Self { member_ids, context: Arc::clone(context) })
    }

    /// Determines whether the assessed holon must satisfy this member's
    /// declared minimum under DS-CONFORM-002.
    ///
    /// The consuming obligation determines requiredness or cardinality,
    /// activation, and whether the actual member satisfies the minimum.
    ///
    /// Abstractness is read only for a descriptor's category-specific member. An ordinary
    /// holon has no exemption, and a universal member's minimum applies either way.
    pub fn member_minimum_applicability(
        &self,
        subject: &SubjectAbstractness<'_>,
        member: &HolonReference,
    ) -> Result<MemberMinimumApplicability, HolonError> {
        assert_reference_transaction_compatible(subject.holon, &self.context)?;
        assert_reference_transaction_compatible(member, &self.context)?;
        if !subject.is_descriptor
            || self
                .member_ids
                .contains(&crate::DefinitionIdentity::for_reference(member, &self.context)?)
        {
            return Ok(MemberMinimumApplicability::Applies);
        }
        Ok(match subject.evaluate()? {
            Ok(false) => MemberMinimumApplicability::Applies,
            Ok(true) => MemberMinimumApplicability::Exempt,
            Err(_) => MemberMinimumApplicability::Unestablished,
        })
    }
}

/// Whether a contract member's minimum applies to the holon being assessed.
///
/// The minimum is required-property presence or a relationship's minimum
/// cardinality. Abstract descriptors may omit category-specific members.
/// For example, the abstract PropertyType descriptor may omit ValueType,
/// although its meta-type requires exactly one.
///
/// Universal descriptor requirements, upper bounds and populated-member
/// conformance remain unaffected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberMinimumApplicability {
    /// The member's declared minimum applies.
    Applies,
    /// The abstract descriptor is exempt from this member's minimum.
    Exempt,
    /// Classification evidence is insufficient to determine applicability.
    Unestablished,
}

/// One assessed holon's abstractness, read on first need and at most once.
///
/// `is_descriptor` comes from the caller's structural diagnosis; this neither walks
/// inheritance nor recognizes roles. Discard it before the holon changes.
#[derive(Debug)]
pub struct SubjectAbstractness<'a> {
    holon: &'a HolonReference,
    is_descriptor: bool,
    evidence: OnceCell<Result<bool, HolonError>>,
}

impl<'a> SubjectAbstractness<'a> {
    pub fn new(holon: &'a HolonReference, is_descriptor: bool) -> Self {
        Self { holon, is_descriptor, evidence: OnceCell::new() }
    }

    /// Whether any member needed this fact.
    pub fn is_evaluated(&self) -> bool {
        self.evidence.get().is_some()
    }

    /// The missing or malformed value behind an unestablished applicability.
    pub fn defect(&self) -> Option<&HolonError> {
        self.evidence.get().and_then(|evidence| evidence.as_ref().err())
    }

    /// Retains a readable defect as evidence. A read failure is returned and not retained.
    fn evaluate(&self) -> Result<&Result<bool, HolonError>, HolonError> {
        if let Some(evidence) = self.evidence.get() {
            return Ok(evidence);
        }
        let evidence = prepare_boolean_fact(self.holon, CorePropertyTypeName::IsAbstractType)?;
        Ok(self.evidence.get_or_init(|| evidence))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::descriptors::test_support::{build_context, new_descriptor_holon, new_test_holon};
    use crate::reference_layer::WritableHolon;
    use type_names::CoreRelationshipTypeName;
    use MemberMinimumApplicability::*;

    fn applicability(
        contract: &UniversalDescriptorContract,
        holon: &HolonReference,
        is_descriptor: bool,
        member: &HolonReference,
    ) -> Result<MemberMinimumApplicability, HolonError> {
        contract
            .member_minimum_applicability(&SubjectAbstractness::new(holon, is_descriptor), member)
    }

    #[test]
    fn minimum_enforcement_uses_descriptor_identity_and_universal_contract(
    ) -> Result<(), HolonError> {
        let context = build_context();
        let root =
            context.mutation().stage_new_holon(new_test_holon(&context, "TypeDescriptor")?)?;
        let universal_property =
            context.mutation().stage_new_holon(new_test_holon(&context, "universal-property")?)?;
        let universal_relationship = context
            .mutation()
            .stage_new_holon(new_test_holon(&context, "universal-relationship")?)?;
        let mut baseline_parent = new_test_holon(&context, "baseline-parent")?;
        baseline_parent.add_related_holons(
            CoreRelationshipTypeName::InstanceProperties,
            vec![(&universal_property).into()],
        )?;
        baseline_parent.add_related_holons(
            CoreRelationshipTypeName::InstanceRelationships,
            vec![(&universal_relationship).into()],
        )?;
        let baseline_parent = context.mutation().stage_new_holon(baseline_parent)?;
        let mut baseline = new_test_holon(&context, "MetaTypeDescriptor.HolonType")?;
        baseline
            .add_related_holons(CoreRelationshipTypeName::Extends, vec![baseline_parent.into()])?;
        let baseline = context.mutation().stage_new_holon(baseline)?;

        let contract = UniversalDescriptorContract::from_meta_type(&context, &baseline.into())?;
        let category_member: HolonReference = new_test_holon(&context, "category-member")?.into();
        let mut descriptor = new_descriptor_holon(&context, "descriptor", "Example", "Property")?;
        descriptor.add_related_holons(CoreRelationshipTypeName::Extends, vec![root.into()])?;
        assert_eq!(
            applicability(&contract, &(&descriptor).into(), true, &category_member)?,
            Applies
        );
        descriptor.with_property_value(CorePropertyTypeName::IsAbstractType, true)?;
        assert_eq!(
            applicability(&contract, &(&descriptor).into(), true, &category_member)?,
            Exempt
        );
        for universal in [universal_property.into(), universal_relationship.into()] {
            assert_eq!(applicability(&contract, &(&descriptor).into(), true, &universal)?, Applies);
        }

        // Neither a familiar label nor an authored Boolean classifies an ordinary holon.
        let mut ordinary = new_descriptor_holon(&context, "ordinary", "TypeDescriptor", "Holon")?;
        ordinary.with_property_value(CorePropertyTypeName::IsAbstractType, true)?;
        assert_eq!(applicability(&contract, &ordinary.into(), false, &category_member)?, Applies);
        let ordinary = new_test_holon(&context, "ordinary-without-abstractness")?;
        assert_eq!(applicability(&contract, &ordinary.into(), false, &category_member)?, Applies);
        Ok(())
    }

    #[test]
    fn unusable_abstractness_is_unestablished_only_where_it_decides() -> Result<(), HolonError> {
        for malformed in [false, true] {
            let context = build_context();
            let universal: HolonReference = new_test_holon(&context, "universal")?.into();
            let mut baseline = new_test_holon(&context, "baseline")?;
            baseline.add_related_holons(
                CoreRelationshipTypeName::InstanceProperties,
                vec![universal.clone()],
            )?;
            let contract = UniversalDescriptorContract::from_meta_type(&context, &baseline.into())?;
            let mut descriptor = new_test_holon(&context, "incomplete-descriptor")?;
            if malformed {
                descriptor.with_property_value(CorePropertyTypeName::IsAbstractType, "yes")?;
            }
            let descriptor = descriptor.into();
            let member: HolonReference = new_test_holon(&context, "member")?.into();

            let subject = SubjectAbstractness::new(&descriptor, true);
            assert_eq!(contract.member_minimum_applicability(&subject, &universal)?, Applies);
            assert!(!subject.is_evaluated(), "a universal minimum never needs abstractness");
            assert!(subject.defect().is_none());
            assert_eq!(contract.member_minimum_applicability(&subject, &member)?, Unestablished);
            assert!(subject.is_evaluated());
            assert!(match subject.defect() {
                Some(HolonError::EmptyField(_)) => !malformed,
                Some(HolonError::UnexpectedValueType(..)) => malformed,
                _ => false,
            });

            let ordinary = SubjectAbstractness::new(&descriptor, false);
            assert_eq!(contract.member_minimum_applicability(&ordinary, &member)?, Applies);
            assert!(!ordinary.is_evaluated());

            let foreign = new_test_holon(&build_context(), "foreign")?.into();
            assert!(matches!(
                applicability(&contract, &foreign, true, &member),
                Err(HolonError::CrossTransactionReference { .. })
            ));
        }
        Ok(())
    }

    #[test]
    fn abstractness_is_read_once_across_applicability_requests() -> Result<(), HolonError> {
        use crate::core_shared_objects::{
            read_observations::{CacheReadProbe, CacheReadSummary},
            SavedHolon,
        };
        use crate::descriptors::test_support::build_context_with_saved_holons;
        use base_types::MapInteger;
        use core_types::{HolonId, LocalId, PropertyMap};
        use type_names::ToPropertyName;
        // Every property read of a saved holon requests its content, even from cache.
        for (value, expected) in
            [(Some(true), Exempt), (Some(false), Applies), (None, Unestablished)]
        {
            let id = LocalId(vec![9; 39]);
            let mut properties = PropertyMap::new();
            if let Some(value) = value {
                properties.insert(
                    CorePropertyTypeName::IsAbstractType.to_property_name(),
                    base_types::BaseValue::BooleanValue(value.into()),
                );
            }
            let saved = SavedHolon::new(id.clone(), properties, None, MapInteger(1));
            let context = build_context_with_saved_holons(vec![saved], Default::default());
            let descriptor =
                HolonReference::smart_from_id(context.space_read_handle(), HolonId::Local(id));
            let universal: HolonReference = new_test_holon(&context, "universal")?.into();
            let mut baseline = new_test_holon(&context, "baseline")?;
            baseline.add_related_holons(
                CoreRelationshipTypeName::InstanceProperties,
                vec![universal.clone()],
            )?;
            let contract = UniversalDescriptorContract::from_meta_type(&context, &baseline.into())?;
            let members = ["one", "two", "three"]
                .into_iter()
                .map(|key| Ok(new_test_holon(&context, key)?.into()))
                .collect::<Result<Vec<HolonReference>, HolonError>>()?;

            let subject = SubjectAbstractness::new(&descriptor, true);
            let probe = CacheReadProbe::start(true);
            let reads = || CacheReadSummary::from_observations(&probe.snapshot()).content_requests;
            assert_eq!(contract.member_minimum_applicability(&subject, &universal)?, Applies);
            assert_eq!(reads(), 0, "a universal minimum reads nothing");
            for member in &members {
                assert_eq!(contract.member_minimum_applicability(&subject, member)?, expected);
                assert_eq!(reads(), 1, "{value:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn abstractness_read_failure_is_operational_even_when_it_resembles_a_defect(
    ) -> Result<(), HolonError> {
        use crate::descriptors::test_support::build_context_with_read_errors;
        use core_types::{HolonId, LocalId};
        let id = HolonId::Local(LocalId(vec![9; 39]));
        let error = HolonError::EmptyField("IsAbstractType".into());
        let context = build_context_with_read_errors(
            vec![],
            Default::default(),
            [(id.clone(), error.clone())].into(),
        );
        let baseline = new_test_holon(&context, "baseline")?.into();
        let contract = UniversalDescriptorContract::from_meta_type(&context, &baseline)?;
        let member: HolonReference = new_test_holon(&context, "member")?.into();
        let unreadable = HolonReference::smart_from_id(context.space_read_handle(), id);
        let subject = SubjectAbstractness::new(&unreadable, true);
        assert_eq!(contract.member_minimum_applicability(&subject, &member).err(), Some(error));
        assert!(!subject.is_evaluated() && subject.defect().is_none());
        Ok(())
    }
}
