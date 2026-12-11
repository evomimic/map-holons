import { type DescribedHolonCollectionWire, isDescribedHolonCollectionWire } from './results';
import {
  type DanceRequestWire,
  type DanceV2InvocationWire,
  type HolonReferenceWire,
  type BaseValue,
  type PropertyName,
  type RelationshipName,
  type TxId,
  type LocalId,
  type HolonId,
  type SmartReferenceWire,
  type StagedReferenceWire,
  type TransientReferenceWire,
  hasSingleKey,
  isBaseValue,
  isDanceRequestWire,
  isDanceV2InvocationWire,
  isHolonId,
  isHolonReferenceWire,
  isLocalId,
  isNumber,
  isRecord,
  isSmartReferenceWire,
  isStagedReferenceWire,
  isString,
  isTransientReferenceWire,
} from './references';

// ===========================================
// Command Scope Types
// ===========================================

// Space scope currently contains a single unit variant.
export type SpaceCommandWire = 'BeginTransaction';

/**
 * Transaction-scoped command envelope.
 */
export interface TransactionCommandWire {
  tx_id: TxId;
  action: TransactionActionWire;
}

export interface FileData {
  filename: string;
  raw_contents: string;
}

export interface ContentSet {
  files_to_load: FileData[];
}

/** DAHN-wide classification requested from the Rust Selector Function. */
export type VisualizerKindWire =
  | 'TitleBar'
  | 'Canvas'
  | 'Node'
  | 'Structure'
  | 'RootedNavigation'
  | 'Collection'
  | 'PropertyMap'
  | 'Property'
  | 'Value'
  | 'ActionBar'
  | 'Action';

/** Shared classification guard for both command requests and selection responses. */
export function isVisualizerKindWire(value: unknown): value is VisualizerKindWire {
  return typeof value === 'string' &&
    ['TitleBar', 'Canvas', 'Node', 'Structure', 'RootedNavigation', 'Collection', 'PropertyMap', 'Property', 'Value', 'ActionBar', 'Action'].includes(value);
}

/**
 * Current Holon-backed wire ingress for a visualization request.
 *
 * The request remains intentionally broader than a kind-to-implementation
 * lookup. Rust owns concrete selection; later requests can add subject forms,
 * Slot context, and other policy inputs without changing that authority.
 */
export interface VisualizerSelectionRequestWire {
  value_holder?: HolonReferenceWire | null;
  slot: HolonReferenceWire;
  subject: HolonReferenceWire;
  requested_kind: VisualizerKindWire;
  owner: { Visualizer: HolonReferenceWire } | { Dancer: HolonReferenceWire };
  theme: HolonReferenceWire;
}

/**
 * Flat transaction action enum mirroring Rust `TransactionActionWire`.
 *
 * Canonical command work should treat `HolonCollection` as the ordinary
 * plural result posture. The retained `Dance` action is the legacy dance
 * ingress, and `GetStagedHolonsByBaseKey` remains the intentional
 * reference-shaped plural exception.
 *
 * Serde encoding rules:
 * - unit variants -> bare strings
 * - struct variants -> single-key objects
 * - tuple variants are not used in this enum
 */
