import { beforeEach, describe, expect, it, vi } from 'vitest';
import { readFileSync } from 'node:fs';

import { DomainError, MalformedResponseError, TransportError } from '../src/internal/errors';
import { invokeMapCommand, unwrapMapResponse } from '../src/internal/transport';
import type { MapIpcRequest, MapIpcResponse, MapResultWire } from '../src/internal/wire-types';
import { selectVisualizer } from '../src/internal/commands/transaction';

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
}));

vi.mock('@tauri-apps/api/core', () => ({
  invoke: invokeMock,
}));

// ===========================================
// Transport Test Fixtures
// ===========================================

const request: MapIpcRequest = {
  request_id: 17,
  command: {
    Space: 'BeginTransaction',
  },
  options: {
    marker_id: null,
    marker_label: null,
    snapshot_after: false,
    disable_undo: false,
  },
};

const okResult: MapResultWire = {
  TransactionCreated: {
    tx_id: 41,
  },
};

const okResponse: MapIpcResponse = {
  request_id: request.request_id,
  result: {
    Ok: okResult,
  },
};

describe('invokeMapCommand', () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it('calls dispatch_map_command and returns the validated response', async () => {
    invokeMock.mockResolvedValue(okResponse);

    await expect(invokeMapCommand(request)).resolves.toEqual(okResponse);
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith('dispatch_map_command', { request });
  });

  it('transports a valid typed array write', async () => {
    const write: MapIpcRequest = { ...request, command: { Holon: { tx_id: 41, target: { Transient: { tx_id: 41, id: '11111111-1111-4111-8111-111111111111' } }, action: { Write: { WithPropertyValue: { name: 'Foo', value: { ArrayValue: { Integer: [1, 2] } } } } } } } };
    invokeMock.mockResolvedValue({ request_id: request.request_id, result: { Ok: 'None' } });
    await invokeMapCommand(write);
    expect(invokeMock).toHaveBeenCalledWith('dispatch_map_command', { request: write });
  });

  it('sends property writes to Rust without revalidating their contents', async () => {
    invokeMock.mockResolvedValue({ request_id: request.request_id, result: { Ok: 'None' } });
    for (const array of [{ Integer: [Number.MAX_SAFE_INTEGER + 1] }, { Bytes: [[256]] }, { String: ['a', null] }]) {
      const invalid = { ...request, command: { Holon: { tx_id: 41, target: { Transient: { tx_id: 41, id: '11111111-1111-4111-8111-111111111111' } }, action: { Write: { WithPropertyValue: { name: 'Foo', value: { ArrayValue: array } } } } } } } as unknown as MapIpcRequest;
      await invokeMapCommand(invalid);
      expect(invokeMock).toHaveBeenLastCalledWith('dispatch_map_command', { request: invalid });
    }
    expect(invokeMock).toHaveBeenCalledTimes(3);
  });

  it('correlates navigation IPC timings without mixing startup measures', async () => {
    performance.mark('map.navigation.active', { detail: 'test-run' });
    invokeMock.mockResolvedValue(okResponse);
    try {
      await invokeMapCommand(request);
      const entries = performance.getEntriesByName('map.navigation.ipc', 'measure');
      expect((entries.at(-1) as PerformanceMeasure).detail).toEqual({
        run: 'test-run', requestId: 17, command: 'Space.BeginTransaction',
      });
    } finally {
      performance.clearMarks('map.navigation.active');
      performance.clearMeasures('map.navigation.ipc');
    }
  });

  it('throws TransportError when the Tauri invoke call rejects', async () => {
    const cause = new Error('plugin unavailable');
    invokeMock.mockRejectedValue(cause);

    await expect(invokeMapCommand(request)).rejects.toMatchObject({
      code: 'TRANSPORT_ERROR',
      cause,
    });
  });

  it('throws MalformedResponseError when response has no request_id', async () => {
    invokeMock.mockResolvedValue({ result: { Ok: okResult } });

    await expect(invokeMapCommand(request)).rejects.toMatchObject({
      code: 'MALFORMED_RESPONSE',
    });
  });

  it('throws MalformedResponseError on request/response correlation mismatch', async () => {
    invokeMock.mockResolvedValue({
      request_id: request.request_id + 1,
      result: {
        Ok: okResult,
      },
    });

    await expect(invokeMapCommand(request)).rejects.toMatchObject({
      code: 'MALFORMED_RESPONSE',
      details: {
        request_id: request.request_id,
        response_request_id: request.request_id + 1,
      },
    });
  });
});

