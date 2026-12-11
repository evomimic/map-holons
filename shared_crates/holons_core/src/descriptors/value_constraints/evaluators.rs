use super::{Bound, IntegerInterval, MeasureBounds, ValueConstraintParameters};
use base_types::{BaseValue, PositionalStringTemplate, TemplateSyntaxError};
use std::fmt;
use unicode_segmentation::UnicodeSegmentation;

/// Stable semantic code for a violated string grapheme-length constraint.
pub const STRING_LENGTH_OUT_OF_RANGE: &str = "StringLengthOutOfRange";
/// Stable semantic code for a violated byte-length constraint.
pub const BYTES_LENGTH_OUT_OF_RANGE: &str = "BytesLengthOutOfRange";
/// Stable semantic code for a violated signed numeric-range constraint.
pub const NUMERIC_VALUE_OUT_OF_RANGE: &str = "NumericValueOutOfRange";
/// Stable semantic code for malformed positional string template source.
pub const POSITIONAL_STRING_TEMPLATE_SYNTAX_INVALID: &str = "PositionalStringTemplateSyntaxInvalid";

/// A decline leaves representation diagnosis to the consumer; it is never a pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstraintEvaluationOutcome {
    Satisfied,
    Violated(ConstraintViolationDetail),
    IncompatibleValueKind,
}

/// An observed scalar value or non-negative length, without widening signed integers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstraintMeasure {
    Length(u64),
    Integer(i64),
}

impl fmt::Display for ConstraintMeasure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length(value) => value.fmt(f),
            Self::Integer(value) => value.fmt(f),
        }
    }
}

/// Authored bounds and their measurement units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstraintBounds {
    /// Extended grapheme cluster bounds.
    StringLength(MeasureBounds),
    /// Byte length bounds.
    BytesLength(MeasureBounds),
    /// Number of scalar elements.
    ItemCount(MeasureBounds),
    /// Signed integer bounds.
    NumericRange(IntegerInterval),
}

/// Facts produced by the evaluator for a violated constraint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConstraintViolationEvidence {
    /// A measured value outside its authored bounds.
    Measured {
        /// Observed measure.
        measure: ConstraintMeasure,
        /// Required interval.
        bounds: ConstraintBounds,
    },
    /// Parser failure with its reason and decoded UTF-8 byte span.
    TemplateSyntax(TemplateSyntaxError),
    /// At least two scalar elements compare equal.
    DuplicateItems,
}

/// Pure evaluation evidence. Consumers attach subject and descriptor provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstraintViolationDetail {
    /// Stable semantic identifier.
    pub code: &'static str,
    /// Details specific to the evaluation failure.
    pub evidence: ConstraintViolationEvidence,
}

impl fmt::Display for ConstraintViolationDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (measure, bounds) = match &self.evidence {
            ConstraintViolationEvidence::Measured { measure, bounds } => (measure, bounds),
            ConstraintViolationEvidence::DuplicateItems => {
                return write!(f, "array contains duplicate elements")
            }
            ConstraintViolationEvidence::TemplateSyntax(error) => {
                return write!(f, "invalid positional template syntax: {error}");
            }
        };
        match bounds {
            ConstraintBounds::StringLength(bounds) => {
                write!(f, "measured {measure} graphemes; required ")?;
                display_measure_interval(f, bounds)
            }
            ConstraintBounds::ItemCount(bounds) => {
                write!(f, "measured {measure} items; required ")?;
                display_measure_interval(f, bounds)
            }
            ConstraintBounds::BytesLength(bounds) => {
                write!(f, "measured {measure} bytes; required ")?;
                display_measure_interval(f, bounds)
            }
            ConstraintBounds::NumericRange(bounds) => {
                write!(f, "measured {measure}; required ")?;
                display_interval(f, bounds.minimum, bounds.maximum)
            }
        }
    }
}

/// Lengths have a natural inclusive floor even when no minimum was authored.
fn display_measure_interval(f: &mut fmt::Formatter<'_>, bounds: &MeasureBounds) -> fmt::Result {
    let minimum = bounds.minimum.or(Some(Bound { value: 0, inclusive: true }));
    display_interval(f, minimum, bounds.maximum)
}

fn display_interval<T: fmt::Display>(
    f: &mut fmt::Formatter<'_>,
    minimum: Option<Bound<T>>,
    maximum: Option<Bound<T>>,
) -> fmt::Result {
    match minimum {
        Some(bound) => write!(f, "{}{}", if bound.inclusive { '[' } else { '(' }, bound.value)?,
        None => write!(f, "(-inf")?,
    }
    match maximum {
        Some(bound) => write!(f, ", {}{}", bound.value, if bound.inclusive { ']' } else { ')' }),
        None => write!(f, ", +inf)"),
    }
}