export type TransactionActionWire =
  | 'Dispose'
  | { CheckLoadTarget: { space: HolonReferenceWire } }
  | 'Commit'
  | 'UndoLast'
  | 'RedoLast'
  | { UndoToMarker: { marker_id: string } }
  | { RedoToMarker: { marker_id: string } }
  | { PrepareHolons: { content_set: ContentSet } }
  | { LoadHolons: { content_set: ContentSet } }
  // Retained legacy dance ingress. Keep operational, but do not treat as the
  // foundation for new command-surface work.
  | { Dance: DanceRequestWire }
  | { DanceV2: { invocation: DanceV2InvocationWire } }
  | { SelectVisualizer: VisualizerSelectionRequestWire }
  | { ResolveComposition: { reconsider?: boolean; value_holder?: HolonReferenceWire | null; owner: HolonReferenceWire; subject: HolonReferenceWire; theme: HolonReferenceWire; demand_slot: HolonReferenceWire | null; collection_source: HolonReferenceWire | null } }
  | { RememberVisualizerPreference: { subject_type: HolonReferenceWire; slot: HolonReferenceWire | null; visualizer: HolonReferenceWire; usage: HolonReferenceWire | null } }
  | { ConvertVisualizerSlotPreference: { preference: HolonReferenceWire } }
  | { LoadTheme: { theme: HolonReferenceWire } }
  | { ProjectVisualizerDiscovery: { snapshot: string } }
  | { ReleaseVisualizerDiscovery: { snapshot: string } }
  | { DiscoverVisualizers: { request: VisualizerSelectionRequestWire; current_selection: HolonReferenceWire | null; retain_evidence?: boolean } }
  | { FindVisualizerUsage: { request: VisualizerSelectionRequestWire; selected: HolonReferenceWire } }
  | 'InvalidateVisualizerBindings'
  | 'BeginVisualizerUsageBatch'
  | 'SubmitVisualizerUsageBatch'
  | { GetVisualizerUsagePersistence: { batch_id: string } }
  | { RetryVisualizerUsagePersistence: { batch_id: string } }
  | { SaveVisualizerUsage: { usage: HolonReferenceWire } }
  | { SelectVisualizerUsage: { request: VisualizerSelectionRequestWire; selected: HolonReferenceWire; usage?: HolonReferenceWire } }
  | { SpecializeVisualizerUsage: { request: VisualizerSelectionRequestWire; selected: HolonReferenceWire; usage: HolonReferenceWire } }
  | { RecordVisualizerUse: { request: VisualizerSelectionRequestWire; selected: HolonReferenceWire; usage: HolonReferenceWire; origin: 'Automatic' | 'Explicit' | 'Exploratory'; report: { session: string; occurrence_id: string; sequence: number } } }
  | { ChooseVisualizer: { request: VisualizerSelectionRequestWire; candidate: HolonReferenceWire } }
  | { SelectCollectionVisualizer: { collection: DescribedHolonCollectionWire; parent_visualizer: HolonReferenceWire; slot: HolonReferenceWire } }
  | { FetchArtifact: { handle: string } }
  | 'GetAllHolons'
  | 'GetCommittedHolons'
  | { GetSavedHolonByBaseKey: { key: string } }
  | { GetStagedHolonByBaseKey: { key: string } }
  // Deliberate exception: duplicate-base-key staging lookup stays
  // reference-shaped rather than using HolonCollection.
  | { GetStagedHolonsByBaseKey: { key: string } }
  | { GetStagedHolonByVersionedKey: { key: string } }
  | { GetTransientHolonByBaseKey: { key: string } }
  | { GetTransientHolonByVersionedKey: { key: string } }
  | 'GetStagedCount'
  | 'GetTransientCount'
  | { NewHolon: { key: string | null } }
  | { StageNewHolon: { source: TransientReferenceWire } }
  | { StageNewFromClone: { original: HolonReferenceWire; new_key: string } }
  | { StageNewVersion: { current_version: SmartReferenceWire } }
  | { StageNewVersionFromId: { holon_id: HolonId } }
  | { DeleteHolon: { local_id: LocalId } };


/**
 * Holon-scoped command envelope.
 */
export interface HolonCommandWire {
  tx_id: TxId;
  target: HolonReferenceWire;
  action: HolonActionWire;
}

// Read-only holon actions.
export type ReadableHolonActionWire =
  | 'CloneHolon'
  | 'Summarize'
  | 'GetHolonId'
  | 'GetValidationFindings'
  | 'GetPredecessor'
  | 'GetKey'
  | 'GetVersionedKey'
  | 'GetHolonDescriptor'
  | 'GetEffectiveDescriptor'
  | 'GetEffectiveDescriptorForType'
  | 'GetReferenceIdentity'
  | { GetEffectiveMember: { collection: RelationshipName; name: string } }
  | 'GetAvailableProperties'
  | 'GetAvailableRelationships'
  | { GetAvailableRelationshipsFromEffective: { descriptor: HolonReferenceWire; singular?: boolean } }
  | 'GetEffectiveCardinality'
  | 'GetPropertyIsArray'
  | 'GetHasInstanceKey'
  | 'GetRelationshipIsOrdered'
  | 'GetAvailableDances'
  | 'GetCollectionElementProperties'
  | 'GetInstanceProperties'
  | 'GetPluralNavigableRelationships'
  | 'GetPropertyValueKind'
  | { GetDescribedRelatedHolons: { name: RelationshipName } }
  | { GetPropertyValue: { name: PropertyName } }
  | { GetRelatedHolons: { name: RelationshipName; require_fresh?: boolean } };

