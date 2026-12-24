use type_names::CoreValidationRuleName;

/// Commit enforcement is independent of attachment, registration and implementation
/// availability. A switchable rule's persistent activation is a separate concern.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EnforcementPolicy {
    AlwaysOn,
    Switchable,
}

/// Classifies every built-in rule before any activation decision.
pub(crate) fn enforcement_policy(rule: CoreValidationRuleName) -> EnforcementPolicy {
    use CoreValidationRuleName::*;

    match rule {
        AtMostOneDirectParent
        | AbstractPropertyParent
        | AcyclicExtendsLineage
        | ExtendsLineageTerminatesAtTypeDescriptor
        | UniqueTypeDescriptorRoot
        | LocalInstanceKindAnchorDesignation
        | InstanceKindAnchorsAreAbstract
        | TypeDescriptorRootKindException
        | DescribingCategoryCompatibility
        | DescriptorMetaTypeCorrespondence
        | NoInheritedMemberRedeclaration
        | UniqueSemanticMemberNames
        | WellFormedEffectiveMemberDefinitions
        | ContractMemberKindCompatibility
        | InheritedValueConstraintNonRelaxation
        | SchemaDependenciesAcyclic
        | UniquePropertyMemberBinding
        | AbstractMemberMinimumEnforcement
        | EnumTokenNonRetroactivity => EnforcementPolicy::AlwaysOn,
        RequiredPropertyPresence
        | PropertyValueConformance
        | NoUndescribedProperties
        | KeyUniqueness
        | BaseValueKindMatchesString
        | BaseValueKindMatchesInteger
        | BaseValueKindMatchesBoolean
        | BaseValueKindMatchesBytes
        | BaseValueKindMatchesEnum
        | EnumTokenMembership
        | EnumMemberNamesUnique
        | DefaultsRequireRequiredProperties
        | DefaultValueConformance
        | ConcreteDescribingType
        | CrossSchemaDependenciesDeclared => EnforcementPolicy::Switchable,
    }
}
