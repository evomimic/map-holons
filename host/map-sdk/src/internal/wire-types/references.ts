// ===========================================
// Scalar / Newtype Equivalents
// ===========================================

// These aliases mirror Rust transparent newtypes at the JSON layer.
export type TxId = number;
export type MapInteger = number;
export type MapString = string;
export type MapBytes = number[];
export type PropertyName = string;
export type RelationshipName = string;
export type LocalId = MapBytes;
export type OutboundProxyId = LocalId;
export type TemporaryId = string;

// ===========================================
// Identifier / Value Types
// ===========================================

/**
 * External holon id payload.
 *
 * `space_id` ultimately serializes as raw bytes because `OutboundProxyId`
 * wraps `LocalId`, which wraps `Vec<u8>`.
 */
export interface ExternalId {
  space_id: OutboundProxyId;
  local_id: LocalId;
}

// Externally-tagged enum: { Local: [...] } | { External: { ... } }
export type HolonId = { Local: LocalId } | { External: ExternalId };

/** Homogeneous scalar arrays; empty shapes decode but are invalid property assignments. */
export type ValueArray =
  | { String: string[] }
  | { Boolean: boolean[] }
  | { Integer: number[] }
  | { Enum: string[] }
  | { Bytes: MapBytes[] };

// Externally-tagged values used across wire results and command payloads.
export type BaseValue =
  | { StringValue: string }
  | { BooleanValue: boolean }
  | { IntegerValue: number }
  | { EnumValue: string }
  | { BytesValue: MapBytes }
  | { ArrayValue: ValueArray };

// BTreeMap<PropertyName, BaseValue> serialized with string keys.
export type PropertyMap = Record<string, BaseValue>;

// ===========================================
// Reference Types
// ===========================================

export interface TransientReferenceWire {
  tx_id: TxId;
  id: TemporaryId;
}

export interface StagedReferenceWire {
  tx_id: TxId;
  id: TemporaryId;
}

export interface SmartReferenceWire {
  holon_id: HolonId;
  smart_property_values: PropertyMap | null;
}

export type HolonReferenceWire =
  | { Transient: TransientReferenceWire }
  | { Staged: StagedReferenceWire }
  | { Smart: SmartReferenceWire };

// ===========================================
// Collection / Query Types
// ===========================================

export type CollectionState =
  | 'Immutable'
  | 'Fetched'
  | 'Transient'
  | 'Staged'
  | 'Saved'
  | 'Abandoned';

export interface HolonCollectionWire {
  state: CollectionState;
  members: HolonReferenceWire[];
  occurrence_ids?: string[] | null;
  keyed_index: Record<string, number>;
}

/**
 * Deprecated compatibility payload retained only for legacy dance/query flows.
 *
 * This remains operational so old-world dance ingress keeps working, but it is
 * not a canonical command-foundation type for new work.
 */
export interface QueryExpression {
  relationship_name: RelationshipName;
}

/**
 * Deprecated compatibility payload retained only inside legacy dance/query
 * request and response bodies.
 */
export interface NodeWire {
  source_holon: HolonReferenceWire;
  relationships: QueryPathMapWire | null;
}

/**
 * Deprecated compatibility payload family retained only for legacy dance/query
 * traversal results and requests.
 */
export interface NodeCollectionWire {
  members: NodeWire[];
  query_spec: QueryExpression | null;
}

/**
 * Deprecated compatibility payload retained only inside old-world query dance
 * traversal structures.
 */
export type QueryPathMapWire = Record<string, NodeCollectionWire>;

// ===========================================
// Holon Payload Types
// ===========================================

export type HolonState = 'Mutable' | 'Immutable';
export type SavedState = 'Deleted' | 'Fetched';
export type ValidationState =
  | 'NoDescriptor'
  | 'ValidationRequired'
  | 'Validated'
  | 'Invalid';

/** Identity-only semantic findings, matching Rust's default serde enum encoding. */
export type CommitValidationViolationKindWire =
  | 'NoDescriptor'
  | 'UnsupportedValidationRule'
  | { UnsupportedConstraintType: { constraint_identity: string; constraint_type_identity: string } }
  | { ConstraintViolation: { code: string; constraint_identity: string; constraint_type_identity: string } }
  | { RuleViolation: { code: string } }
  | 'UnresolvedLocalDependency'
  | 'RelationshipCoordinationRequired';

export type ValidationSubjectPathWire =
  | { Holon: { holon_identity: string } }
  | { Property: { holon_identity: string; name: string } }
  | { Value: { holon_identity: string; property: string } }
  | { ArrayElement: { holon_identity: string; property: string; index: number } }
  | { Relationship: { source_identity: string; name: string; target_identity: string } }
  | 'Transaction';

export type ValidationSeverityWire = 'Info' | 'Warning' | 'Error';

export interface CommitValidationViolationWire {
  kind: CommitValidationViolationKindWire;
  rule_key: string | null;
  severity: ValidationSeverityWire;
  subject: ValidationSubjectPathWire;
  descriptor_identity: string | null;
  message: string;
}

// `Committed` is the only tuple-like staged payload variant used here.
export type StagedState =
  | 'Abandoned'
  | 'ForCreate'
  | 'ForUpdate'
  | 'ForUpdateGraphOnly'
  | 'ForUpdateNewVersion'
  | { Committed: LocalId };

export type RelationshipCommitScope = 'Full' | 'TouchedOnly';

export interface TransientRelationshipMapWire {
  map: Record<string, HolonCollectionWire>;
}

export interface StagedRelationshipMapWire {
  map: Record<string, HolonCollectionWire>;
}

export interface TransientHolonWire {
  version: MapInteger;
  holon_state: HolonState;
  validation_state: ValidationState;
  property_map: PropertyMap;
  transient_relationships: TransientRelationshipMapWire;
  original_id: LocalId | null;
}

/** Identity-only mutation summaries; repeated occurrences make these conservative. */
export type PendingRelationshipTarget = { Saved: HolonId } | { Staged: TemporaryId };
export interface PendingDelta {
  added: PendingRelationshipTarget[];
  removed: PendingRelationshipTarget[];
  repeated_occurrence: boolean;
}

export interface StagedHolonWire {
  version: MapInteger;
  holon_state: HolonState;
  staged_state: StagedState;
  validation_state: ValidationState;
  validation_findings?: CommitValidationViolationWire[];
  property_map: PropertyMap;
  staged_relationships: StagedRelationshipMapWire;
  original_id: LocalId | null;
  versioned_source_id?: LocalId | null;
  touched_relationship_names?: RelationshipName[];
  pending_relationship_deltas: Record<string, PendingDelta>;
  relationship_commit_scope: RelationshipCommitScope;
}

export interface SavedHolonWire {
  holon_state: HolonState;
  validation_state: ValidationState;
  saved_id: LocalId;
  version: MapInteger;
  saved_state: SavedState;
  property_map: PropertyMap;
  original_id: LocalId | null;
}

export type HolonWire =
  | { Transient: TransientHolonWire }
  | { Staged: StagedHolonWire }
  | { Saved: SavedHolonWire };

// ===========================================
// Dance / Query Request and Response Types
// ===========================================

