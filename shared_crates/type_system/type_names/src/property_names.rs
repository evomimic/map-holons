use base_types::MapString;
use convert_case::{Case, Casing};
use integrity_core_types::PropertyName;
use strum_macros::VariantNames;

pub trait ToPropertyName {
    fn to_property_name(self) -> PropertyName;
}

// --- Internal single point for canonicalization (ClassCase) ---
#[inline]
fn canonical_property_name<S: AsRef<str>>(s: S) -> PropertyName {
    PropertyName(MapString(s.as_ref().to_case(Case::UpperCamel)))
}

// --- to_property_name impls ---

impl ToPropertyName for &str {
    fn to_property_name(self) -> PropertyName {
        canonical_property_name(self) // canonicalize to ClassCase
    }
}

impl ToPropertyName for String {
    fn to_property_name(self) -> PropertyName {
        // Assume already canonical; pass through unchanged
        PropertyName(MapString(self))
    }
}

impl ToPropertyName for MapString {
    fn to_property_name(self) -> PropertyName {
        // Assume already canonical; pass through unchanged
        PropertyName(self)
    }
}

impl ToPropertyName for &MapString {
    fn to_property_name(self) -> PropertyName {
        // Assume already canonical; pass through unchanged (clone)
        PropertyName(self.clone())
    }
}

impl ToPropertyName for CorePropertyTypeName {
    fn to_property_name(self) -> PropertyName {
        self.as_property_name() // canonical via enum method
    }
}

impl ToPropertyName for &CorePropertyTypeName {
    fn to_property_name(self) -> PropertyName {
        self.clone().as_property_name() // canonical via enum method
    }
}

impl ToPropertyName for DahnPropertyTypeName {
    fn to_property_name(self) -> PropertyName {
        self.as_property_name()
    }
}

impl ToPropertyName for &DahnPropertyTypeName {
    fn to_property_name(self) -> PropertyName {
        self.clone().as_property_name()
    }
}

impl ToPropertyName for DancerPropertyTypeName {
    fn to_property_name(self) -> PropertyName {
        self.as_property_name()
    }
}

impl ToPropertyName for &DancerPropertyTypeName {
    fn to_property_name(self) -> PropertyName {
        self.clone().as_property_name()
    }
}

impl ToPropertyName for QueryPropertyTypeName {
    fn to_property_name(self) -> PropertyName {
        self.as_property_name()
    }
}

impl ToPropertyName for &QueryPropertyTypeName {
    fn to_property_name(self) -> PropertyName {
        self.clone().as_property_name()
    }
}

impl ToPropertyName for PropertyName {
    #[inline]
    fn to_property_name(self) -> PropertyName {
        self // pass-through unchanged
    }
}

impl ToPropertyName for &PropertyName {
    #[inline]
    fn to_property_name(self) -> PropertyName {
        self.clone() // pass-through unchanged
    }
}

#[derive(Debug, Clone, VariantNames)]
pub enum CorePropertyTypeName {
    ContributionPosition,
    DerivedOrigins,
    DerivedValueKind,
    DerivedRelationshipPolicy,
    DerivedInstanceTypeKind,
    PreparedSchema,
    AllowsDuplicates,
    Arity,
    CaseMatching,
    CommitRequestStatus,
    DescriptorResetRequired,
    CommitsAttempted,
    ConstraintName,
    Context,
    DanceDescription,
    DanceDiagnosticSeverity,
    DanceName,
    DanceSummary,
    DefaultValue,
    DefinesInstanceTypeKind,
    DeletionSemantic,
    Description,
    DiagnosticCode,
    DiagnosticMessage,
    DisplayName,
    DisplayNamePlural,
    ErrorCount,
    ErrorMessage,
    ErrorType,
    Entrypoint,
    Filename,
    HolonKey,
    HolonId,
    HolonsStaged,
    InstanceDeletionAllowed,
    InstanceVersioningAllowed,
    IsAbstractType,
    IsDefinitional,
    IsOrdered,
    IsRequired,
    IsValueRequired,
    Key,
    LinksCreated,
    LoadCommitStatus,
    LoaderHolonKey,
    LoaderReferenceContext,
    MapBoolean,
    MapBytes,
    MapInteger,
    MapString,
    Maximum,
    MaximumIsInclusive,
    MembershipFixedAtFirstCommit,
    Minimum,
    MinimumIsInclusive,
    OperandRole,
    OperandValueTypeRule,
    OperatorCategory,
    ProxyKey,
    ProxyId,
    PropertyName,
    RelationshipName,
    ResponseStatusCode,
    SchemaName,
    SpaceName,
    StartUtf8ByteOffset,
    TotalBundles,
    TotalLoaderHolons,
    TargetBinding,
    TemplateString,
    Type,
    TypeName,
    TypeNamePlural,
    ValidationActivation,
    ValidationViolationCount,
    ViolationKind,
    RuleIdentity,
    RuleCode,
    ConstraintIdentity,
    ConstraintTypeIdentity,
    Severity,
    SubjectKind,
    HolonIdentity,
    MemberName,
    TargetIdentity,
    Message,
    DescriptorIdentity,
    HolonsCommitted,
}

