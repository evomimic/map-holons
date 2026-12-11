/**
 * DAHN-local bridge to the public MAP SDK surface.
 *
 * DAHN runtime code must depend only on the public SDK seam re-exported here,
 * never on MAP SDK internal modules or transport-layer types.
 */
export type {
  CompositionBinding, CompositionMetadata, ResolvedComposition,
  VisualizerDiscovery,
  VisualizerSelectionRequest,
  VisualizerUsageSelection,
  ParserDiagnostic,
  CommittedHolonEntry,
  ValidationFinding,
  ValidationFindingKind,
  ValidationSubject,
  LoadValidationFinding,
  LoadValidationDiagnostics,
  BaseValue,
  ContentSet,
  FileData,
  DescribedHolonCollection,
  ScalarValueKind,
  HolonCollection,
  HolonDescriptorHandle,
  HolonError,
  EffectiveHolonDescriptorHandle,
  HolonId,
  MapString,
  HolonReference,
  HolonReferenceWire,
  PropertyDescriptorHandle,
  ValueDescriptorHandle,
  ReadableHolon,
  RelationshipDescriptorHandle,
  PropertyName,
  RelationshipName,
  AvailableRelationshipHandle,
} from '../../../../map-sdk/src';

export {
  readLoadValidationDiagnostics,
  readParserDiagnostics,
  CommittedHolonsReview,
  CorePropertyName,
  MapClient,
  MapTransaction,
  MapError,
  DomainError,
  extractNumber,
  extractString,
} from '../../../../map-sdk/src';
