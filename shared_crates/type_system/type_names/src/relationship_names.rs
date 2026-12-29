use base_types::MapString;
use convert_case::{Case, Casing};
use integrity_core_types::RelationshipName;
use strum_macros::VariantNames;

pub trait ToRelationshipName {
    fn to_relationship_name(self) -> RelationshipName;
}

// --- Internal single point for canonicalization (ClassCase) ---
#[inline]
fn canonical_relationship_name<S: AsRef<str>>(s: S) -> RelationshipName {
    RelationshipName(MapString(s.as_ref().to_case(Case::UpperCamel)))
}

// --- to_relationship_name impls ---

impl ToRelationshipName for &str {
    fn to_relationship_name(self) -> RelationshipName {
        canonical_relationship_name(self) // canonicalize to ClassCase
    }
}

impl ToRelationshipName for String {
    fn to_relationship_name(self) -> RelationshipName {
        // Assume already canonical; pass through unchanged
        RelationshipName(MapString(self))
    }
}

impl ToRelationshipName for MapString {
    fn to_relationship_name(self) -> RelationshipName {
        canonical_relationship_name(self.0)
    }
}

impl ToRelationshipName for &MapString {
    fn to_relationship_name(self) -> RelationshipName {
        canonical_relationship_name(self.0.clone())
    }
}

impl ToRelationshipName for CoreRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.as_relationship_name() // canonical via enum method
    }
}

impl ToRelationshipName for &CoreRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.clone().as_relationship_name() // canonical via enum method
    }
}

impl ToRelationshipName for DahnRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.as_relationship_name()
    }
}

impl ToRelationshipName for &DahnRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.clone().as_relationship_name()
    }
}

impl ToRelationshipName for DancerRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.as_relationship_name()
    }
}

impl ToRelationshipName for &DancerRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.clone().as_relationship_name()
    }
}

impl ToRelationshipName for QueryRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.as_relationship_name()
    }
}

impl ToRelationshipName for &QueryRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.clone().as_relationship_name()
    }
}

impl ToRelationshipName for QueryDanceRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.as_relationship_name()
    }
}

impl ToRelationshipName for &QueryDanceRelationshipTypeName {
    fn to_relationship_name(self) -> RelationshipName {
        self.clone().as_relationship_name()
    }
}

impl ToRelationshipName for RelationshipName {
    fn to_relationship_name(self) -> RelationshipName {
        self // pass-through unchanged
    }
}

impl ToRelationshipName for &RelationshipName {
    fn to_relationship_name(self) -> RelationshipName {
        self.clone() // pass-through unchanged
    }
}

