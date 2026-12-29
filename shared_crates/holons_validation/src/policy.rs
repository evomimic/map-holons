//! Enforcement policy and persistent activation, independent of implementation availability.
use std::fmt;

use core_types::BaseValue;
use type_names::{CorePropertyTypeName, CoreValidationRuleName};

/// Commit enforcement is independent of attachment, registration and implementation
/// availability. A switchable obligation's persistent activation is a separate concern.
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

/// Policy of the obligation with this key. Rules outside the built-in vocabulary,
/// configured constraints and key rules are switchable.
pub(crate) fn obligation_policy(key: Option<&str>) -> EnforcementPolicy {
    key.and_then(CoreValidationRuleName::from_key)
        .map_or(EnforcementPolicy::Switchable, enforcement_policy)
}

/// Decoded `ValidationActivation` of one exact Rule or configured Constraint version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObligationActivation {
    Enabled,
    Disabled,
}

/// Why an obligation's activation cannot be used as authored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActivationDefect {
    Missing,
    Malformed(String),
    /// Always On obligations cannot be disabled.
    DisabledAlwaysOn,
}

impl fmt::Display for ActivationDefect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let property = CorePropertyTypeName::ValidationActivation.as_property_name();
        match self {
            Self::Missing => write!(formatter, "{property} is missing"),
            Self::Malformed(found) => {
                write!(
                    formatter,
                    "{property} must be the enum value Enabled or Disabled, not {found}"
                )
            }
            Self::DisabledAlwaysOn => {
                write!(formatter, "{property} must be Enabled because this rule is always enforced")
            }
        }
    }
}

/// An authored state or its defect; a failed read is never represented here.
pub(crate) type PreparedActivation = Result<ObligationActivation, ActivationDefect>;

/// Decodes the authored value. There is no default for a missing value.
pub(crate) fn decode_activation(value: Option<BaseValue>) -> PreparedActivation {
    match value {
        None => Err(ActivationDefect::Missing),
        Some(BaseValue::EnumValue(token)) => match token.0 .0.as_str() {
            "Enabled" => Ok(ObligationActivation::Enabled),
            "Disabled" => Ok(ObligationActivation::Disabled),
            other => Err(ActivationDefect::Malformed(format!("{other:?}"))),
        },
        Some(other) => Err(ActivationDefect::Malformed(format!("a {} value", other.kind()))),
    }
}

/// Reports a state that is unusable or that the obligation's policy prohibits.
pub(crate) fn activation_defect(
    policy: EnforcementPolicy,
    activation: &PreparedActivation,
) -> Option<ActivationDefect> {
    match (policy, activation) {
        (_, Err(defect)) => Some(defect.clone()),
        (EnforcementPolicy::AlwaysOn, Ok(ObligationActivation::Disabled)) => {
            Some(ActivationDefect::DisabledAlwaysOn)
        }
        (_, Ok(_)) => None,
    }
}