// Mutating holon actions.
export type WritableHolonActionWire =
  | { WithPropertyValue: { name: PropertyName; value: BaseValue } }
  | { RemovePropertyValue: { name: PropertyName } }
  | { AddRelatedHolons: { name: RelationshipName; holons: HolonReferenceWire[] } }
  | {
      RemoveRelatedHolons: {
        name: RelationshipName;
        holons: HolonReferenceWire[];
      };
    }
  | { WithDescriptor: { descriptor: HolonReferenceWire } };

export type HolonActionWire =
  | { Read: ReadableHolonActionWire }
  | { Write: WritableHolonActionWire };

/**
 * Top-level structural command hierarchy used by the IPC request envelope.
 */
export type MapCommandWire =
  | { Space: SpaceCommandWire }
  | { Transaction: TransactionCommandWire }
  | { Holon: HolonCommandWire };

// ===========================================
// Guard Helpers
// ===========================================

const READABLE_HOLON_UNIT_ACTIONS = new Set<ReadableHolonActionWire>([
  'CloneHolon',
  'Summarize',
  'GetHolonId',
  'GetValidationFindings',
  'GetPredecessor',
  'GetKey',
  'GetVersionedKey',
  'GetHolonDescriptor',
  'GetEffectiveDescriptor',
  'GetEffectiveDescriptorForType',
  'GetReferenceIdentity',
  'GetAvailableProperties',
  'GetAvailableRelationships',
  'GetEffectiveCardinality',
  'GetPropertyIsArray',
  'GetHasInstanceKey',
  'GetRelationshipIsOrdered',
  'GetAvailableDances',
  'GetCollectionElementProperties',
  'GetInstanceProperties',
  'GetPluralNavigableRelationships',
  'GetPropertyValueKind',

]);

const TRANSACTION_UNIT_ACTIONS = new Set([
  'InvalidateVisualizerBindings',
  'BeginVisualizerUsageBatch',
  'SubmitVisualizerUsageBatch',
  'Dispose',
  'Commit',
  'UndoLast',
  'RedoLast',
  'GetAllHolons',
  'GetCommittedHolons',
  'GetStagedCount',
  'GetTransientCount',
]);

/**
 * Helper for `{ field: string }` payload objects used by several action variants.
 */
function isStringFieldObject<T extends string>(
  value: unknown,
  field: T,
): value is Record<T, string> {
  return isRecord(value) && isString(value[field]);
}

export function isFileData(value: unknown): value is FileData {
  return (
    isRecord(value) &&
    isString(value['filename']) &&
    isString(value['raw_contents'])
  );
}

export function isContentSet(value: unknown): value is ContentSet {
  return (
    isRecord(value) &&
    Array.isArray(value['files_to_load']) &&
    value['files_to_load'].every(isFileData)
  );
}

// ===========================================
// Command Guards
// ===========================================

export function isSpaceCommandWire(value: unknown): value is SpaceCommandWire {
  return value === 'BeginTransaction';
}

export function isReadableHolonActionWire(
  value: unknown,
): value is ReadableHolonActionWire {
  return (
    (typeof value === 'string' &&
      READABLE_HOLON_UNIT_ACTIONS.has(value as ReadableHolonActionWire)) ||
    (hasSingleKey(value, 'GetEffectiveMember') && isStringFieldObject(value.GetEffectiveMember, 'collection') && isStringFieldObject(value.GetEffectiveMember, 'name')) ||
    (hasSingleKey(value, 'GetAvailableRelationshipsFromEffective') && isRecord(value.GetAvailableRelationshipsFromEffective) && isHolonReferenceWire(value.GetAvailableRelationshipsFromEffective['descriptor']) && (value.GetAvailableRelationshipsFromEffective['singular'] === undefined || typeof value.GetAvailableRelationshipsFromEffective['singular'] === 'boolean')) ||
    (hasSingleKey(value, 'GetDescribedRelatedHolons') && isStringFieldObject(value.GetDescribedRelatedHolons, 'name')) ||
    (hasSingleKey(value, 'GetPropertyValue') &&
      isStringFieldObject(value.GetPropertyValue, 'name')) ||
    (hasSingleKey(value, 'GetRelatedHolons') &&
      isStringFieldObject(value.GetRelatedHolons, 'name') &&
      (!('require_fresh' in value.GetRelatedHolons) || typeof value.GetRelatedHolons.require_fresh === 'boolean'))
  );
}