export type DanceTypeWire =
  | 'Standalone'
  // Deprecated compatibility branch for old-world query traversal dances.
  | { QueryMethod: NodeCollectionWire }
  | { CommandMethod: HolonReferenceWire }
  | { CloneMethod: HolonReferenceWire }
  | { NewVersionMethod: HolonId }
  | { DeleteMethod: LocalId };

export type RequestBodyWire =
  | 'None'
  | { Holon: HolonWire }
  | { TargetHolons: [RelationshipName, HolonReferenceWire[]] }
  | { TransientReference: TransientReferenceWire }
  | { HolonId: HolonId }
  | { Key: MapString }
  | { ParameterValues: PropertyMap }
  | { StagedRef: StagedReferenceWire }
  // Deprecated compatibility branch retained only for old-world query dance flows.
  | { QueryExpression: QueryExpression };

/**
 * Retained legacy dance ingress payload.
 *
 * `DanceRequestWire` remains operational for compatibility, but should not be
 * treated as the long-term command payload center for new work.
 */
export interface DanceRequestWire {
  dance_name: MapString;
  dance_type: DanceTypeWire;
  body: RequestBodyWire;
}

/**
 * Wire wrapper carrying a `HolonReferenceWire` to a canonical DanceInvocation holon.
 */
export interface DanceV2InvocationWire {
  invocation: HolonReferenceWire;
}

export type ResponseStatusCode =
  | 'OK'
  | 'Accepted'
  | 'BadRequest'
  | 'Unauthorized'
  | 'Forbidden'
  | 'NotFound'
  | 'Conflict'
  | 'UnprocessableEntity'
  | 'ServerError'
  | 'NotImplemented'
  | 'ServiceUnavailable';

export type ResponseBodyWire =
  | 'None'
  | { Holon: HolonWire }
  | { HolonCollection: HolonCollectionWire }
  | { Holons: HolonWire[] }
  | { HolonReference: HolonReferenceWire }
  // Deprecated compatibility branch retained only for old-world query dance results.
  | { NodeCollection: NodeCollectionWire };

/**
 * Transitional dance response payload retained as the command-result exception
 * for dance execution. Legacy query-shaped bodies may still appear inside it as
 * compatibility payloads.
 */
export interface DanceResponseWire {
  status_code: ResponseStatusCode;
  description: MapString;
  error?: HolonErrorWire;
  body: ResponseBodyWire;
  descriptor: HolonReferenceWire | null;
}

// ===========================================
// Domain Error Types
// ===========================================

// Nested payload for HolonError::ValidationError.
export type ValidationErrorWire =
  | { PropertyError: string }
  | { RelationshipError: string }
  | { DescriptorError: string }
  | { WasmError: string }
  | { JsonSchemaError: string };

export type LineageIntegrityReasonWire =
  | 'CycleDetected'
  | { InvalidSuccessorTarget: { target: LocalId } }
  | { MalformedSuccessorLink: { detail: string } };

export type PvlFieldWire =
  | 'PropertyName'
  | 'PropertyValueDiscriminant'
  | 'PropertyValue'
  | 'HolonNodeEntry'
  | 'PropertyMap'
  | 'TagHeader'
  | 'RelationshipName'
  | 'CanonicalKey'
  | 'PayloadVersion'
  | 'PayloadFlags'
  | 'OutboundProxyId'
  | 'OccurrenceId'
  | 'PropertySectionType'
  | 'PropertySection';

export type PvlMalformedReasonWire =
  | 'DecodeFailed'
  | 'InvalidFieldCombination'
  | 'NonCanonicalEncoding'
  | { MissingField: PvlFieldWire }
  | { InvalidDiscriminant: PvlFieldWire }
  | { InvalidUtf8: PvlFieldWire }
  | { InvalidLength: PvlFieldWire };

export type PvlViolationWire =
  | { EmptyCollection: { property_name: PropertyName } }
  | { InvalidCollectionElement: { property_name: PropertyName; item_index: number; violation: PvlViolationWire } }
  | { MalformedHolonNode: { reason: PvlMalformedReasonWire } }
  | { MalformedSmartLink: { reason: PvlMalformedReasonWire } }
  | {
      UnsupportedNativeValue: {
        property_name: PropertyName | null;
        value_kind: string;
      };
    }
  | { EmptyEnumValue: { property_name: PropertyName } }
  | {
      MalformedPropertyValue: {
        property_name: PropertyName;
        reason: PvlMalformedReasonWire;
      };
    }
  | { HolonNodeTooLarge: { actual_bytes: number; max_bytes: number } }
  | { TooManyProperties: { actual_count: number; max_count: number } }
  | { PropertyNameTooLong: { actual_bytes: number; max_bytes: number } }
  | {
      StringValueTooLarge: {
        property_name: PropertyName;
        actual_bytes: number;
        max_bytes: number;
      };
    }
  | {
      EnumValueTooLarge: {
        property_name: PropertyName;
        actual_bytes: number;
        max_bytes: number;
      };
    }
  | {
      BytesValueTooLarge: {
        property_name: PropertyName;
        actual_bytes: number;
        max_bytes: number;
      };
    }
  | { CanonicalKeyTooLarge: { actual_bytes: number; max_bytes: number } }
  | {
      CollectionTooLarge: {
        property_name: PropertyName;
        actual_items: number;
        max_items: number;
      };
    }
  | {
      ValueNestingTooDeep: {
        property_name: PropertyName;
        actual_depth: number;
        max_depth: number;
      };
    }
  | { SmartLinkTagTooLarge: { actual_bytes: number; max_bytes: number } }
  | { RelationshipNameTooLong: { actual_bytes: number; max_bytes: number } }
  | {
      IdentifierTooLong: {
        field_name: string;
        identifier_kind: string;
        actual_bytes: number;
        max_bytes: number;
      };
    }
  | 'EmptyPropertyName'
  | { InvalidPropertyName: { reason: string } }
  | 'EmptyRelationshipName'
  | { InvalidRelationshipName: { reason: string } }
  | {
      HeterogeneousCollection: {
        property_name: PropertyName;
        expected_kind: string;
        actual_kind: string;
        item_index: number;
      };
    }
  | {
      InvalidIdentifier: {
        field_name: string;
        identifier_kind: string;
        reason: string;
      };
    }
  | { EmptyIdentifier: { field_name: string; identifier_kind: string } }
  | { InvalidSmartLinkEndpoint: { endpoint: string; reason: string } }
  | {
      UnsupportedSmartLinkEndpointKind: {
        endpoint: string;
        endpoint_kind: string;
      };
    }
  | {
      InvalidLinkDeleteTarget: {
        expected_target_kind: string;
        actual_target_kind: string;
      };
    }
  | {
      InvalidUpdateTarget: {
        expected_target_kind: string;
        actual_target_kind: string;
      };
    }
  | { ImmutableNativeFieldChanged: { field_name: string } }
  | {
      InvalidDeleteTarget: {
        expected_target_kind: string;
        actual_target_kind: string;
      };
    };

export type SchemaInvalidityKindWire =
  | 'ContradictoryConstraints'
  | 'MissingConstraintParameter'
  | 'IncompatibleConstraintFamily'
  | 'UnsupportedExecutableConstraint'
  | 'UnclassifiedConstraint'
  | 'InvalidConstraintConfiguration';

