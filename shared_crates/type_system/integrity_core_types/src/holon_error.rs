use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::pvl_error::PvlViolation;
use crate::validation_error::ValidationError;
use crate::LocalId;
use base_types::MapString;

/// Explains why a visible `Successor` traversal cannot represent a valid lineage.
#[derive(Debug, Clone, Serialize, Deserialize, Eq, PartialEq)]
pub enum LineageIntegrityReason {
    CycleDetected,
    InvalidSuccessorTarget { target: LocalId },
    MalformedSuccessorLink { detail: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, Error, Eq, PartialEq)]
pub enum HolonError {
    #[error("The saved-state Session has been retired")]
    ObsoleteSession,
    #[error("Persistence completed but cache Session reset failed: {0}")]
    CacheResetAfterCommit(String),
    #[error("Cache Error: {0}")]
    CacheError(String),
    #[error("Commit Failure {0}")]
    CommitFailure(String),
    #[error("Conductor call failed: {0}")]
    ConductorError(String),
    #[error("Persistence request did not execute: {0}")]
    PersistenceNotExecuted(Box<HolonError>),
    #[error("Persistence attempt rolled back: {error}")]
    CommitAborted { error: Box<HolonError>, candidate: Option<String> },
    #[error("Persistence outcome is unknown: {0}")]
    PersistenceOutcomeUnknown(String),
    #[error(
        "Cross-transaction reference: {reference_kind}({reference_id}) belongs to tx {reference_tx}, \
        but the active transaction is tx {context_tx}."
    )]
    CrossTransactionReference {
        reference_kind: String,
        reference_id: String,
        reference_tx: u64,
        context_tx: u64,
    },
    #[error(
        "You must remove related holons from {0} relationship before you can delete this holon."
    )]
    DeletionNotAllowed(String),
    #[error("Failed to downcast to {0}")]
    DowncastFailure(String),
    #[error("Multiple {0} found for: {1}")]
    DuplicateError(String, String),
    #[error("{0} field is missing")]
    EmptyField(String),
    #[error("Failed to Borrow {0}")]
    FailedToBorrow(String),
    #[error("Failed to acquire lock: {0}")]
    FailedToAcquireLock(String),
    #[error("Couldn't convert {0} into {1} ")]
    HashConversion(String, String),
    #[error("Holon not found: {0}")]
    HolonNotFound(String),
    #[error(
        "Multiple visible lineage heads for key {key} at roots {lineage_roots:?}: {head_ids:?}"
    )]
    MultipleLineageHeads { key: MapString, lineage_roots: Vec<LocalId>, head_ids: Vec<LocalId> },
    #[error("Lineage integrity error for key {key} at root {lineage_root:?}: {reason:?}")]
    LineageIntegrityError { key: MapString, lineage_root: LocalId, reason: LineageIntegrityReason },
    #[error("Index {0} into Holons Vector is Out of Range")]
    IndexOutOfRange(String),
    #[error(
        "Integer {value} is out of range for descriptor {descriptor}: min={min:?} \
        inclusive={min_inclusive}, max={max:?} inclusive={max_inclusive}"
    )]
    IntegerOutOfRange {
        value: i64,
        min: Option<i64>,
        max: Option<i64>,
        min_inclusive: bool,
        max_inclusive: bool,
        descriptor: String,
    },
    #[error("Invalid HolonReference, {0}")]
    InvalidHolonReference(String),
    #[error("Invalid wire format for {wire_type}: {reason}")]
    InvalidWireFormat { wire_type: String, reason: String },
    /// Used to indicate that one of the fields in self is not in the appropriate state.
    #[error("Invalid State: {0}")]
    InvalidState(String),
    #[error("Invalid Transition, {0}")]
    InvalidTransition(String),
    #[error("Invalid transaction lifecycle transition for tx {tx_id}: {from_state} -> {to_state}")]
    InvalidTransactionTransition { tx_id: u64, from_state: String, to_state: String },
    #[error("Invalid Type, {0}")]
    InvalidType(String),
    /// Used to indicate that one of the supplied parameters is not resolvable or not appropriate for this function.
    #[error("Invalid Parameter: {0}")]
    InvalidParameter(String),
    #[error("{0} is not a valid relationship for this source holon type {1}")]
    InvalidRelationship(String, String), // TODO: move this error to ValidationError
    #[error("Updates requires: {0}")]
    InvalidUpdate(String),
    #[error("Loader import file parsing failed: {0}")]
    LoaderParsingError(crate::LoaderParsingFailure),
    #[error("Miscellaneous error: {0}")]
    Misc(String),
    #[error("{0} relationship is missing StagedCollection")]
    MissingStagedCollection(String),
    #[error("Missing DescribedBy relationship for holon: {holon}")]
    MissingDescribedBy { holon: String },
    #[error("Multiple DescribedBy relationships found for holon {holon}: {count}")]
    MultipleDescribedBy { holon: String, count: usize },
    #[error("Multiple Extends relationships found for descriptor {descriptor}: {count}")]
    MultipleExtends { descriptor: String, count: usize },
    #[error("Cyclic Extends relationship detected for descriptor: {descriptor}")]
    CyclicExtends { descriptor: String },
    #[error("Descriptor kind mismatch for {descriptor}: expected {expected}, found {found}")]
    WrongDescriptorKind { expected: String, found: String, descriptor: String },
    #[error(
        "Duplicate inherited {kind} declaration named {name} found for descriptor {descriptor}"
    )]
    DuplicateInheritedDeclaration { kind: String, name: String, descriptor: String },
    #[error("Ambiguous relationship traversal {relationship} for descriptor {descriptor}")]
    AmbiguousRelationshipTraversal { relationship: String, descriptor: String },
    #[error("Missing required {relationship} relationship for descriptor {descriptor}")]
    MissingRequiredRelationship { relationship: String, descriptor: String },
    #[error(
        "Multiple related holons found for required-singular {relationship} relationship on descriptor {descriptor}: {count}"
    )]
    MultipleRelatedHolons { relationship: String, descriptor: String, count: usize },
    #[error("{kind} declaration named {name} not found for descriptor {descriptor}")]
    DescriptorDeclarationNotFound { kind: String, name: String, descriptor: String },
    #[error("Descriptor schema is invalid for {descriptor}: {kind:?}: {detail}")]
    DescriptorSchemaInvalid { kind: SchemaInvalidityKind, detail: String, descriptor: String },
    #[error(
        "Enum variant {variant} does not conform to value type {value_type} on descriptor {descriptor}: {detail}"
    )]
    EnumVariantNotInSchema {
        variant: String,
        value_type: String,
        descriptor: String,
        detail: String,
    },
    #[error("No effective key rule found for descriptor {descriptor}")]
    NoEffectiveKeyRule { descriptor: String },
    #[error("{0} access not allowed while holon is in {1} state")]
    NotAccessible(String, String),
    #[error("{0} Not Implemented")]
    NotImplemented(String),
    #[error("{0}")]
    PvlViolation(PvlViolation),
    #[error("Couldn't convert Record to {0}")]
    RecordConversion(String),
    #[error(
        "Reference context_binding failed for {reference_kind}: {reason} (id: {reference_id:?})"
    )]
    ReferenceBindingFailed { reference_kind: String, reference_id: Option<String>, reason: String },
    #[error("Reference resolution failed for {reference_kind}({reference_id}): {reason}")]
    ReferenceResolutionFailed { reference_kind: String, reference_id: String, reason: String },
    #[error("Service '{0}' is not available")]
    ServiceNotAvailable(String),
    /// Authored-literal failure with scalar semantics and identity-only provenance.
    /// Unlike UnsupportedValueConstraint’s readable labels, these fields carry reference ids.
    #[error(
        "Value constraint {constraint} ({constraint_type}) violated for {value_type}, \
         declared on {descriptor}: {code}: {detail}"
    )]
    ValueConstraintViolation {
        code: String,
        value_type: String,
        constraint: String,
        constraint_type: String,
        descriptor: String,
        detail: String,
    },
    #[error("Transaction {tx_id} is already committed")]
    TransactionAlreadyCommitted { tx_id: u64 },
    #[error("Transaction {tx_id} is currently committing and cannot accept external mutations")]
    TransactionCommitInProgress { tx_id: u64 },
    #[error("Transaction {tx_id} is not open (current state: {state})")]
    TransactionNotOpen { tx_id: u64, state: String },
    #[error("to {0}")]
    UnableToAddHolons(String),
    #[error("Unable to cast {0} into expected ValueType: {1}")]
    UnexpectedValueType(String, String),
    #[error("Unknown operator category: {value}")]
    UnknownOperatorCategory { value: String },
    #[error("Unknown case matching mode: {value}")]
    UnknownCaseMatching { value: String },
    #[error("Unknown operand value type rule: {value}")]
    UnknownOperandValueTypeRule { value: String },
    #[error("Operator {operator} has invalid metadata: {reason}")]
    InvalidOperatorMetadata { operator: String, reason: String },
    #[error("Operator {operator} expects {expected} authored operand(s), found {found}")]
    OperandCountMismatch { operator: String, expected: usize, found: usize },
    #[error(
        "Literal declared as {declared} is incompatible with operator {operator}, which requires {required}"
    )]
    IncompatibleLiteralType { declared: String, required: String, operator: String },
    #[error(
        "Value type {value_type} carries a {constraint_type} constraint (declared on {descriptor}) that has no available evaluator"
    )]
    UnsupportedValueConstraint { constraint_type: String, value_type: String, descriptor: String },
    #[error(
        "Operator {operator} is not supported for value type {value_type} on descriptor {descriptor}"
    )]
    UnsupportedOperator { operator: String, value_type: String, descriptor: String },
    #[error(
        "Unsupported staged relationship traversal {relationship} for descriptor {descriptor}"
    )]
    UnsupportedStagedTraversal { relationship: String, descriptor: String },
    #[error("Invalid UTF8: Couldn't convert {0} into {1}")]
    Utf8Conversion(String, String),
    #[error("Value kind mismatch for descriptor {descriptor}: expected {expected}, found {found}")]
    ValueKindMismatch { expected: String, found: String, descriptor: String },
    #[error("Validation error: {0}")]
    ValidationError(ValidationError),
    #[error("WasmError {0}")]
    WasmError(String),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Eq, PartialEq, Hash)]