/// Compares endpoints directly: exclusive extrema and empty integer intervals need no arithmetic.
fn within_bounds<T: PartialOrd>(
    actual: T,
    minimum: &Option<Bound<T>>,
    maximum: &Option<Bound<T>>,
) -> bool {
    minimum.as_ref().is_none_or(|bound| {
        if bound.inclusive {
            actual >= bound.value
        } else {
            actual > bound.value
        }
    }) && maximum.as_ref().is_none_or(|bound| {
        if bound.inclusive {
            actual <= bound.value
        } else {
            actual < bound.value
        }
    })
}

/// Counts default extended grapheme clusters on the stored string without normalization.
fn evaluate_string_length(
    bounds: &MeasureBounds,
    value: &BaseValue,
) -> ConstraintEvaluationOutcome {
    let BaseValue::StringValue(value) = value else {
        return ConstraintEvaluationOutcome::IncompatibleValueKind;
    };
    let measured = value.0.graphemes(true).count() as u64;
    evaluate_measure(bounds, measured, STRING_LENGTH_OUT_OF_RANGE, ConstraintBounds::StringLength)
}

/// Counts bytes only for the native byte representation.
fn evaluate_bytes_length(bounds: &MeasureBounds, value: &BaseValue) -> ConstraintEvaluationOutcome {
    let BaseValue::BytesValue(value) = value else {
        return ConstraintEvaluationOutcome::IncompatibleValueKind;
    };
    evaluate_measure(
        bounds,
        value.0.len() as u64,
        BYTES_LENGTH_OUT_OF_RANGE,
        ConstraintBounds::BytesLength,
    )
}

fn evaluate_measure(
    bounds: &MeasureBounds,
    measured: u64,
    code: &'static str,
    evidence_bounds: fn(MeasureBounds) -> ConstraintBounds,
) -> ConstraintEvaluationOutcome {
    if within_bounds(measured, &bounds.minimum, &bounds.maximum) {
        ConstraintEvaluationOutcome::Satisfied
    } else {
        ConstraintEvaluationOutcome::Violated(ConstraintViolationDetail {
            code,
            evidence: ConstraintViolationEvidence::Measured {
                measure: ConstraintMeasure::Length(measured),
                bounds: evidence_bounds(*bounds),
            },
        })
    }
}

/// Evaluates signed integer endpoints without incrementing or decrementing them.
fn evaluate_numeric_range(
    bounds: &IntegerInterval,
    value: &BaseValue,
) -> ConstraintEvaluationOutcome {
    let BaseValue::IntegerValue(value) = value else {
        return ConstraintEvaluationOutcome::IncompatibleValueKind;
    };
    if within_bounds(value.0, &bounds.minimum, &bounds.maximum) {
        ConstraintEvaluationOutcome::Satisfied
    } else {
        ConstraintEvaluationOutcome::Violated(ConstraintViolationDetail {
            code: NUMERIC_VALUE_OUT_OF_RANGE,
            evidence: ConstraintViolationEvidence::Measured {
                measure: ConstraintMeasure::Integer(value.0),
                bounds: ConstraintBounds::NumericRange(*bounds),
            },
        })
    }
}

fn evaluate_template_syntax(value: &BaseValue) -> ConstraintEvaluationOutcome {
    let BaseValue::StringValue(value) = value else {
        return ConstraintEvaluationOutcome::IncompatibleValueKind;
    };
    match PositionalStringTemplate::validate_syntax(&value.0) {
        Ok(()) => ConstraintEvaluationOutcome::Satisfied,
        Err(error) => ConstraintEvaluationOutcome::Violated(ConstraintViolationDetail {
            code: POSITIONAL_STRING_TEMPLATE_SYNTAX_INVALID,
            evidence: ConstraintViolationEvidence::TemplateSyntax(error),
        }),
    }
}

impl ValueConstraintParameters {
    /// Parameters select their own evaluator, so dispatch cannot pair different families.
    pub fn evaluate(&self, value: &BaseValue) -> ConstraintEvaluationOutcome {
        match self {
            Self::ItemCount(bounds) => match value {
                BaseValue::ArrayValue(array) => evaluate_measure(
                    bounds,
                    array.len() as u64,
                    "ItemCountOutOfRange",
                    ConstraintBounds::ItemCount,
                ),
                _ => ConstraintEvaluationOutcome::IncompatibleValueKind,
            },
            Self::UniqueItems => match value {
                BaseValue::ArrayValue(array) if array.has_duplicates() => {
                    ConstraintEvaluationOutcome::Violated(ConstraintViolationDetail {
                        code: "DuplicateArrayItems",
                        evidence: ConstraintViolationEvidence::DuplicateItems,
                    })
                }
                BaseValue::ArrayValue(_) => ConstraintEvaluationOutcome::Satisfied,
                _ => ConstraintEvaluationOutcome::IncompatibleValueKind,
            },
            Self::StringLength(bounds) => evaluate_string_length(bounds, value),
            Self::BytesLength(bounds) => evaluate_bytes_length(bounds, value),
            Self::NumericRange(bounds) => evaluate_numeric_range(bounds, value),
            Self::PositionalStringTemplateSyntax => evaluate_template_syntax(value),
        }
    }
}