/**
 * Wire-safe `HolonError`.
 *
 * This includes:
 * - unit-like string payload variants
 * - struct payload variants
 * - tuple payload variants encoded as arrays
 */
export type HolonErrorWire =
  | {
      ValueConstraintViolation: {
        code: string;
        value_type: string;
        constraint: string;
        constraint_type: string;
        descriptor: string;
        detail: string;
      };
    }
  | {
      DescriptorSchemaInvalid: {
        kind: SchemaInvalidityKindWire;
        detail: string;
        descriptor: string;
      };
    }
  | {
      UnsupportedValueConstraint: {
        constraint_type: string;
        value_type: string;
        descriptor: string;
      };
    }
  | { IncompatibleLiteralType: { declared: string; required: string; operator: string } }
  | { ValueKindMismatch: { expected: string; found: string; descriptor: string } }
  | { MultipleDescribedBy: { holon: string; count: number } }
  | { OperandCountMismatch: { operator: string; expected: number; found: number } }
  | { CacheError: string }
  | { CacheResetAfterCommit: string }
  | { CommitFailure: string }
  | { ConductorError: string }
  | { PersistenceNotExecuted: HolonErrorWire }
  | { CommitAborted: { error: HolonErrorWire; candidate: string | null } }
  | { PersistenceOutcomeUnknown: string }
  | {
      CrossTransactionReference: {
        reference_kind: string;
        reference_id: string;
        reference_tx: number;
        context_tx: number;
      };
    }
  | { DeletionNotAllowed: string }
  | { DowncastFailure: string }
  | { DuplicateError: [string, string] }
  | { EmptyField: string }
  | { NoEffectiveKeyRule: { descriptor: string } }
  | { WrongDescriptorKind: { expected: string; found: string; descriptor: string } }
  | { FailedToBorrow: string }
  | { FailedToAcquireLock: string }
  | { HashConversion: [string, string] }
  | { HolonNotFound: string }
  | {
      MultipleLineageHeads: {
        key: MapString;
        lineage_roots: LocalId[];
        head_ids: LocalId[];
      };
    }
  | {
      LineageIntegrityError: {
        key: MapString;
        lineage_root: LocalId;
        reason: LineageIntegrityReasonWire;
      };
    }
  | { IndexOutOfRange: string }
  | { InvalidHolonReference: string }
  | { InvalidWireFormat: { wire_type: string; reason: string } }
  | { InvalidState: string }
  | { InvalidTransition: string }
  | {
      InvalidTransactionTransition: {
        tx_id: number;
        from_state: string;
        to_state: string;
      };
    }
  | { InvalidType: string }
  | { InvalidParameter: string }
  | { InvalidRelationship: [string, string] }
  | { InvalidUpdate: string }
  | { LoaderParsingError: LoaderParsingFailureWire }
  | { Misc: string }
  | { MissingDescribedBy: { holon: string } }
  | { MissingStagedCollection: string }
  | { NotAccessible: [string, string] }
  | { NotImplemented: string }
  | { PvlViolation: PvlViolationWire }
  | { RecordConversion: string }
  | {
      ReferenceBindingFailed: {
        reference_kind: string;
        reference_id: string | null;
        reason: string;
      };
    }
  | {
      ReferenceResolutionFailed: {
        reference_kind: string;
        reference_id: string;
        reason: string;
      };
    }
  | { ServiceNotAvailable: string }
  | { TransactionAlreadyCommitted: { tx_id: number } }
  | { TransactionCommitInProgress: { tx_id: number } }
  | { TransactionNotOpen: { tx_id: number; state: string } }
  | { UnableToAddHolons: string }
  | { UnexpectedValueType: [string, string] }
  | { Utf8Conversion: [string, string] }
  | { ValidationError: ValidationErrorWire }
  | { WasmError: string };

// ===========================================
// Shared Guard Helpers
// ===========================================

type UnknownRecord = Record<string, unknown>;

const UUID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

const COLLECTION_STATES = new Set<CollectionState>([
  'Immutable',
  'Fetched',
  'Transient',
  'Staged',
  'Saved',
  'Abandoned',
]);

const HOLON_STATES = new Set<HolonState>(['Mutable', 'Immutable']);
const SAVED_STATES = new Set<SavedState>(['Deleted', 'Fetched']);
const VALIDATION_STATES = new Set<ValidationState>([
  'NoDescriptor',
  'ValidationRequired',
  'Validated',
  'Invalid',
]);

const PVL_FIELDS = new Set<PvlFieldWire>([
  'PropertyName',
  'PropertyValueDiscriminant',
  'PropertyValue',
  'HolonNodeEntry',
  'PropertyMap',
  'TagHeader',
  'RelationshipName',
  'CanonicalKey',
  'PayloadVersion',
  'PayloadFlags',
  'OutboundProxyId',
  'OccurrenceId',
  'PropertySectionType',
  'PropertySection',
]);

const RESPONSE_STATUS_CODES = new Set<ResponseStatusCode>([
  'OK',
  'Accepted',
  'BadRequest',
  'Unauthorized',
  'Forbidden',
  'NotFound',
  'Conflict',
  'UnprocessableEntity',
  'ServerError',
  'NotImplemented',
  'ServiceUnavailable',
]);

/**
 * Narrow unknown values to plain objects so the rest of the wire guards can
 * inspect serde-produced records safely.
 */
export function isRecord(value: unknown): value is UnknownRecord {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/**
 * Helper for externally-tagged enum objects that should contain exactly one key.
 */
export function hasSingleKey<K extends string>(
  value: unknown,
  key: K,
): value is Record<K, unknown> {
  return isRecord(value) && Object.keys(value).length === 1 && key in value;
}

export function isString(value: unknown): value is string {
  return typeof value === 'string';
}

export function isNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value);
}

export function isNullable<T>(
  value: unknown,
  guard: (candidate: unknown) => candidate is T,
): value is T | null {
  return value === null || guard(value);
}

export function isStringRecord<T>(
  value: unknown,
  itemGuard: (candidate: unknown) => candidate is T,
): value is Record<string, T> {
  return isRecord(value) && Object.values(value).every(itemGuard);
}

// Internal helper for `{ VariantName: payload }` serde enum objects.
function isTaggedValue<T>(
  value: unknown,
  key: string,
  guard: (candidate: unknown) => candidate is T,
): boolean {
  return hasSingleKey(value, key) && guard(value[key]);
}

function isStringPair(value: unknown): value is [string, string] {
  return (
    Array.isArray(value) &&
    value.length === 2 &&
    value.every((item) => typeof item === 'string')
  );
}

export function isLocalId(value: unknown): value is LocalId {
  return isMapBytes(value);
}

export function isMapBytes(value: unknown): value is MapBytes {
  return (
    Array.isArray(value) &&
    value.every(
      (item) =>
        typeof item === 'number' &&
        Number.isInteger(item) &&
        // Bytes are serialized as u8 arrays.
        item >= 0 &&
        item <= 255,
    )
  );
}

export function isTemporaryId(value: unknown): value is TemporaryId {
  return typeof value === 'string' && UUID_PATTERN.test(value);
}