pub enum SchemaInvalidityKind {
    ContradictoryConstraints,
    MissingConstraintParameter,
    IncompatibleConstraintFamily,
    UnsupportedExecutableConstraint,
    UnclassifiedConstraint,
    InvalidConstraintConfiguration,
}

// Remove this implementation - no longer needed with RwLock
//impl From<BorrowError> for HolonError {
//    fn from(error: BorrowError) -> Self {
//       HolonError::InvalidHolonReference(format!("Failed to borrow Rc<RefCell<Holon>>: {}", error))
//   }
//}

/// Payload-free discriminant of [`HolonError`].
///
/// Useful for asserting on error *kind* without matching on runtime-specific
/// payloads (strings, tx ids, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HolonErrorKind {
    ObsoleteSession,
    CacheResetAfterCommit,
    CacheError,
    CommitFailure,
    ConductorError,
    PersistenceNotExecuted,
    CommitAborted,
    PersistenceOutcomeUnknown,
    CrossTransactionReference,
    DeletionNotAllowed,
    DowncastFailure,
    DuplicateError,
    EmptyField,
    FailedToBorrow,
    FailedToAcquireLock,
    HashConversion,
    HolonNotFound,
    MultipleLineageHeads,
    LineageIntegrityError,
    IndexOutOfRange,
    IntegerOutOfRange,
    InvalidHolonReference,
    InvalidWireFormat,
    InvalidState,
    InvalidTransition,
    InvalidTransactionTransition,
    InvalidType,
    InvalidParameter,
    InvalidRelationship,
    InvalidUpdate,
    LoaderParsingError,
    Misc,
    MissingStagedCollection,
    MissingDescribedBy,
    MultipleDescribedBy,
    MultipleExtends,
    CyclicExtends,
    WrongDescriptorKind,
    DuplicateInheritedDeclaration,
    AmbiguousRelationshipTraversal,
    MissingRequiredRelationship,
    MultipleRelatedHolons,
    DescriptorDeclarationNotFound,
    DescriptorSchemaInvalid,
    EnumVariantNotInSchema,
    NoEffectiveKeyRule,
    NotAccessible,
    NotImplemented,
    PvlViolation,
    RecordConversion,
    ReferenceBindingFailed,
    ReferenceResolutionFailed,
    ServiceNotAvailable,
    ValueConstraintViolation,
    TransactionAlreadyCommitted,
    TransactionCommitInProgress,
    TransactionNotOpen,
    UnableToAddHolons,
    UnexpectedValueType,
    UnknownOperatorCategory,
    UnknownCaseMatching,
    UnknownOperandValueTypeRule,
    InvalidOperatorMetadata,
    OperandCountMismatch,
    IncompatibleLiteralType,
    UnsupportedValueConstraint,
    UnsupportedOperator,
    UnsupportedStagedTraversal,
    Utf8Conversion,
    ValueKindMismatch,
    ValidationError,
    WasmError,
}

