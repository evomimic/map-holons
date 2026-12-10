import { describe, expect, it } from 'vitest';
import { isBaseValue, isPvlViolationWire, isValidationSubjectPathWire } from '../src/internal/wire-types/references';

describe('array values at the SDK boundary', () => {
  it('accepts all typed scalar kinds without conflating bytes and integers', () => {
    for (const array of [{ String: ['', 'a', 'a'] }, { Boolean: [true, false] }, { Integer: [Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER] }, { Enum: ['Nursery', 'LineageRegistry'] }, { Bytes: [[0, 255], []] }, { Enum: [] }]) {
      expect(isBaseValue({ ArrayValue: array })).toBe(true);
    }
    expect(isBaseValue({ BytesValue: [1, 2] })).toBe(true);
  });
  it('rejects malformed, mixed, nested, out-of-range and lossy representations', () => {
    for (const array of [{ String: [null] }, { Integer: [1, '2'] }, { Integer: [1.5] }, { Integer: [Number.MAX_SAFE_INTEGER + 1] }, { Bytes: [[256]] }, { Bytes: [[-1]] }, { String: [['a']] }, { Array: [1] }, { String: [], Enum: [] }, { Boolean: Array(1025).fill(false) }]) {
      expect(isBaseValue({ ArrayValue: array })).toBe(false);
    }
  });
  it('keeps zero-based structured element paths and native diagnostic attribution', () => {
    expect(isValidationSubjectPathWire({ ArrayElement: { holon_identity: 'h', property: 'Foo', index: 0 } })).toBe(true);
    for (const index of [-1, 1.5, '0']) expect(isValidationSubjectPathWire({ ArrayElement: { holon_identity: 'h', property: 'Foo', index } })).toBe(false);
    expect(isPvlViolationWire({ EmptyCollection: { property_name: 'Foo' } })).toBe(true);
    expect(isPvlViolationWire({ InvalidCollectionElement: { property_name: 'Foo', item_index: 1, violation: { EmptyEnumValue: { property_name: 'Foo' } } } })).toBe(true);
  });
});
