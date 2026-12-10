import '@angular/compiler';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import { loadImportValidator } from './import-schema';
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => false }));
afterEach(() => vi.unstubAllGlobals());
const respond = (text: string, ok = true) => vi.stubGlobal('fetch', vi.fn(async () => ({ ok, status: 503, text: async () => text })));

describe('import schema snapshot', () => {
  it('validates syntax and the real supported schema with diagnostics', async () => {
    respond(readFileSync('ui/public/bootstrap-import.schema.json', 'utf8'));
    const validate = await loadImportValidator();
    expect((await validate('{"holons":[]}')).valid).toBe(true);
    expect((await validate('{')).diagnostics.length).toBeGreaterThan(0);
    const invalid = await validate('{"wrong":true}');
    expect(invalid.valid).toBe(false);
    expect(invalid.diagnostics.length).toBeGreaterThan(0);
  });
  it('accepts explicit enum/bytes scalars and homogeneous arrays and rejects ambiguous shapes', async () => {
    respond(readFileSync('ui/public/bootstrap-import.schema.json', 'utf8'));
    const validate = await loadImportValidator();
    const literal = (value: unknown) => JSON.stringify({ holons: [{ key: 'Sample', type: 'Unresolved.Record', properties: { Foo: value } }] });
    for (const value of [{ EnumValue: ' unknown ' }, { BytesValue: [] }, [{ EnumValue: 'Version' }, { EnumValue: 'Lineage' }], [{ BytesValue: [0, 255] }, { BytesValue: [] }], [1, 2], ['Version']]) {
      expect((await validate(literal(value))).valid).toBe(true);
    }
    for (const value of [[], [[1, 2]], ['Version', { EnumValue: 'Version' }], { EnumValue: 'Version', extra: true }, { EnumValue: 1 }, { BytesValue: [256] }, { BytesValue: [1.5] }, { BytesValue: ['1'] }, null, { ArrayValue: { Enum: ['Version'] } }]) {
      expect((await validate(literal(value))).valid).toBe(false);
    }
  });
  it('validates in a packaged context that prohibits runtime code generation', async () => {
    respond(readFileSync('ui/public/bootstrap-import.schema.json', 'utf8'));
    vi.stubGlobal('Function', function () { throw new EvalError('Content Security Policy blocks unsafe-eval'); });
    const validate = await loadImportValidator();
    expect((await validate('{"holons":[]}')).valid).toBe(true);
    expect((await validate('{"wrong":true}')).valid).toBe(false);
  });
  it.each(['{', '[]', '{"type":"not-a-schema-type"}'])('rejects malformed schema %s', async text => {
    respond(text);
    await expect(loadImportValidator()).rejects.toThrow();
  });
  it('reports schema read failure', async () => {
    respond('', false);
    await expect(loadImportValidator()).rejects.toThrow('503');
  });
  it('rejects a schema snapshot that differs from the packaged validator', async () => {
    respond(readFileSync('ui/public/bootstrap-import.schema.json', 'utf8'));
    const first = await loadImportValidator();
    respond('{"type":"number"}');
    await expect(loadImportValidator()).rejects.toThrow('does not match');
    expect((await first('{"holons":[]}')).valid).toBe(true);
  });
});
