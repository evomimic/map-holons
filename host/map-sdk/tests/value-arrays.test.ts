import { describe, expect, it } from 'vitest';
import { isBaseValue, isPvlViolationWire, isValidationSubjectPathWire } from '../src/internal/wire-types/references';

describe('array values at the SDK boundary', () => {
  it('accepts all typed scalar kinds without conflating bytes and integers', () => {
    for (const array of [{ String: ['', 'a', 'a'] }, { Boolean: [true, false] }, { Integer: [Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER] }, { Enum: ['Nursery', 'LineageRegistry'] }, { Bytes: [[0, 255], []] }, { Enum: [] }]) {
      expect(isBaseValue({ ArrayValue: array })).toBe(true);
    }
    expect(isBaseValue({ BytesValue: [1, 2] })).toBe(true);
  });
  it('uses the scalar numeric representation for integer array elements', () => {
    for (const value of [0, -1, Number.MAX_SAFE_INTEGER, 2 ** 60, -(2 ** 60), 1.5, NaN, Infinity, -Infinity, '1', null]) {
      expect(isBaseValue({ ArrayValue: { Integer: [value] } })).toBe(isBaseValue({ IntegerValue: value }));
    }
  });
  it('leaves array item limits to Rust validation', () => {
    expect(isBaseValue({ ArrayValue: { Boolean: Array(1025).fill(false) } })).toBe(true);
  });
  it('rejects malformed, mixed and nested decoded representations', () => {
    for (const array of [{ String: [null] }, { Integer: [1, '2'] }, { Bytes: [[256]] }, { Bytes: [[-1]] }, { String: [['a']] }, { Array: [1] }, { String: [], Enum: [] }]) {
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