export function isHolonId(value: unknown): value is HolonId {
  return (
    isTaggedValue(value, 'Local', isLocalId) ||
    isTaggedValue(
      value,
      'External',
      (candidate): candidate is ExternalId =>
        isRecord(candidate) &&
        isLocalId(candidate['space_id']) &&
        isLocalId(candidate['local_id']),
    )
  );
}

/** Checks decoded array shape using the same numeric representation as scalar values. */
export function isValueArray(value: unknown): value is ValueArray {
  const items = <T>(guard: (item: unknown) => item is T) =>
    (candidate: unknown): candidate is T[] => Array.isArray(candidate) && candidate.every(guard);
  return isTaggedValue(value, 'String', items(isString)) ||
    isTaggedValue(value, 'Boolean', items((item): item is boolean => typeof item === 'boolean')) ||
    isTaggedValue(value, 'Integer', items(isNumber)) ||
    isTaggedValue(value, 'Enum', items(isString)) ||
    isTaggedValue(value, 'Bytes', items(isMapBytes));
}

export function isBaseValue(value: unknown): value is BaseValue {
  return (
    isTaggedValue(value, 'StringValue', isString) ||
    isTaggedValue(value, 'BooleanValue', (candidate): candidate is boolean =>
      typeof candidate === 'boolean',
    ) ||
    isTaggedValue(value, 'IntegerValue', isNumber) ||
    isTaggedValue(value, 'EnumValue', isString) ||
    isTaggedValue(value, 'BytesValue', isMapBytes) ||
    isTaggedValue(value, 'ArrayValue', isValueArray)
  );
}

export function isPropertyMap(value: unknown): value is PropertyMap {
  return isStringRecord(value, isBaseValue);
}

export function isTransientReferenceWire(
  value: unknown,
): value is TransientReferenceWire {
  return isRecord(value) && isNumber(value['tx_id']) && isTemporaryId(value['id']);
}

export function isStagedReferenceWire(value: unknown): value is StagedReferenceWire {
  return isRecord(value) && isNumber(value['tx_id']) && isTemporaryId(value['id']);
}

export function isSmartReferenceWire(value: unknown): value is SmartReferenceWire {
  return (
    isRecord(value) &&
    isHolonId(value['holon_id']) &&
    isNullable(value['smart_property_values'], isPropertyMap)
  );
}

export function isHolonReferenceWire(value: unknown): value is HolonReferenceWire {
  return (
    isTaggedValue(value, 'Transient', isTransientReferenceWire) ||
    isTaggedValue(value, 'Staged', isStagedReferenceWire) ||
    isTaggedValue(value, 'Smart', isSmartReferenceWire)
  );
}

// ===========================================
// Collection / Query Guards
// ===========================================
//
// The query-shaped guards below remain so legacy dance/query payloads stay
// decodable. They should not be mistaken for the canonical new command
// contract posture.

export function isCollectionState(value: unknown): value is CollectionState {
  return typeof value === 'string' && COLLECTION_STATES.has(value as CollectionState);
}

// Ignore cached property payloads when comparing the target of membership identity.
function collectionTargetIdentity(reference: HolonReferenceWire): string {
  if ('Transient' in reference) return JSON.stringify(['Transient', reference.Transient.tx_id, reference.Transient.id]);
  if ('Staged' in reference) return JSON.stringify(['Staged', reference.Staged.tx_id, reference.Staged.id]);
  const id = reference.Smart.holon_id;
  return 'Local' in id ? JSON.stringify(['Local', id.Local]) : JSON.stringify(['External', id.External.space_id, id.External.local_id]);
}

export function isHolonCollectionWire(value: unknown): value is HolonCollectionWire {
  if (!isRecord(value) || !isCollectionState(value['state']) ||
      !Array.isArray(value['members']) || !value['members'].every(isHolonReferenceWire)) {
    return false;
  }
  const members = value['members'];
  if (!isStringRecord(value['keyed_index'], (index): index is number =>
      typeof index === 'number' && Number.isSafeInteger(index) && index >= 0 && index < members.length)) {
    return false;
  }
  const ids = value['occurrence_ids'];
  if (ids === undefined || ids === null) return true;
  if (!Array.isArray(ids) || ids.length !== members.length) return false;
  const seen = new Set<string>();
  return ids.every((id, index) => {
    if (typeof id !== 'string' || id.length === 0) return false;
    const identity = JSON.stringify([id, collectionTargetIdentity(members[index]!)]);
    if (seen.has(identity)) return false;
    seen.add(identity);
    return true;
  });
}

export function isQueryExpression(value: unknown): value is QueryExpression {
  return isRecord(value) && isString(value['relationship_name']);
}

export function isQueryPathMapWire(value: unknown): value is QueryPathMapWire {
  return isStringRecord(value, isNodeCollectionWire);
}

export function isNodeWire(value: unknown): value is NodeWire {
  return (
    isRecord(value) &&
    isHolonReferenceWire(value['source_holon']) &&
    isNullable(value['relationships'], isQueryPathMapWire)
  );
}

export function isNodeCollectionWire(value: unknown): value is NodeCollectionWire {
  return (
    isRecord(value) &&
    Array.isArray(value['members']) &&
    value['members'].every(isNodeWire) &&
    isNullable(value['query_spec'], isQueryExpression)
  );
}

// ===========================================
// Holon Payload Guards
// ===========================================

export function isHolonState(value: unknown): value is HolonState {
  return typeof value === 'string' && HOLON_STATES.has(value as HolonState);
}

export function isSavedState(value: unknown): value is SavedState {
  return typeof value === 'string' && SAVED_STATES.has(value as SavedState);
}

export function isValidationState(value: unknown): value is ValidationState {
  return (
    typeof value === 'string' &&
    VALIDATION_STATES.has(value as ValidationState)
  );
}

export function isStagedState(value: unknown): value is StagedState {
  return (
    value === 'Abandoned' ||
    value === 'ForCreate' ||
    value === 'ForUpdate' ||
    value === 'ForUpdateGraphOnly' ||
    value === 'ForUpdateNewVersion' ||
    isTaggedValue(value, 'Committed', isLocalId)
  );
}

export function isTransientRelationshipMapWire(
  value: unknown,
): value is TransientRelationshipMapWire {
  return (
    isRecord(value) &&
    isStringRecord(value['map'], isHolonCollectionWire)
  );
}

export function isStagedRelationshipMapWire(
  value: unknown,
): value is StagedRelationshipMapWire {
  return isRecord(value) && isStringRecord(value['map'], isHolonCollectionWire);
}

export function isValidationErrorWire(value: unknown): value is ValidationErrorWire {
  return (
    isTaggedValue(value, 'PropertyError', isString) ||
    isTaggedValue(value, 'RelationshipError', isString) ||
    isTaggedValue(value, 'DescriptorError', isString) ||
    isTaggedValue(value, 'WasmError', isString) ||
    isTaggedValue(value, 'JsonSchemaError', isString)
  );
}

export function isPvlFieldWire(value: unknown): value is PvlFieldWire {
  return typeof value === 'string' && PVL_FIELDS.has(value as PvlFieldWire);
}

