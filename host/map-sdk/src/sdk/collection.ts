import { isHolonCollectionWire } from '../internal/wire-types/references';
import { readCollectionElementProperties } from '../internal/commands/holon';
import { createHolonDescriptorHandle, createPropertyDescriptorHandle, type PropertyDescriptorHandle, type HolonDescriptorHandle } from './descriptors';
import type { DescribedHolonCollectionWire } from '../internal/wire-types/results';
import type {
  HolonCollectionWire,
  TxId,
} from '../internal/wire-types/references';
import {
  type HolonReference,
  type HolonReferenceFactory,
  wrapHolonReference,
} from './references';

// ===========================================
// Public Holon Collection
// ===========================================

/**
 * Public iterable view over a transaction-visible holon collection.
 */
export class HolonCollection implements Iterable<HolonReference> {
  readonly members: ReadonlyArray<HolonReference>;
  /** Aligned membership discriminators, meaningful only with this collection and target. */
  readonly occurrenceIds: ReadonlyArray<string> | undefined;
  readonly #keyedIndex: ReadonlyMap<string, number>;

  constructor(
    txId: TxId,
    collection: HolonCollectionWire,
    wrapReference: HolonReferenceFactory = wrapHolonReference,
  ) {
    if (!isHolonCollectionWire(collection)) {
      throw new TypeError('Invalid collection membership or identity');
    }
    this.occurrenceIds = collection.occurrence_ids == null
      ? undefined
      : Object.freeze([...collection.occurrence_ids]);
    this.members = Object.freeze(
      collection.members.map((member) => wrapReference(txId, member)),
    );
    this.#keyedIndex = new Map(Object.entries(collection.keyed_index));
  }

  get length(): number {
    return this.members.length;
  }

  /**
   * Return the keyed member when the collection index resolves cleanly.
   */
  getByKey(key: string): HolonReference | undefined {
    const memberIndex = this.#keyedIndex.get(key);
    return memberIndex === undefined ? undefined : this.members[memberIndex];
  }

  [Symbol.iterator](): Iterator<HolonReference> {
    return this.members[Symbol.iterator]();
  }
}

const describedCollectionWires = new WeakMap<DescribedHolonCollection, DescribedHolonCollectionWire>();
/** A producer-independent collection with an explicit declared element type. */
export class DescribedHolonCollection extends HolonCollection {
  readonly elementType: HolonDescriptorHandle;
  readonly #txId: TxId;

  /** Rust distinguishes a HolonType instance contract from a descriptor-family target. */
  async propertyDescriptors(): Promise<readonly PropertyDescriptorHandle[]> {
    const wire = unwrapDescribedCollection(this);
    const properties = await readCollectionElementProperties(this.#txId, wire.element_type);
    return properties.members.map(reference => createPropertyDescriptorHandle(wrapHolonReference(this.#txId, reference)));
  }
  constructor(txId: TxId, collection: DescribedHolonCollectionWire) {
    super(txId, collection.members);
    this.#txId = txId;
    this.elementType = createHolonDescriptorHandle(wrapHolonReference(txId, collection.element_type));
    describedCollectionWires.set(this, collection);
  }
}
/** Internal transport bridge; the public collection retains bound handles. */
export function unwrapDescribedCollection(collection: DescribedHolonCollection): DescribedHolonCollectionWire {
  const wire = describedCollectionWires.get(collection);
  if (wire === undefined) throw new TypeError('Expected SDK described collection');
  return wire;
}