export function isWritableHolonActionWire(
  value: unknown,
): value is WritableHolonActionWire {
  return (
    (hasSingleKey(value, 'WithPropertyValue') &&
      isRecord(value.WithPropertyValue) &&
      isString(value.WithPropertyValue['name']) &&
      isBaseValue(value.WithPropertyValue['value'])) ||
    (hasSingleKey(value, 'RemovePropertyValue') &&
      isStringFieldObject(value.RemovePropertyValue, 'name')) ||
    (hasSingleKey(value, 'AddRelatedHolons') &&
      isRecord(value.AddRelatedHolons) &&
      isString(value.AddRelatedHolons['name']) &&
      Array.isArray(value.AddRelatedHolons['holons']) &&
      value.AddRelatedHolons['holons'].every(isHolonReferenceWire)) ||
    (hasSingleKey(value, 'RemoveRelatedHolons') &&
      isRecord(value.RemoveRelatedHolons) &&
      isString(value.RemoveRelatedHolons['name']) &&
      Array.isArray(value.RemoveRelatedHolons['holons']) &&
      value.RemoveRelatedHolons['holons'].every(isHolonReferenceWire)) ||
    (hasSingleKey(value, 'WithDescriptor') &&
      isRecord(value.WithDescriptor) &&
      isHolonReferenceWire(value.WithDescriptor['descriptor']))
  );
}

export function isHolonActionWire(value: unknown): value is HolonActionWire {
  return (
    (hasSingleKey(value, 'Read') && isReadableHolonActionWire(value.Read)) ||
    (hasSingleKey(value, 'Write') && isWritableHolonActionWire(value.Write))
  );
}