export function isPvlMalformedReasonWire(
  value: unknown,
): value is PvlMalformedReasonWire {
  return (
    value === 'DecodeFailed' ||
    value === 'InvalidFieldCombination' ||
    value === 'NonCanonicalEncoding' ||
    isTaggedValue(value, 'MissingField', isPvlFieldWire) ||
    isTaggedValue(value, 'InvalidDiscriminant', isPvlFieldWire) ||
    isTaggedValue(value, 'InvalidUtf8', isPvlFieldWire) ||
    isTaggedValue(value, 'InvalidLength', isPvlFieldWire)
  );
}

function isMalformedPvlPayload(
  value: unknown,
): value is { reason: PvlMalformedReasonWire } {
  return isRecord(value) && isPvlMalformedReasonWire(value['reason']);
}

function isByteLimitPayload(
  value: unknown,
): value is { actual_bytes: number; max_bytes: number } {
  return (
    isRecord(value) &&
    isNumber(value['actual_bytes']) &&
    isNumber(value['max_bytes'])
  );
}

function isPropertyByteLimitPayload(
  value: unknown,
): value is {
  property_name: PropertyName;
  actual_bytes: number;
  max_bytes: number;
} {
  return (
    isRecord(value) &&
    isString(value['property_name']) &&
    isNumber(value['actual_bytes']) &&
    isNumber(value['max_bytes'])
  );
}

function isTargetKindPayload(
  value: unknown,
): value is { expected_target_kind: string; actual_target_kind: string } {
  return (
    isRecord(value) &&
    isString(value['expected_target_kind']) &&
    isString(value['actual_target_kind'])
  );
}

export function isPvlViolationWire(value: unknown): value is PvlViolationWire {
  return (
    value === 'EmptyPropertyName' ||
    value === 'EmptyRelationshipName' ||
    isTaggedValue(value, 'EmptyCollection', (candidate): candidate is { property_name: PropertyName } => isRecord(candidate) && isString(candidate['property_name'])) ||
    isTaggedValue(value, 'InvalidCollectionElement', (candidate): candidate is { property_name: PropertyName; item_index: number; violation: PvlViolationWire } =>
      isRecord(candidate) && isString(candidate['property_name']) && typeof candidate['item_index'] === 'number' && Number.isInteger(candidate['item_index']) && candidate['item_index'] >= 0 &&
      !hasSingleKey(candidate['violation'], 'InvalidCollectionElement') && isPvlViolationWire(candidate['violation'])) ||
    isTaggedValue(value, 'MalformedHolonNode', isMalformedPvlPayload) ||
    isTaggedValue(value, 'MalformedSmartLink', isMalformedPvlPayload) ||
    isTaggedValue(
      value,
      'UnsupportedNativeValue',
      (
        candidate,
      ): candidate is {
        property_name: PropertyName | null;
        value_kind: string;
      } =>
        isRecord(candidate) &&
        isNullable(candidate['property_name'], isString) &&
        isString(candidate['value_kind']),
    ) ||
    isTaggedValue(
      value,
      'EmptyEnumValue',
      (candidate): candidate is { property_name: PropertyName } =>
        isRecord(candidate) && isString(candidate['property_name']),
    ) ||
    isTaggedValue(
      value,
      'MalformedPropertyValue',
      (
        candidate,
      ): candidate is {
        property_name: PropertyName;
        reason: PvlMalformedReasonWire;
      } =>
        isRecord(candidate) &&
        isString(candidate['property_name']) &&
        isPvlMalformedReasonWire(candidate['reason']),
    ) ||
    isTaggedValue(value, 'HolonNodeTooLarge', isByteLimitPayload) ||
    isTaggedValue(
      value,
      'TooManyProperties',
      (candidate): candidate is { actual_count: number; max_count: number } =>
        isRecord(candidate) &&
        isNumber(candidate['actual_count']) &&
        isNumber(candidate['max_count']),
    ) ||
    isTaggedValue(value, 'PropertyNameTooLong', isByteLimitPayload) ||
    isTaggedValue(value, 'StringValueTooLarge', isPropertyByteLimitPayload) ||
    isTaggedValue(value, 'EnumValueTooLarge', isPropertyByteLimitPayload) ||
    isTaggedValue(value, 'BytesValueTooLarge', isPropertyByteLimitPayload) ||
    isTaggedValue(value, 'CanonicalKeyTooLarge', isByteLimitPayload) ||
    isTaggedValue(
      value,
      'CollectionTooLarge',
      (
        candidate,
      ): candidate is {
        property_name: PropertyName;
        actual_items: number;
        max_items: number;
      } =>
        isRecord(candidate) &&
        isString(candidate['property_name']) &&
        isNumber(candidate['actual_items']) &&
        isNumber(candidate['max_items']),
    ) ||
    isTaggedValue(
      value,
      'ValueNestingTooDeep',
      (
        candidate,
      ): candidate is {
        property_name: PropertyName;
        actual_depth: number;
        max_depth: number;
      } =>
        isRecord(candidate) &&
        isString(candidate['property_name']) &&
        isNumber(candidate['actual_depth']) &&
        isNumber(candidate['max_depth']),
    ) ||
    isTaggedValue(value, 'SmartLinkTagTooLarge', isByteLimitPayload) ||
    isTaggedValue(value, 'RelationshipNameTooLong', isByteLimitPayload) ||
    isTaggedValue(
      value,
      'IdentifierTooLong',
      (
        candidate,
      ): candidate is {
        field_name: string;
        identifier_kind: string;
        actual_bytes: number;
        max_bytes: number;
      } =>
        isRecord(candidate) &&
        isString(candidate['field_name']) &&
        isString(candidate['identifier_kind']) &&
        isNumber(candidate['actual_bytes']) &&
        isNumber(candidate['max_bytes']),
    ) ||
    isTaggedValue(
      value,
      'InvalidPropertyName',
      (candidate): candidate is { reason: string } =>
        isRecord(candidate) && isString(candidate['reason']),
    ) ||
    isTaggedValue(
      value,
      'InvalidRelationshipName',
      (candidate): candidate is { reason: string } =>
        isRecord(candidate) && isString(candidate['reason']),
    ) ||
    isTaggedValue(
      value,
      'HeterogeneousCollection',
      (
        candidate,
      ): candidate is {
        property_name: PropertyName;
        expected_kind: string;
        actual_kind: string;
        item_index: number;
      } =>
        isRecord(candidate) &&
        isString(candidate['property_name']) &&
        isString(candidate['expected_kind']) &&
        isString(candidate['actual_kind']) &&
        isNumber(candidate['item_index']),
    ) ||
    isTaggedValue(
      value,
      'InvalidIdentifier',
      (
        candidate,
      ): candidate is {
        field_name: string;
        identifier_kind: string;
        reason: string;
      } =>
        isRecord(candidate) &&
        isString(candidate['field_name']) &&
        isString(candidate['identifier_kind']) &&
        isString(candidate['reason']),
    ) ||
    isTaggedValue(
      value,
      'EmptyIdentifier',
      (candidate): candidate is { field_name: string; identifier_kind: string } =>
        isRecord(candidate) &&
        isString(candidate['field_name']) &&
        isString(candidate['identifier_kind']),
    ) ||
    isTaggedValue(
      value,
      'InvalidSmartLinkEndpoint',
      (candidate): candidate is { endpoint: string; reason: string } =>
        isRecord(candidate) &&
        isString(candidate['endpoint']) &&
        isString(candidate['reason']),
    ) ||
    isTaggedValue(
      value,
      'UnsupportedSmartLinkEndpointKind',
      (candidate): candidate is { endpoint: string; endpoint_kind: string } =>
        isRecord(candidate) &&
        isString(candidate['endpoint']) &&
        isString(candidate['endpoint_kind']),
    ) ||
    isTaggedValue(value, 'InvalidLinkDeleteTarget', isTargetKindPayload) ||
    isTaggedValue(value, 'InvalidUpdateTarget', isTargetKindPayload) ||
    isTaggedValue(
      value,
      'ImmutableNativeFieldChanged',
      (candidate): candidate is { field_name: string } =>
        isRecord(candidate) && isString(candidate['field_name']),
    ) ||
    isTaggedValue(value, 'InvalidDeleteTarget', isTargetKindPayload)
  );
}