#[derive(Debug, Clone, VariantNames)]
pub enum CoreRelationshipTypeName {
    DescribedHolonType,
    EffectiveHolonDescriptorFor,
    EffectiveInstanceProperties,
    PropertyInEffectiveHolonDescriptor,
    EffectiveInstanceRelationships,
    DeclarationInEffectiveHolonDescriptor,
    /// Logical composed accessor selector; not a stored relationship on the result.
    NavigableRelationships,
    SingularNavigableRelationships,
    PluralNavigableRelationships,
    SingularNavigableInEffectiveHolonDescriptor,
    PluralNavigableInEffectiveHolonDescriptor,
    EffectiveAffordsDance,
    DanceInEffectiveHolonDescriptor,
    EffectiveAffordsCommand,
    CommandInEffectiveHolonDescriptor,
    EffectiveValidationBindings,
    ValidationRuleInEffectiveHolonDescriptor,
    EffectiveConstraints,
    ConstraintInEffectiveHolonDescriptor,
    EffectiveInstanceKeyRule,
    KeyRuleInEffectiveHolonDescriptor,
    EffectiveContributions,
    DerivedLineage,
    LineageOfDerivedDescriptor,
    DerivedConstraints,
    ConstraintInDerivedDescriptor,
    DerivedValidationBindings,
    ValidationBindingInDerivedDescriptor,
    DerivedOperators,
    OperatorInDerivedDescriptor,
    PreparedDerivedDescriptors,
    DerivedDescriptorRegistryFor,
    RequestedDescriptor,
    RequestedByDerivedDescriptorRequest,
    PreparedDescriptors,
    DescriptorRegistryFor,
    ContributionOfEffectiveHolonDescriptor,
    ContributionCollection,
    CollectionOfEffectiveContribution,
    ContributionMember,
    MemberOfEffectiveContribution,
    ContributionDeclaredOn,
    DeclarerOfEffectiveContribution,
    RequestedHolonType,
    RequestedByEffectiveHolonDescriptorRequest,
    AffordingHolon,
    AffordsCommand,
    AffordsDance,
    AffordsDanceInvocation,
    AffordsOperator,
    AffordsTransactionModel,
    ApplicableToDescriptorTypes,
    AvailableSchemas,
    BundleMembers,
    CollectionMembers,
    CommandAffordedBy,
    ComponentOf,
    Components,
    Constraints,
    Contains,
    DanceAffordedBy,
    RequestType,
    RequestTypeFor,
    Dependents,
    DependsOn,
    DescribedBy,
    Diagnostics,
    ElementType,
    ElementValueType,
    ElementValueTypeFor,
    Extends,
    FirstKeyRelationship,
    ForDance,
    HasInverse,
    HasImplementation,
    HasLoadError,
    HasValidationFinding,
    HasRelationshipReference,
    InstanceKeyRule,
    InstanceProperties,
    InstanceRelationshipFor,
    InstanceRelationships,
    Instances,
    InverseOf,
    OperandSpecifications,
    OperandSpecificationsForOperators,
    OperandValueType,
    OperandValueTypeForSpecifications,
    OwnedBy,
    Owns,
    Predecessor,
    Properties,
    PropertyName,
    Request,
    ReferenceSource,
    ReferenceTarget,
    RejectedHolons,
    Response,
    ResponseBody,
    ResponseBodyFor,
    ResponseFor,
    RuleOf,
    Rules,
    SavedHolons,
    SecondKeyRelationship,
    SourceOf,
    SourceType,
    Successor,
    TargetOf,
    TargetType,
    TemplateParameters,
    TransactionModelAffordedBy,
    ValidationRuleAffordedBy,
    ValidationBindings,
    ValidationFindingOf,
    ValidationBindingFor,
    ValueType,
    ValueTypeAffordedBy,
    ValueTypeFor,
    Variants,
}

impl CoreRelationshipTypeName {
    /// Canonical relationship descriptor key, retaining the declared endpoint identities.
    pub fn descriptor_key(&self, source: &MapString, target: &MapString) -> MapString {
        MapString(format!("({source})-[{}]->({target})", self.as_relationship_name()))
    }

    /// Canonical relationship name in ClassCase (UpperCamel).
    pub fn as_relationship_name(&self) -> RelationshipName {
        let pascal = format!("{self:?}").to_case(Case::UpperCamel);
        RelationshipName(MapString(pascal))
    }
}

/// Canonical DAHN relationship type names.
#[derive(Debug, Clone, Copy, VariantNames)]
pub enum DahnRelationshipTypeName {
    CompositionSubject,
    PropertyValueHolder,
    PropertyValueHolderOf,
    CompositionTheme,
    RequestedCompositionSlot,
    SelectedCollectionSource,
    InitialCollectionSource,
    CompositionReferences,
    AcceptsVisualizerType,
    HasApplicableVisualizer,
    HasSlot,
    ImplementedBy,
    UsageForAgent,
    HasPersonalVisualizerUsage,
    PreferenceForAgent,
    HasPersonalVisualizerPreference,
    PreferenceForSubjectType,
    PreferenceForSlot,
    PreferredVisualizer,
    PreferredUsage,
    DefaultForSlot,
    HasDefaultDeclaration,
    RecommendsVisualizer,
    DefaultForSubjectType,
    UsesVisualizer,
    ForSubjectType,
    ApplicableToType,
}

impl DahnRelationshipTypeName {
    /// Canonical relationship name in ClassCase (UpperCamel).
    pub fn as_relationship_name(&self) -> RelationshipName {
        RelationshipName(MapString(format!("{self:?}").to_case(Case::UpperCamel)))
    }
}

/// Canonical Dancer relationship type names.
#[derive(Debug, Clone, VariantNames)]
pub enum DancerRelationshipTypeName {
    AffordedByHolonSpace,
    AffordsDancer,
    HasExperienceVisualizerSlot,
}

impl DancerRelationshipTypeName {
    /// Canonical relationship name in ClassCase (UpperCamel).
    pub fn as_relationship_name(&self) -> RelationshipName {
        RelationshipName(MapString(format!("{self:?}").to_case(Case::UpperCamel)))
    }
}

