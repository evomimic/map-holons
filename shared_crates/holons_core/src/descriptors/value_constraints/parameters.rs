use super::ValueConstraintFamily;

/// One authored endpoint; comparison uses its inclusivity without adjusting the value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound<T> {
    pub value: T,
    pub inclusive: bool,
}

/// Signed integer interval. An ordered interval need not contain an integer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntegerInterval {
    pub minimum: Option<Bound<i64>>,
    pub maximum: Option<Bound<i64>>,
}

/// Non-negative measure interval for length and item-count families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MeasureBounds {
    pub minimum: Option<Bound<u64>>,
    pub maximum: Option<Bound<u64>>,
}

/// Owned configuration after family validation, independent of schema references and findings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstraintParameters {
    StringLength(MeasureBounds),
    BytesLength(MeasureBounds),
    NumericRange(IntegerInterval),
    ItemCount(MeasureBounds),
    Cardinality {
        minimum: u64,
        maximum: Option<u64>,
    },
    UniqueItems,
    /// The syntax constraint has no authored parameters.
    PositionalStringTemplateSyntax,
}

/// Owned parameters for the supported value families.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueConstraintParameters {
    ItemCount(MeasureBounds),
    UniqueItems,
    StringLength(MeasureBounds),
    BytesLength(MeasureBounds),
    NumericRange(IntegerInterval),
    /// Evaluates template syntax with no authored parameters.
    PositionalStringTemplateSyntax,
}

impl ConstraintParameters {
    /// Returns executable value parameters; other families return `None`.
    pub fn value_parameters(&self) -> Option<ValueConstraintParameters> {
        match self {
            Self::StringLength(bounds) => Some(ValueConstraintParameters::StringLength(*bounds)),
            Self::BytesLength(bounds) => Some(ValueConstraintParameters::BytesLength(*bounds)),
            Self::NumericRange(bounds) => Some(ValueConstraintParameters::NumericRange(*bounds)),
            Self::PositionalStringTemplateSyntax => {
                Some(ValueConstraintParameters::PositionalStringTemplateSyntax)
            }
            Self::ItemCount(bounds) => Some(ValueConstraintParameters::ItemCount(*bounds)),
            Self::UniqueItems => Some(ValueConstraintParameters::UniqueItems),
            Self::Cardinality { .. } => None,
        }
    }
}

impl ValueConstraintParameters {
    /// Identifies the executable family for agreement with concrete-type support lookup.
    pub fn family(&self) -> ValueConstraintFamily {
        match self {
            Self::ItemCount(_) => ValueConstraintFamily::ItemCount,
            Self::UniqueItems => ValueConstraintFamily::UniqueItems,
            Self::StringLength(_) => ValueConstraintFamily::StringLength,
            Self::BytesLength(_) => ValueConstraintFamily::BytesLength,
            Self::NumericRange(_) => ValueConstraintFamily::NumericRange,
            Self::PositionalStringTemplateSyntax => {
                ValueConstraintFamily::PositionalStringTemplateSyntax
            }
        }
    }
}