export function isLineageIntegrityReasonWire(
  value: unknown,
): value is LineageIntegrityReasonWire {
  return (
    value === 'CycleDetected' ||
    isTaggedValue(
      value,
      'InvalidSuccessorTarget',
      (candidate): candidate is { target: LocalId } =>
        isRecord(candidate) && isLocalId(candidate['target']),
    ) ||
    isTaggedValue(
      value,
      'MalformedSuccessorLink',
      (candidate): candidate is { detail: string } =>
        isRecord(candidate) && isString(candidate['detail']),
    )
  );
}

export function isSchemaInvalidityKindWire(value: unknown): value is SchemaInvalidityKindWire {
  return value === 'ContradictoryConstraints' ||
    value === 'MissingConstraintParameter' ||
    value === 'IncompatibleConstraintFamily' ||
    value === 'UnsupportedExecutableConstraint' ||
    value === 'UnclassifiedConstraint' ||
    value === 'InvalidConstraintConfiguration';
}

export function isHolonErrorWire(value: unknown): value is HolonErrorWire {
  return (
    isTaggedValue(
      value,
      'ValueConstraintViolation',
      (candidate): candidate is { code: string; value_type: string; constraint: string; constraint_type: string; descriptor: string; detail: string } =>
        isRecord(candidate) &&
        isString(candidate['code']) &&
        isString(candidate['value_type']) &&
        isString(candidate['constraint']) &&
        isString(candidate['constraint_type']) &&
        isString(candidate['descriptor']) &&
        isString(candidate['detail']),
    ) ||
    isTaggedValue(
      value,
      'DescriptorSchemaInvalid',
      (candidate): candidate is { kind: SchemaInvalidityKindWire; detail: string; descriptor: string } =>
        isRecord(candidate) &&
        isSchemaInvalidityKindWire(candidate['kind']) &&
        isString(candidate['detail']) &&
        isString(candidate['descriptor']),
    ) ||
    isTaggedValue(
      value,
      'UnsupportedValueConstraint',
      (candidate): candidate is { constraint_type: string; value_type: string; descriptor: string } =>
        isRecord(candidate) &&
        isString(candidate['constraint_type']) &&
        isString(candidate['value_type']) &&
        isString(candidate['descriptor']),
    ) ||
    isTaggedValue(
      value,
      'IncompatibleLiteralType',
      (candidate): candidate is { declared: string; required: string; operator: string } =>
        isRecord(candidate) &&
        isString(candidate['declared']) &&
        isString(candidate['required']) &&
        isString(candidate['operator']),
    ) ||
    isTaggedValue(
      value,
      'ValueKindMismatch',
      (candidate): candidate is { expected: string; found: string; descriptor: string } =>
        isRecord(candidate) &&
        isString(candidate['expected']) &&
        isString(candidate['found']) &&
        isString(candidate['descriptor']),
    ) ||
    isTaggedValue(
      value,
      'MultipleDescribedBy',
      (candidate): candidate is { holon: string; count: number } =>
        isRecord(candidate) &&
        isString(candidate['holon']) &&
        isNumber(candidate['count']),
    ) ||
    isTaggedValue(
      value,
      'OperandCountMismatch',
      (candidate): candidate is { operator: string; expected: number; found: number } =>
        isRecord(candidate) &&
        isString(candidate['operator']) &&
        isNumber(candidate['expected']) &&
        isNumber(candidate['found']),
    ) ||
    isTaggedValue(
      value,
      'MissingDescribedBy',
      (candidate): candidate is { holon: string } =>
        isRecord(candidate) && isString(candidate['holon']),
    ) ||
    isTaggedValue(value, 'CacheError', isString) ||
    isTaggedValue(value, 'CacheResetAfterCommit', isString) ||
    isTaggedValue(value, 'CommitFailure', isString) ||
    isTaggedValue(value, 'ConductorError', isString) ||
    isTaggedValue(value, 'PersistenceNotExecuted', isHolonErrorWire) ||
    isTaggedValue(value, 'PersistenceOutcomeUnknown', isString) ||
    isTaggedValue(
      value,
      'CommitAborted',
      (candidate): candidate is { error: HolonErrorWire; candidate: string | null } =>
        isRecord(candidate) &&
        isHolonErrorWire(candidate['error']) &&
        isNullable(candidate['candidate'], isString),
    ) ||
    isTaggedValue(
      value,
      'CrossTransactionReference',
      (candidate): candidate is {
        reference_kind: string;
        reference_id: string;
        reference_tx: number;
        context_tx: number;
      } =>
        isRecord(candidate) &&
        isString(candidate['reference_kind']) &&
        isString(candidate['reference_id']) &&
        isNumber(candidate['reference_tx']) &&
        isNumber(candidate['context_tx']),
    ) ||
    isTaggedValue(value, 'DeletionNotAllowed', isString) ||
    isTaggedValue(value, 'DowncastFailure', isString) ||
    isTaggedValue(value, 'DuplicateError', isStringPair) ||
    isTaggedValue(value, 'EmptyField', isString) ||
    isTaggedValue(value, 'NoEffectiveKeyRule', (candidate): candidate is { descriptor: string } =>
      isRecord(candidate) && isString(candidate['descriptor'])) ||
    isTaggedValue(value, 'WrongDescriptorKind', (candidate): candidate is { expected: string; found: string; descriptor: string } =>
      isRecord(candidate) && isString(candidate['expected']) && isString(candidate['found']) && isString(candidate['descriptor'])) ||
    isTaggedValue(value, 'FailedToBorrow', isString) ||
    isTaggedValue(value, 'FailedToAcquireLock', isString) ||
    isTaggedValue(value, 'HashConversion', isStringPair) ||
    isTaggedValue(value, 'HolonNotFound', isString) ||
    isTaggedValue(
      value,
      'MultipleLineageHeads',
      (candidate): candidate is { key: MapString; lineage_roots: LocalId[]; head_ids: LocalId[] } =>
        isRecord(candidate) &&
        isString(candidate['key']) &&
        Array.isArray(candidate['lineage_roots']) &&
        candidate['lineage_roots'].every(isLocalId) &&
        Array.isArray(candidate['head_ids']) &&
        candidate['head_ids'].every(isLocalId),
    ) ||
    isTaggedValue(
      value,
      'LineageIntegrityError',
      (candidate): candidate is {
        key: MapString;
        lineage_root: LocalId;
        reason: LineageIntegrityReasonWire;
      } =>
        isRecord(candidate) &&
        isString(candidate['key']) &&
        isLocalId(candidate['lineage_root']) &&
        isLineageIntegrityReasonWire(candidate['reason']),
    ) ||
    isTaggedValue(value, 'IndexOutOfRange', isString) ||
    isTaggedValue(value, 'InvalidHolonReference', isString) ||
    isTaggedValue(
      value,
      'InvalidWireFormat',
      (candidate): candidate is { wire_type: string; reason: string } =>
        isRecord(candidate) &&
        isString(candidate['wire_type']) &&
        isString(candidate['reason']),
    ) ||
    isTaggedValue(value, 'InvalidState', isString) ||
    isTaggedValue(value, 'InvalidTransition', isString) ||
    isTaggedValue(
      value,
      'InvalidTransactionTransition',
      (candidate): candidate is {
        tx_id: number;
        from_state: string;
        to_state: string;
      } =>
        isRecord(candidate) &&
        isNumber(candidate['tx_id']) &&
        isString(candidate['from_state']) &&
        isString(candidate['to_state']),
    ) ||
    isTaggedValue(value, 'InvalidType', isString) ||
    isTaggedValue(value, 'InvalidParameter', isString) ||
    isTaggedValue(value, 'InvalidRelationship', isStringPair) ||
    isTaggedValue(value, 'InvalidUpdate', isString) ||
    isTaggedValue(value, 'LoaderParsingError', isLoaderParsingFailureWire) ||
    isTaggedValue(value, 'Misc', isString) ||
    isTaggedValue(value, 'MissingStagedCollection', isString) ||
    isTaggedValue(value, 'NotAccessible', isStringPair) ||
    isTaggedValue(value, 'NotImplemented', isString) ||
    isTaggedValue(value, 'PvlViolation', isPvlViolationWire) ||
    isTaggedValue(value, 'RecordConversion', isString) ||
    isTaggedValue(
      value,
      'ReferenceBindingFailed',
      (candidate): candidate is {
        reference_kind: string;
        reference_id: string | null;
        reason: string;
      } =>
        isRecord(candidate) &&
        isString(candidate['reference_kind']) &&
        isNullable(candidate['reference_id'], isString) &&
        isString(candidate['reason']),
    ) ||
    isTaggedValue(
      value,
      'ReferenceResolutionFailed',
      (candidate): candidate is {
        reference_kind: string;
        reference_id: string;
        reason: string;
      } =>
        isRecord(candidate) &&
        isString(candidate['reference_kind']) &&
        isString(candidate['reference_id']) &&
        isString(candidate['reason']),
    ) ||
    isTaggedValue(value, 'ServiceNotAvailable', isString) ||
    isTaggedValue(
      value,
      'TransactionAlreadyCommitted',
      (candidate): candidate is { tx_id: number } =>
        isRecord(candidate) && isNumber(candidate['tx_id']),
    ) ||
    isTaggedValue(
      value,
      'TransactionCommitInProgress',
      (candidate): candidate is { tx_id: number } =>
        isRecord(candidate) && isNumber(candidate['tx_id']),
    ) ||
    isTaggedValue(
      value,
      'TransactionNotOpen',
      (candidate): candidate is { tx_id: number; state: string } =>
        isRecord(candidate) &&
        isNumber(candidate['tx_id']) &&
        isString(candidate['state']),
    ) ||
    isTaggedValue(value, 'UnableToAddHolons', isString) ||
    isTaggedValue(value, 'UnexpectedValueType', isStringPair) ||
    isTaggedValue(value, 'Utf8Conversion', isStringPair) ||
    isTaggedValue(value, 'ValidationError', isValidationErrorWire) ||
    isTaggedValue(value, 'WasmError', isString)
  );
}