/// Canonical Query Schema relationship type names consumed by the Query runtime (QRY1/QRY2/QRY4a).
#[derive(Debug, Clone, VariantNames)]
pub enum QueryRelationshipTypeName {
    BindingVariables,
    Bindings,
    BoundHolon,
    ExecutesExpression,
    ExecutesQuery,
    ExecutionResult,
    ExpansionPredicate,
    ExpressionExecutions,
    FocalSpace,
    GeneratedSchema,
    Input,
    Next,
    Operands,
    Operator,
    OrderBySpecs,
    Predicate,
    Predicates,
    ProjectionFields,
    ProjectionSpecification,
    Result,
    ResultBindingSchema,
    RootExpression,
    SeedPredicate,
    Selector,
    VariableType,
}

impl QueryRelationshipTypeName {
    /// Canonical relationship name in ClassCase (UpperCamel).
    pub fn as_relationship_name(&self) -> RelationshipName {
        RelationshipName(MapString(format!("{self:?}").to_case(Case::UpperCamel)))
    }
}

/// Canonical Query Dance Adapter Schema relationship type names.
#[derive(Debug, Clone, VariantNames)]
pub enum QueryDanceRelationshipTypeName {
    InitialInput,
    RequestParameters,
    RequestedQuery,
}

impl QueryDanceRelationshipTypeName {
    /// Canonical relationship name in ClassCase (UpperCamel).
    pub fn as_relationship_name(&self) -> RelationshipName {
        RelationshipName(MapString(format!("{self:?}").to_case(Case::UpperCamel)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_two_variants_convert_to_expected_strings() {
        for (name, expected) in [
            (CoreRelationshipTypeName::ApplicableToDescriptorTypes, "ApplicableToDescriptorTypes"),
            (CoreRelationshipTypeName::Components, "Components"),
        ] {
            assert_eq!(name.as_relationship_name().to_string(), expected);
        }
    }

    #[test]
    fn test_variant_string_conversion() {
        assert_eq!(
            RelationshipName(MapString("RejectedHolons".to_string())),
            CoreRelationshipTypeName::RejectedHolons.as_relationship_name()
        );
        assert_eq!(
            CoreRelationshipTypeName::ValidationBindingFor.as_relationship_name().to_string(),
            "ValidationBindingFor"
        );
        assert_eq!(
            RelationshipName(MapString("ComponentOf".to_string())),
            CoreRelationshipTypeName::ComponentOf.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("AffordsCommand".to_string())),
            CoreRelationshipTypeName::AffordsCommand.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("AffordsTransactionModel".to_string())),
            CoreRelationshipTypeName::AffordsTransactionModel.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("Extends".to_string())),
            CoreRelationshipTypeName::Extends.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("InstanceRelationshipFor".to_string())),
            CoreRelationshipTypeName::InstanceRelationshipFor.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("Properties".to_string())),
            CoreRelationshipTypeName::Properties.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("TransactionModelAffordedBy".to_string())),
            CoreRelationshipTypeName::TransactionModelAffordedBy.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("ValueTypeAffordedBy".to_string())),
            CoreRelationshipTypeName::ValueTypeAffordedBy.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("ValidationRuleAffordedBy".to_string())),
            CoreRelationshipTypeName::ValidationRuleAffordedBy.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("ValidationBindings".to_string())),
            CoreRelationshipTypeName::ValidationBindings.as_relationship_name()
        );
        assert_eq!(
            RelationshipName(MapString("RuleOf".to_string())),
            CoreRelationshipTypeName::RuleOf.as_relationship_name()
        );
    }

    #[test]
    fn descriptor_keys_preserve_inverse_collection_identity() {
        use crate::CoreHolonTypeName as H;
        assert_eq!(
            CoreRelationshipTypeName::AffordsCommand.descriptor_key(
                &H::HolonType.descriptor_key(&H::TypeDescriptor),
                &H::CommandType.descriptor_key(&H::HolonType),
            ),
            MapString(
                "(HolonType.TypeDescriptor)-[AffordsCommand]->(CommandType.HolonType)".into()
            )
        );
    }

    #[test]
    fn test_to_relationship_name_str_and_string() {
        assert_eq!(
            RelationshipName(MapString("InverseOf".to_string())),
            "INVERSE_OF".to_relationship_name() // canonicalized
        );
        assert_eq!(
            RelationshipName(MapString("AlreadyCanonical".to_string())),
            String::from("AlreadyCanonical").to_relationship_name() // pass-through
        );
    }
}