describe('unwrapMapResponse', () => {
  it.each(['Node', 'Structure'] as const)('accepts a %s selection through the transaction IPC boundary', async (kind) => {
    const reference = { Transient: { tx_id: 41, id: '11111111-1111-1111-1111-111111111111' } } as const;
    const selection = { selected: reference, requested_kind: kind, alternatives_available: true } as const;
    invokeMock.mockImplementation(async (_command, { request: incoming }: { request: MapIpcRequest }) => ({
      request_id: incoming.request_id,
      result: { Ok: { VisualizerSelection: selection } },
    }));

    await expect(selectVisualizer(41, {
      subject: reference,
      slot: reference,
      owner: { Visualizer: reference },
      theme: reference,
      requested_kind: kind,
    })).resolves.toEqual(selection);
  });

  it('unwraps a Rust-generated Structure selection response', () => {
    const response = JSON.parse(readFileSync(new URL('./fixtures/response-ok-structure-selection.json', import.meta.url), 'utf8')) as MapIpcResponse;
    expect(unwrapMapResponse(response)).toMatchObject({ VisualizerSelection: { requested_kind: 'Structure' } });
  });

  it('returns the Ok result payload', () => {
    expect(unwrapMapResponse(okResponse)).toEqual(okResult);
  });

  it('throws DomainError when response contains an Err result', () => {
    const errResponse: MapIpcResponse = {
      request_id: 17,
      result: {
        Err: {
          TransactionNotOpen: {
            tx_id: 41,
            state: 'Committed',
          },
        },
      },
    };

    expect(() => unwrapMapResponse(errResponse)).toThrow(
      expect.objectContaining({
        code: 'DOMAIN_ERROR',
        variant: 'TransactionNotOpen',
        payload: {
          tx_id: 41,
          state: 'Committed',
        },
      }),
    );
  });

  it('surfaces a cache reset failure as a post-publication domain error', () => {
    const response: MapIpcResponse = {
      request_id: 17,
      result: { Err: { CacheResetAfterCommit: 'cache lock failed' } },
    };

    expect(() => unwrapMapResponse(response)).toThrow(
      expect.objectContaining({
        code: 'DOMAIN_ERROR',
        variant: 'CacheResetAfterCommit',
        message: 'Publication completed. Cache reset failed: cache lock failed',
      }),
    );
  });

  it('throws MalformedResponseError when the result envelope is malformed', () => {
    const badResponse: MapIpcResponse = {
      request_id: 17,
      result: {} as MapIpcResponse['result'],
    };

    expect(() => unwrapMapResponse(badResponse)).toThrow(
      expect.objectContaining({
        code: 'MALFORMED_RESPONSE',
      }),
    );
  });
});


describe('descriptor errors from the host', () => {
  it('preserves MissingDescribedBy as a domain error', () => {
    const response = {
      request_id: 376,
      result: { Err: { MissingDescribedBy: { holon: 'materialize-visualizer-invocation' } } },
    } as unknown as MapIpcResponse;
    expect(() => unwrapMapResponse(response)).toThrow(DomainError);
    try {
      unwrapMapResponse(response);
    } catch (error) {
      expect(error).toMatchObject({ variant: 'MissingDescribedBy' });
    }
  });
});

it('records operation-only IPC timing during a startup profile', async () => {
  performance.mark('map.startup.active');
  invokeMock.mockResolvedValue(okResponse);
  try {
    await invokeMapCommand(request);
    const measures = performance.getEntriesByName('map.ipc', 'measure');
    expect(measures).toHaveLength(1);
    expect((measures[0] as PerformanceMeasure).detail).toBe('Space.BeginTransaction');
    expect(measures[0].duration).toBeGreaterThanOrEqual(0);
  } finally {
    performance.clearMarks('map.startup.active');
    performance.clearMeasures('map.ipc');
  }
});
