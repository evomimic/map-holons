import { beforeEach, expect, it, vi } from 'vitest';
import { createMapTransaction } from '../../src/sdk/transaction';
import { isTransactionActionWire } from '../../src/internal/wire-types';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
beforeEach(() => vi.resetAllMocks());

it('fetches materialized Canvas artifact bytes through the validated IPC boundary', async () => {
  invoke.mockImplementation(async (_name, { request }) => ({
    request_id: request.request_id,
    result: { Ok: { Value: { BytesValue: [0, 127, 255] } } },
  }));

  const bytes = await createMapTransaction(41).fetchArtifact('artifact:canvas');

  expect(bytes).toEqual(Uint8Array.from([0, 127, 255]));
  expect(invoke).toHaveBeenCalledExactlyOnceWith('dispatch_map_command', {
    request: expect.objectContaining({
      command: {
        Transaction: { tx_id: 41, action: { FetchArtifact: { handle: 'artifact:canvas' } } },
      },
    }),
  });
});

it.each([{}, { handle: null }, { handle: 42 }])('rejects malformed artifact handles: %j', payload => {
  expect(isTransactionActionWire({ FetchArtifact: payload })).toBe(false);
});