export function isTransientHolonWire(value: unknown): value is TransientHolonWire {
  return (
    isRecord(value) &&
    isNumber(value['version']) &&
    isHolonState(value['holon_state']) &&
    isValidationState(value['validation_state']) &&
    isPropertyMap(value['property_map']) &&
    isTransientRelationshipMapWire(value['transient_relationships']) &&
    isNullable(value['original_id'], isLocalId)
  );
}

export function isPendingRelationshipTarget(value: unknown): value is PendingRelationshipTarget {
  return isTaggedValue(value, 'Saved', isHolonId) || isTaggedValue(value, 'Staged', isString);
}

export function isPendingDelta(value: unknown): value is PendingDelta {
  return isRecord(value) && Array.isArray(value['added']) && value['added'].every(isPendingRelationshipTarget) &&
    Array.isArray(value['removed']) && value['removed'].every(isPendingRelationshipTarget) &&
    typeof value['repeated_occurrence'] === 'boolean';
}

export function isStagedHolonWire(value: unknown): value is StagedHolonWire {
  return (
    isRecord(value) &&
    isNumber(value['version']) &&
    isHolonState(value['holon_state']) &&
    isStagedState(value['staged_state']) &&
    isValidationState(value['validation_state']) &&
    (value['validation_findings'] === undefined ||
      (Array.isArray(value['validation_findings']) &&
        value['validation_findings'].every(isCommitValidationViolationWire))) &&
    isPropertyMap(value['property_map']) &&
    isStagedRelationshipMapWire(value['staged_relationships']) &&
    isNullable(value['original_id'], isLocalId) &&
    (value['versioned_source_id'] === undefined ||
      isNullable(value['versioned_source_id'], isLocalId)) &&
    (value['touched_relationship_names'] === undefined ||
      (Array.isArray(value['touched_relationship_names']) &&
        value['touched_relationship_names'].every(isString))) &&
    isRecord(value['pending_relationship_deltas']) &&
    Object.values(value['pending_relationship_deltas']).every(isPendingDelta) &&
    (value['relationship_commit_scope'] === 'Full' ||
      value['relationship_commit_scope'] === 'TouchedOnly')
  );
}

export function isCommitValidationViolationKindWire(
  value: unknown,
): value is CommitValidationViolationKindWire {
  return (
    value === 'NoDescriptor' ||
    value === 'UnsupportedValidationRule' ||
    value === 'UnresolvedLocalDependency' ||
    value === 'RelationshipCoordinationRequired' ||
    isTaggedValue(
      value,
      'UnsupportedConstraintType',
      (candidate): candidate is {
        constraint_identity: string;
        constraint_type_identity: string;
      } =>
        isRecord(candidate) &&
        isString(candidate['constraint_identity']) &&
        isString(candidate['constraint_type_identity']),
    ) ||
    isTaggedValue(
      value,
      'ConstraintViolation',
      (candidate): candidate is { code: string; constraint_identity: string; constraint_type_identity: string } =>
        isRecord(candidate) && isString(candidate['code']) &&
        isString(candidate['constraint_identity']) && isString(candidate['constraint_type_identity']),
    ) ||
    isTaggedValue(
      value,
      'RuleViolation',
      (candidate): candidate is { code: string } =>
        isRecord(candidate) && isString(candidate['code']),
    )
  );
}