/// Canonical DAHN property type names.
#[derive(Debug, Clone, Copy, VariantNames)]
pub enum DahnPropertyTypeName {
    CompositionData,
    VisualizerArtifactDigest,
    VisualizerArtifactHandle,
    VisualizerImplementationKey,
    VisualizerImplementationRuntime,
    VisualizerModuleFormat,
    CompositionActivation,
    CompositionSubject,
    CompositionRole,
    VisualizerKind,
}

/// Canonical Dancer property type names.
#[derive(Debug, Clone, VariantNames)]
pub enum DancerPropertyTypeName {
    DancerPackageIdentity,
}

/// Canonical Query Schema property type names consumed by the Query runtime (QRY1/QRY2/QRY4a).
#[derive(Debug, Clone, VariantNames)]
pub enum QueryPropertyTypeName {
    BindingName,
    ExecutionStatus,
    ExpansionRelationshipName,
    LimitCount,
    NullPlacement,
    OperandValue,
    OutputIsRequired,
    OutputName,
    PropertyName,
    SkipCount,
    SortDirection,
    SourceBindingName,
    TargetBindingName,
    VariableName,
}

impl QueryPropertyTypeName {
    /// Canonical property name in ClassCase (UpperCamel).
    pub fn as_property_name(&self) -> PropertyName {
        PropertyName(MapString(format!("{self:?}").to_case(Case::UpperCamel)))
    }
}

impl DahnPropertyTypeName {
    /// Canonical property name in ClassCase (UpperCamel).
    pub fn as_property_name(&self) -> PropertyName {
        PropertyName(MapString(format!("{self:?}").to_case(Case::UpperCamel)))
    }
}

impl DancerPropertyTypeName {
    /// Canonical property name in ClassCase (UpperCamel).
    pub fn as_property_name(&self) -> PropertyName {
        PropertyName(MapString(format!("{self:?}").to_case(Case::UpperCamel)))
    }
}

impl CorePropertyTypeName {
    /// Canonical property name in ClassCase (UpperCamel).
    pub fn as_property_name(&self) -> PropertyName {
        let pascal = format!("{self:?}").to_case(Case::UpperCamel);
        PropertyName(MapString(pascal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_two_variants_convert_to_expected_strings() {
        for (name, expected) in [
            (CorePropertyTypeName::DefinesInstanceTypeKind, "DefinesInstanceTypeKind"),
            (CorePropertyTypeName::Minimum, "Minimum"),
            (CorePropertyTypeName::Maximum, "Maximum"),
            (CorePropertyTypeName::MinimumIsInclusive, "MinimumIsInclusive"),
            (CorePropertyTypeName::MaximumIsInclusive, "MaximumIsInclusive"),
            (CorePropertyTypeName::ConstraintName, "ConstraintName"),
            (CorePropertyTypeName::SchemaName, "SchemaName"),
        ] {
            assert_eq!(name.as_property_name().to_string(), expected);
        }
    }

    #[test]
    fn test_variant_string_conversion() {
        assert_eq!(
            PropertyName(MapString("ValidationViolationCount".to_string())),
            CorePropertyTypeName::ValidationViolationCount.as_property_name()
        );
        assert_eq!(
            PropertyName(MapString("AllowsDuplicates".to_string())),
            CorePropertyTypeName::AllowsDuplicates.as_property_name()
        );
        assert_eq!(
            PropertyName(MapString("Description".to_string())),
            CorePropertyTypeName::Description.as_property_name()
        );
        assert_eq!(
            PropertyName(MapString("PropertyName".to_string())),
            CorePropertyTypeName::PropertyName.as_property_name()
        );
        assert_eq!(
            PropertyName(MapString("TypeNamePlural".to_string())),
            CorePropertyTypeName::TypeNamePlural.as_property_name()
        );
    }

    #[test]
    fn test_to_property_name_str_and_string() {
        assert_eq!(
            PropertyName(MapString("IsValueRequired".to_string())),
            "is_value_required".to_property_name() // canonicalized
        );
        assert_eq!(
            PropertyName(MapString("AlreadyCanonical".to_string())),
            String::from("AlreadyCanonical").to_property_name() // pass-through
        );
    }
}