export function isTransactionActionWire(
  value: unknown,
): value is TransactionActionWire {
  return (
    (typeof value === 'string' && TRANSACTION_UNIT_ACTIONS.has(value)) ||
    (hasSingleKey(value, 'FetchArtifact') && isStringFieldObject(value.FetchArtifact, 'handle')) ||
    (hasSingleKey(value, 'CheckLoadTarget') && isRecord(value.CheckLoadTarget) && isHolonReferenceWire(value.CheckLoadTarget['space'])) ||
    // Struct variants.
    (hasSingleKey(value, 'PrepareHolons') &&
      isRecord(value.PrepareHolons) &&
      isContentSet(value.PrepareHolons['content_set'])) ||
    (hasSingleKey(value, 'LoadHolons') &&
      isRecord(value.LoadHolons) &&
      isContentSet(value.LoadHolons['content_set'])) ||
    (hasSingleKey(value, 'Dance') && isDanceRequestWire(value.Dance)) ||
    (hasSingleKey(value, 'DanceV2') &&
      isRecord(value.DanceV2) &&
      isDanceV2InvocationWire(value.DanceV2['invocation'])) ||
    (hasSingleKey(value, 'SelectCollectionVisualizer') && isRecord(value.SelectCollectionVisualizer) &&
      isDescribedHolonCollectionWire(value.SelectCollectionVisualizer['collection']) &&
      isHolonReferenceWire(value.SelectCollectionVisualizer['parent_visualizer']) &&
      isHolonReferenceWire(value.SelectCollectionVisualizer['slot'])) ||
    (hasSingleKey(value, 'ResolveComposition') && referenceFields(value.ResolveComposition, ['owner','subject','theme'], ['demand_slot','collection_source']) && isRecord(value.ResolveComposition) && (value.ResolveComposition['value_holder'] == null || isHolonReferenceWire(value.ResolveComposition['value_holder'])) && (value.ResolveComposition['reconsider'] === undefined || typeof value.ResolveComposition['reconsider'] === 'boolean')) ||
    (hasSingleKey(value, 'RememberVisualizerPreference') && referenceFields(value.RememberVisualizerPreference, ['subject_type','visualizer'], ['slot','usage'])) ||
    (hasSingleKey(value, 'ConvertVisualizerSlotPreference') && referenceFields(value.ConvertVisualizerSlotPreference, ['preference'], [])) ||
    (hasSingleKey(value, 'LoadTheme') && isRecord(value.LoadTheme) && isHolonReferenceWire(value.LoadTheme['theme'])) ||
    (hasSingleKey(value, 'SelectVisualizer') && isVisualizerSelectionRequestWire(value.SelectVisualizer)) ||
    (hasSingleKey(value, 'ProjectVisualizerDiscovery') && isRecord(value.ProjectVisualizerDiscovery) && isString(value.ProjectVisualizerDiscovery['snapshot'])) ||
    (hasSingleKey(value, 'ReleaseVisualizerDiscovery') && isRecord(value.ReleaseVisualizerDiscovery) && isString(value.ReleaseVisualizerDiscovery['snapshot'])) ||
    (hasSingleKey(value, 'DiscoverVisualizers') && isRecord(value.DiscoverVisualizers) &&
      isVisualizerSelectionRequestWire(value.DiscoverVisualizers['request']) &&
      (value.DiscoverVisualizers['current_selection'] === null || isHolonReferenceWire(value.DiscoverVisualizers['current_selection']))) ||
    (hasSingleKey(value, 'GetVisualizerUsagePersistence') && isRecord(value.GetVisualizerUsagePersistence) && isString(value.GetVisualizerUsagePersistence['batch_id'])) ||
    (hasSingleKey(value, 'RetryVisualizerUsagePersistence') && isRecord(value.RetryVisualizerUsagePersistence) && isString(value.RetryVisualizerUsagePersistence['batch_id'])) ||
    (hasSingleKey(value, 'SaveVisualizerUsage') && isRecord(value.SaveVisualizerUsage) && isHolonReferenceWire(value.SaveVisualizerUsage['usage'])) ||
    (hasSingleKey(value, 'FindVisualizerUsage') && isRecord(value.FindVisualizerUsage) &&
      isVisualizerSelectionRequestWire(value.FindVisualizerUsage['request']) && isHolonReferenceWire(value.FindVisualizerUsage['selected'])) ||
    (hasSingleKey(value, 'SpecializeVisualizerUsage') && isRecord(value.SpecializeVisualizerUsage) &&
      isVisualizerSelectionRequestWire(value.SpecializeVisualizerUsage['request']) && isHolonReferenceWire(value.SpecializeVisualizerUsage['selected']) && isHolonReferenceWire(value.SpecializeVisualizerUsage['usage'])) ||
    (hasSingleKey(value, 'SelectVisualizerUsage') && isRecord(value.SelectVisualizerUsage) &&
      isVisualizerSelectionRequestWire(value.SelectVisualizerUsage['request']) && isHolonReferenceWire(value.SelectVisualizerUsage['selected']) && (value.SelectVisualizerUsage['usage'] === undefined || isHolonReferenceWire(value.SelectVisualizerUsage['usage']))) ||
    (hasSingleKey(value, 'RecordVisualizerUse') && isRecord(value.RecordVisualizerUse) &&
      isVisualizerSelectionRequestWire(value.RecordVisualizerUse['request']) && isHolonReferenceWire(value.RecordVisualizerUse['selected']) &&
      isHolonReferenceWire(value.RecordVisualizerUse['usage']) && isString(value.RecordVisualizerUse['origin']) && ['Automatic', 'Explicit', 'Exploratory'].includes(value.RecordVisualizerUse['origin']) && isRecord(value.RecordVisualizerUse['report']) && isString(value.RecordVisualizerUse['report']['session']) && isString(value.RecordVisualizerUse['report']['occurrence_id']) && Number.isSafeInteger(value.RecordVisualizerUse['report']['sequence']) && Number(value.RecordVisualizerUse['report']['sequence']) > 0) ||
    (hasSingleKey(value, 'ChooseVisualizer') && isRecord(value.ChooseVisualizer) &&
      isVisualizerSelectionRequestWire(value.ChooseVisualizer['request']) && isHolonReferenceWire(value.ChooseVisualizer['candidate'])) ||
    (hasSingleKey(value, 'GetStagedHolonByBaseKey') &&
      isStringFieldObject(value.GetStagedHolonByBaseKey, 'key')) ||
    (hasSingleKey(value, 'GetStagedHolonsByBaseKey') &&
      isStringFieldObject(value.GetStagedHolonsByBaseKey, 'key')) ||
    (hasSingleKey(value, 'GetStagedHolonByVersionedKey') &&
      isStringFieldObject(value.GetStagedHolonByVersionedKey, 'key')) ||
    (hasSingleKey(value, 'GetTransientHolonByBaseKey') &&
      isStringFieldObject(value.GetTransientHolonByBaseKey, 'key')) ||
    (hasSingleKey(value, 'GetTransientHolonByVersionedKey') &&
      isStringFieldObject(value.GetTransientHolonByVersionedKey, 'key')) ||
    (hasSingleKey(value, 'NewHolon') &&
      isRecord(value.NewHolon) &&
      (value.NewHolon['key'] === null || isString(value.NewHolon['key']))) ||
    (hasSingleKey(value, 'StageNewHolon') &&
      isRecord(value.StageNewHolon) &&
      isTransientReferenceWire(value.StageNewHolon['source'])) ||
    (hasSingleKey(value, 'StageNewFromClone') &&
      isRecord(value.StageNewFromClone) &&
      isHolonReferenceWire(value.StageNewFromClone['original']) &&
      isString(value.StageNewFromClone['new_key'])) ||
    (hasSingleKey(value, 'StageNewVersion') &&
      isRecord(value.StageNewVersion) &&
      isSmartReferenceWire(value.StageNewVersion['current_version'])) ||
    (hasSingleKey(value, 'StageNewVersionFromId') &&
      isRecord(value.StageNewVersionFromId) &&
      isHolonId(value.StageNewVersionFromId['holon_id'])) ||
    (hasSingleKey(value, 'DeleteHolon') &&
      isRecord(value.DeleteHolon) &&
      isLocalId(value.DeleteHolon['local_id'])) ||
    (hasSingleKey(value, 'GetSavedHolonByBaseKey') &&
      isStringFieldObject(value.GetSavedHolonByBaseKey, 'key')) ||
    (hasSingleKey(value, 'UndoToMarker') &&
      isStringFieldObject(value.UndoToMarker, 'marker_id')) ||
    (hasSingleKey(value, 'RedoToMarker') &&
      isStringFieldObject(value.RedoToMarker, 'marker_id'))
  );
}