export function isValidationSubjectPathWire(
  value: unknown,
): value is ValidationSubjectPathWire {
  return (
    value === 'Transaction' ||
    isTaggedValue(value, 'ArrayElement', (candidate): candidate is { holon_identity: string; property: string; index: number } =>
      isRecord(candidate) && isString(candidate['holon_identity']) && isString(candidate['property']) && typeof candidate['index'] === 'number' && Number.isSafeInteger(candidate['index']) && candidate['index'] >= 0) ||
    isTaggedValue(
      value,
      'Holon',
      (candidate): candidate is { holon_identity: string } =>
        isRecord(candidate) && isString(candidate['holon_identity']),
    ) ||
    isTaggedValue(
      value,
      'Property',
      (candidate): candidate is { holon_identity: string; name: string } =>
        isRecord(candidate) &&
        isString(candidate['holon_identity']) &&
        isString(candidate['name']),
    ) ||
    isTaggedValue(
      value,
      'Value',
      (candidate): candidate is { holon_identity: string; property: string } =>
        isRecord(candidate) &&
        isString(candidate['holon_identity']) &&
        isString(candidate['property']),
    ) ||
    isTaggedValue(
      value,
      'Relationship',
      (candidate): candidate is {
        source_identity: string;
        name: string;
        target_identity: string;
      } =>
        isRecord(candidate) &&
        isString(candidate['source_identity']) &&
        isString(candidate['name']) &&
        isString(candidate['target_identity']),
    )
  );
}

export function isValidationSeverityWire(value: unknown): value is ValidationSeverityWire {
  return value === 'Info' || value === 'Warning' || value === 'Error';
}

export function isCommitValidationViolationWire(
  value: unknown,
): value is CommitValidationViolationWire {
  return (
    isRecord(value) &&
    isCommitValidationViolationKindWire(value['kind']) &&
    isNullable(value['rule_key'], isString) &&
    isValidationSeverityWire(value['severity']) &&
    isValidationSubjectPathWire(value['subject']) &&
    isNullable(value['descriptor_identity'], isString) &&
    isString(value['message'])
  );
}

export function isSavedHolonWire(value: unknown): value is SavedHolonWire {
  return (
    isRecord(value) &&
    isHolonState(value['holon_state']) &&
    isValidationState(value['validation_state']) &&
    isLocalId(value['saved_id']) &&
    isNumber(value['version']) &&
    isSavedState(value['saved_state']) &&
    isPropertyMap(value['property_map']) &&
    isNullable(value['original_id'], isLocalId)
  );
}

export function isHolonWire(value: unknown): value is HolonWire {
  return (
    isTaggedValue(value, 'Transient', isTransientHolonWire) ||
    isTaggedValue(value, 'Staged', isStagedHolonWire) ||
    isTaggedValue(value, 'Saved', isSavedHolonWire)
  );
}

// ===========================================
// Dance / Query Guards
// ===========================================
//
// These guards intentionally preserve the retained legacy dance ingress and its
// nested compatibility payload family alongside the newer command-result posture.

export function isDanceTypeWire(value: unknown): value is DanceTypeWire {
  return (
    value === 'Standalone' ||
    isTaggedValue(value, 'QueryMethod', isNodeCollectionWire) ||
    isTaggedValue(value, 'CommandMethod', isHolonReferenceWire) ||
    isTaggedValue(value, 'CloneMethod', isHolonReferenceWire) ||
    isTaggedValue(value, 'NewVersionMethod', isHolonId) ||
    isTaggedValue(value, 'DeleteMethod', isLocalId)
  );
}

export function isRequestBodyWire(value: unknown): value is RequestBodyWire {
  return (
    value === 'None' ||
    isTaggedValue(value, 'Holon', isHolonWire) ||
    isTaggedValue(
      value,
      'TargetHolons',
      (candidate): candidate is [RelationshipName, HolonReferenceWire[]] =>
        Array.isArray(candidate) &&
        candidate.length === 2 &&
        isString(candidate[0]) &&
        Array.isArray(candidate[1]) &&
        candidate[1].every(isHolonReferenceWire),
    ) ||
    isTaggedValue(value, 'TransientReference', isTransientReferenceWire) ||
    isTaggedValue(value, 'HolonId', isHolonId) ||
    isTaggedValue(value, 'Key', isString) ||
    isTaggedValue(value, 'ParameterValues', isPropertyMap) ||
    isTaggedValue(value, 'StagedRef', isStagedReferenceWire) ||
    isTaggedValue(value, 'QueryExpression', isQueryExpression)
  );
}

export function isDanceRequestWire(value: unknown): value is DanceRequestWire {
  return (
    isRecord(value) &&
    isString(value['dance_name']) &&
    isDanceTypeWire(value['dance_type']) &&
    isRequestBodyWire(value['body'])
  );
}

export function isDanceV2InvocationWire(
  value: unknown,
): value is DanceV2InvocationWire {
  return isRecord(value) && isHolonReferenceWire(value['invocation']);
}

export function isResponseStatusCode(value: unknown): value is ResponseStatusCode {
  return (
    typeof value === 'string' &&
    RESPONSE_STATUS_CODES.has(value as ResponseStatusCode)
  );
}

export function isResponseBodyWire(value: unknown): value is ResponseBodyWire {
  return (
    value === 'None' ||
    isTaggedValue(value, 'Holon', isHolonWire) ||
    isTaggedValue(value, 'HolonCollection', isHolonCollectionWire) ||
    isTaggedValue(
      value,
      'Holons',
      (candidate): candidate is HolonWire[] =>
        Array.isArray(candidate) && candidate.every(isHolonWire),
    ) ||
    isTaggedValue(value, 'HolonReference', isHolonReferenceWire) ||
    isTaggedValue(value, 'NodeCollection', isNodeCollectionWire)
  );
}

export function isDanceResponseWire(value: unknown): value is DanceResponseWire {
  return (
    isRecord(value) &&
    isResponseStatusCode(value['status_code']) &&
    isString(value['description']) &&
    (value['error'] === undefined || isHolonErrorWire(value['error'])) &&
    isResponseBodyWire(value['body']) &&
    isNullable(value['descriptor'], isHolonReferenceWire)
  );
}

export interface LoaderParsingFailureWire {
  message: string;
  issues: Array<{
    filename: string;
    kind: 'IoFailure' | 'JsonDecodingFailure' | 'StructuralValidationFailure' | 'HolonConstructionFailure';
    message: string;
    location: { line: number; column: number } | null;
    source_error: HolonErrorWire | null;
  }>;
}

export function isLoaderParsingFailureWire(value: unknown): value is LoaderParsingFailureWire {
  return isRecord(value) && isString(value['message']) && Array.isArray(value['issues']) && value['issues'].every(issue =>
    isRecord(issue) && isString(issue['filename']) && isString(issue['message']) &&
    ['IoFailure', 'JsonDecodingFailure', 'StructuralValidationFailure', 'HolonConstructionFailure'].includes(issue['kind'] as string) &&
    isNullable(issue['source_error'], isHolonErrorWire) &&
    isNullable(issue['location'], (location): location is { line: number; column: number } => isRecord(location) &&
      Number.isSafeInteger(location['line']) && (location['line'] as number) >= 1 &&
      Number.isSafeInteger(location['column']) && (location['column'] as number) >= 0));
}