impl From<&HolonError> for HolonErrorKind {
    fn from(error: &HolonError) -> Self {
        match error {
            HolonError::ObsoleteSession => Self::ObsoleteSession,
            HolonError::CacheResetAfterCommit(_) => Self::CacheResetAfterCommit,
            HolonError::CacheError(_) => Self::CacheError,
            HolonError::CommitFailure(_) => Self::CommitFailure,
            HolonError::ConductorError(_) => Self::ConductorError,
            HolonError::PersistenceNotExecuted(_) => Self::PersistenceNotExecuted,
            HolonError::CommitAborted { .. } => Self::CommitAborted,
            HolonError::PersistenceOutcomeUnknown(_) => Self::PersistenceOutcomeUnknown,
            HolonError::CrossTransactionReference { .. } => Self::CrossTransactionReference,
            HolonError::DeletionNotAllowed(_) => Self::DeletionNotAllowed,
            HolonError::DowncastFailure(_) => Self::DowncastFailure,
            HolonError::DuplicateError(_, _) => Self::DuplicateError,
            HolonError::EmptyField(_) => Self::EmptyField,
            HolonError::FailedToBorrow(_) => Self::FailedToBorrow,
            HolonError::FailedToAcquireLock(_) => Self::FailedToAcquireLock,
            HolonError::HashConversion(_, _) => Self::HashConversion,
            HolonError::HolonNotFound(_) => Self::HolonNotFound,
            HolonError::MultipleLineageHeads { .. } => Self::MultipleLineageHeads,
            HolonError::LineageIntegrityError { .. } => Self::LineageIntegrityError,
            HolonError::IndexOutOfRange(_) => Self::IndexOutOfRange,
            HolonError::IntegerOutOfRange { .. } => Self::IntegerOutOfRange,
            HolonError::InvalidHolonReference(_) => Self::InvalidHolonReference,
            HolonError::InvalidWireFormat { .. } => Self::InvalidWireFormat,
            HolonError::InvalidState(_) => Self::InvalidState,
            HolonError::InvalidTransition(_) => Self::InvalidTransition,
            HolonError::InvalidTransactionTransition { .. } => Self::InvalidTransactionTransition,
            HolonError::InvalidType(_) => Self::InvalidType,
            HolonError::InvalidParameter(_) => Self::InvalidParameter,
            HolonError::InvalidRelationship(_, _) => Self::InvalidRelationship,
            HolonError::InvalidUpdate(_) => Self::InvalidUpdate,
            HolonError::LoaderParsingError(_) => Self::LoaderParsingError,
            HolonError::Misc(_) => Self::Misc,
            HolonError::MissingStagedCollection(_) => Self::MissingStagedCollection,
            HolonError::MissingDescribedBy { .. } => Self::MissingDescribedBy,
            HolonError::MultipleDescribedBy { .. } => Self::MultipleDescribedBy,
            HolonError::MultipleExtends { .. } => Self::MultipleExtends,
            HolonError::CyclicExtends { .. } => Self::CyclicExtends,
            HolonError::WrongDescriptorKind { .. } => Self::WrongDescriptorKind,
            HolonError::DuplicateInheritedDeclaration { .. } => Self::DuplicateInheritedDeclaration,
            HolonError::AmbiguousRelationshipTraversal { .. } => {
                Self::AmbiguousRelationshipTraversal
            }
            HolonError::MissingRequiredRelationship { .. } => Self::MissingRequiredRelationship,
            HolonError::MultipleRelatedHolons { .. } => Self::MultipleRelatedHolons,
            HolonError::DescriptorDeclarationNotFound { .. } => Self::DescriptorDeclarationNotFound,
            HolonError::DescriptorSchemaInvalid { .. } => Self::DescriptorSchemaInvalid,
            HolonError::EnumVariantNotInSchema { .. } => Self::EnumVariantNotInSchema,
            HolonError::NoEffectiveKeyRule { .. } => Self::NoEffectiveKeyRule,
            HolonError::NotAccessible(_, _) => Self::NotAccessible,
            HolonError::NotImplemented(_) => Self::NotImplemented,
            HolonError::PvlViolation(_) => Self::PvlViolation,
            HolonError::RecordConversion(_) => Self::RecordConversion,
            HolonError::ReferenceBindingFailed { .. } => Self::ReferenceBindingFailed,
            HolonError::ReferenceResolutionFailed { .. } => Self::ReferenceResolutionFailed,
            HolonError::ServiceNotAvailable(_) => Self::ServiceNotAvailable,
            HolonError::ValueConstraintViolation { .. } => Self::ValueConstraintViolation,
            HolonError::TransactionAlreadyCommitted { .. } => Self::TransactionAlreadyCommitted,
            HolonError::TransactionCommitInProgress { .. } => Self::TransactionCommitInProgress,
            HolonError::TransactionNotOpen { .. } => Self::TransactionNotOpen,
            HolonError::UnableToAddHolons(_) => Self::UnableToAddHolons,
            HolonError::UnexpectedValueType(_, _) => Self::UnexpectedValueType,
            HolonError::UnknownOperatorCategory { .. } => Self::UnknownOperatorCategory,
            HolonError::UnknownCaseMatching { .. } => Self::UnknownCaseMatching,
            HolonError::UnknownOperandValueTypeRule { .. } => Self::UnknownOperandValueTypeRule,
            HolonError::InvalidOperatorMetadata { .. } => Self::InvalidOperatorMetadata,
            HolonError::OperandCountMismatch { .. } => Self::OperandCountMismatch,
            HolonError::IncompatibleLiteralType { .. } => Self::IncompatibleLiteralType,
            HolonError::UnsupportedValueConstraint { .. } => Self::UnsupportedValueConstraint,
            HolonError::UnsupportedOperator { .. } => Self::UnsupportedOperator,
            HolonError::UnsupportedStagedTraversal { .. } => Self::UnsupportedStagedTraversal,
            HolonError::Utf8Conversion(_, _) => Self::Utf8Conversion,
            HolonError::ValueKindMismatch { .. } => Self::ValueKindMismatch,
            HolonError::ValidationError(_) => Self::ValidationError,
            HolonError::WasmError(_) => Self::WasmError,
        }
    }
}