export function isTransactionCommandWire(
  value: unknown,
): value is TransactionCommandWire {
  return (
    isRecord(value) &&
    isNumber(value['tx_id']) &&
    isTransactionActionWire(value['action'])
  );
}

export function isHolonCommandWire(value: unknown): value is HolonCommandWire {
  return (
    isRecord(value) &&
    isNumber(value['tx_id']) &&
    isHolonReferenceWire(value['target']) &&
    isHolonActionWire(value['action'])
  );
}

export function isMapCommandWire(value: unknown): value is MapCommandWire {
  return (
    (hasSingleKey(value, 'Space') && isSpaceCommandWire(value.Space)) ||
    (hasSingleKey(value, 'Transaction') &&
      isTransactionCommandWire(value.Transaction)) ||
    (hasSingleKey(value, 'Holon') && isHolonCommandWire(value.Holon))
  );
}

export function isVisualizerSelectionRequestWire(value: unknown): value is VisualizerSelectionRequestWire {
  if (!isRecord(value) || !isHolonReferenceWire(value['subject']) || !isHolonReferenceWire(value['slot']) || !isHolonReferenceWire(value['theme'])) return false;
  if (value['value_holder'] !== undefined && value['value_holder'] !== null && !isHolonReferenceWire(value['value_holder'])) return false;
  const owner = value['owner'];
  return isRecord(owner) && ((hasSingleKey(owner, 'Visualizer') && isHolonReferenceWire(owner.Visualizer)) ||
    (hasSingleKey(owner, 'Dancer') && isHolonReferenceWire(owner.Dancer))) &&
    isVisualizerKindWire(value['requested_kind']);
}

function referenceFields(value: unknown, required: string[], nullable: string[]): boolean {
  return isRecord(value) && required.every(k => isHolonReferenceWire(value[k])) && nullable.every(k => value[k] === null || isHolonReferenceWire(value[k]));
}