impl HolonError {
    pub fn combine_errors(errors: Vec<HolonError>) -> String {
        let mut combined = String::new();
        for (i, error) in errors.into_iter().enumerate() {
            if i > 0 {
                combined.push_str(", ");
            }
            combined.push_str(&error.to_string());
        }
        combined
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_errors_preserve_sdk_json_contract_in_both_directions() {
        use serde_json::json;
        let cases = [
            (
                HolonError::ValueConstraintViolation {
                    code: "StringLengthOutOfRange".into(),
                    value_type: "value-type".into(),
                    constraint: "constraint".into(),
                    constraint_type: "constraint-type".into(),
                    descriptor: "descriptor".into(),
                    detail: "measured 6 graphemes; required [0, 5]".into(),
                },
                json!({"ValueConstraintViolation": {"code": "StringLengthOutOfRange", "value_type": "value-type", "constraint": "constraint", "constraint_type": "constraint-type", "descriptor": "descriptor", "detail": "measured 6 graphemes; required [0, 5]"}}),
            ),
            (
                HolonError::UnsupportedValueConstraint {
                    constraint_type: "constraint-type".into(),
                    value_type: "value-type".into(),
                    descriptor: "descriptor".into(),
                },
                json!({"UnsupportedValueConstraint": {"constraint_type": "constraint-type", "value_type": "value-type", "descriptor": "descriptor"}}),
            ),
            (
                HolonError::IncompatibleLiteralType {
                    declared: "declared".into(),
                    required: "required".into(),
                    operator: "Contains".into(),
                },
                json!({"IncompatibleLiteralType": {"declared": "declared", "required": "required", "operator": "Contains"}}),
            ),
            (
                HolonError::ValueKindMismatch {
                    expected: "String".into(),
                    found: "Integer".into(),
                    descriptor: "descriptor".into(),
                },
                json!({"ValueKindMismatch": {"expected": "String", "found": "Integer", "descriptor": "descriptor"}}),
            ),
            (
                HolonError::MultipleDescribedBy { holon: "holon".into(), count: 2 },
                json!({"MultipleDescribedBy": {"holon": "holon", "count": 2}}),
            ),
            (
                HolonError::OperandCountMismatch {
                    operator: "Contains".into(),
                    expected: 1,
                    found: 2,
                },
                json!({"OperandCountMismatch": {"operator": "Contains", "expected": 1, "found": 2}}),
            ),
            (
                HolonError::MissingDescribedBy { holon: "holon".into() },
                json!({"MissingDescribedBy": {"holon": "holon"}}),
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(serde_json::to_value(&error).unwrap(), expected);
            assert_eq!(serde_json::from_value::<HolonError>(expected).unwrap(), error);
        }
        for (kind, wire_kind) in [
            (SchemaInvalidityKind::ContradictoryConstraints, "ContradictoryConstraints"),
            (SchemaInvalidityKind::MissingConstraintParameter, "MissingConstraintParameter"),
            (SchemaInvalidityKind::IncompatibleConstraintFamily, "IncompatibleConstraintFamily"),
            (
                SchemaInvalidityKind::UnsupportedExecutableConstraint,
                "UnsupportedExecutableConstraint",
            ),
            (SchemaInvalidityKind::UnclassifiedConstraint, "UnclassifiedConstraint"),
            (
                SchemaInvalidityKind::InvalidConstraintConfiguration,
                "InvalidConstraintConfiguration",
            ),
        ] {
            let error = HolonError::DescriptorSchemaInvalid {
                kind,
                descriptor: "descriptor".into(),
                detail: "invalid configuration".into(),
            };
            let expected = json!({"DescriptorSchemaInvalid": {"kind": wire_kind, "descriptor": "descriptor", "detail": "invalid configuration"}});
            assert_eq!(serde_json::to_value(&error).unwrap(), expected);
            assert_eq!(serde_json::from_value::<HolonError>(expected).unwrap(), error);
        }
        let error = HolonError::ValueConstraintViolation {
            code: "code".into(),
            value_type: "value-type".into(),
            constraint: "constraint".into(),
            constraint_type: "type".into(),
            descriptor: "descriptor".into(),
            detail: "detail".into(),
        };
        assert_eq!(HolonErrorKind::from(&error), HolonErrorKind::ValueConstraintViolation);
    }

    #[test]
    fn pvl_violation_preserves_structured_kind_and_deterministic_message() {
        let error = HolonError::PvlViolation(PvlViolation::EmptyPropertyName);

        assert_eq!(HolonErrorKind::from(&error), HolonErrorKind::PvlViolation);
        assert_eq!(error.to_string(), "MAP-PVL-1102: property name is empty");
    }
}

// impl fmt::Display for HolonError {
//     fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
//         match self {
//             HolonError::Misc(msg) => write!(f, "{msg}"),
//             // ...
//         }
//     }
// }

// impl fmt::Debug for HolonError {
//     fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
//         // Forward Debug to Display to avoid escaping
//         write!(f, "{self}")
//     }
// }
