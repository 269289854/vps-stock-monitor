import { renderHook, waitFor } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { consumeSseBuffer, useSse } from '../hooks/useSse';
import type { MonitorEvent } from '../types/api';
import { ErrorCode, MonitorEventKind } from '../types/enums';
import { ApiError, createApiClient } from './client';

function sseStreamFromChunks(chunks: string[]): ReadableStream<Uint8Array> {
  const encoder = new TextEncoder();
  return new ReadableStream({
    start(controller) {
      for (const chunk of chunks) {
        controller.enqueue(encoder.encode(chunk));
      }
      controller.close();
    },
  });
}

describe('API client', () => {
  it('supports PATCH, 204 No Content, ErrorEnvelope parsing, 401 refresh-retry, and 403 callback', async () => {
    let token = 'test-access-token';
    const onUnauthorized = vi.fn();
    const onForbidden = vi.fn();
    const refreshAccessToken = vi.fn(async () => {
      token = 'test-access-token-2';
      return token;
    });

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const authHeader = new Headers(init?.headers).get('authorization');

      if (url.endsWith('/api/v1/targets/t-1') && init?.method === 'PATCH') {
        if (authHeader === 'Bearer test-access-token') {
          return new Response(
            JSON.stringify({ code: 'UNAUTHORIZED', message: 'Expired', requestId: 'req-1' }),
            { status: 401, headers: { 'content-type': 'application/json' } },
          );
        }
        expect(authHeader).toBe('Bearer test-access-token-2');
        return new Response(JSON.stringify({ id: 't-1', name: 'Updated Plan' }), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        });
      }

      if (url.endsWith('/api/v1/promos/p-1') && init?.method === 'DELETE') {
        return new Response(null, { status: 204 });
      }

      if (url.endsWith('/api/v1/alerts')) {
        return new Response(
          JSON.stringify({
            code: 'FORBIDDEN',
            message: 'Admin only',
            requestId: 'req-403',
          }),
          { status: 403, headers: { 'content-type': 'application/json' } },
        );
      }

      if (url.endsWith('/api/v1/targets/t-1/history')) {
        return new Response(
          JSON.stringify({
            target_id: 't-1',
            price_history: [
              {
                id: 1,
                targetId: 't-1',
                priceAmountCents: 798,
                priceCurrency: 'USD',
                billingCycle: 'monthly',
                priceDisplay: '$7.98 USD',
                recordedAt: '2026-11-30T00:00:00Z',
              },
            ],
            stock_events: [],
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }

      return new Response('', { status: 404 });
    }) as unknown as typeof fetch;

    const api = createApiClient({
      getBaseUrl: () => '',
      getAccessToken: () => token,
      refreshAccessToken,
      onUnauthorized,
      onForbidden,
      fetchImpl: fetchMock,
    });

    const patched = await api.updateTarget('t-1', { chinaOptimized: true });
    expect(patched.name).toBe('Updated Plan');
    expect(refreshAccessToken).toHaveBeenCalledTimes(1);

    await expect(api.deletePromo('p-1')).resolves.toBeUndefined();

    const hist = await api.getTargetHistory('t-1');
    expect(hist.targetId).toBe('t-1');
    expect(hist.priceHistory).toHaveLength(1);

    await expect(api.listAlerts()).rejects.toMatchObject({
      status: 403,
      code: ErrorCode.FORBIDDEN,
      requestId: 'req-403',
    } satisfies Partial<ApiError>);
    expect(onForbidden).toHaveBeenCalledTimes(1);
    expect(onUnauthorized).not.toHaveBeenCalled();
  });
});

describe('SSE parser & useSse hook', () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it('consumes named events, keep-alive comments, and split chunks cleanly', () => {
    const first = consumeSseBuffer(': keep-alive\n\nevent: stock_changed\ndata: {"kind":"stock_changed"');
    expect(first.events).toHaveLength(0);
    const second = consumeSseBuffer(`${first.remainder}\n\n`);
    expect(second.events).toHaveLength(1);
    expect(second.events[0].event).toBe('stock_changed');
  });

  it('sends Bearer token in Authorization header (never query string) and handles named + fallback events', async () => {
    const received: MonitorEvent[] = [];
    const onHeartbeat = vi.fn();
    let capturedUrl = '';
    let capturedAuth = '';

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      capturedUrl = String(input);
      capturedAuth = new Headers(init?.headers).get('authorization') ?? '';
      return new Response(
        sseStreamFromChunks([
          ': keep-alive\n\n',
          'event: heartbeat\ndata: {"kind":"heartbeat","occurredAt":"2026-11-30T07:00:00Z"}\n\n',
          'data: {"kind":"price_changed","vendorSlug":"cstserver","targetId":"t-1","payload":{"newCents":698},"occurredAt":"2026-11-30T07:01:00Z"}\n\n',
        ]),
        { status: 200, headers: { 'content-type': 'text/event-stream' } },
      );
    }) as unknown as typeof fetch;

    const { result, unmount } = renderHook(() =>
      useSse({
        enabled: true,
        baseUrl: '',
        accessToken: 'test-access-token',
        onEvent: (evt) => received.push(evt),
        onHeartbeat,
        fetchImpl: fetchMock,
      }),
    );

    await waitFor(() => {
      expect(received).toHaveLength(1);
    });

    expect(capturedUrl).toBe('/api/v1/events/stream');
    expect(capturedUrl).not.toContain('token');
    expect(capturedAuth).toBe('Bearer test-access-token');
    expect(onHeartbeat).toHaveBeenCalledWith('2026-11-30T07:00:00Z');
    expect(received[0].kind).toBe(MonitorEventKind.PRICE_CHANGED);
    expect(result.current.lastHeartbeatAt).toBe('2026-11-30T07:00:00Z');
    unmount();
  });

  it('stops immediately on 403 and schedules exponential backoff reconnect on 503', async () => {
    vi.useFakeTimers();
    const onForbidden = vi.fn();
    let calls = 0;

    const fetchMock = vi.fn(async () => {
      calls += 1;
      if (calls === 1) {
        return new Response('Service Unavailable', { status: 503 });
      }
      return new Response('Forbidden', { status: 403 });
    }) as unknown as typeof fetch;

    const { result, unmount } = renderHook(() =>
      useSse({
        enabled: true,
        baseUrl: '',
        accessToken: 'test-access-token',
        onForbidden,
        fetchImpl: fetchMock,
      }),
    );

    await vi.waitFor(() => {
      expect(result.current.status).toBe('reconnecting');
    });
    expect(result.current.reconnectCount).toBe(1);

    await vi.advanceTimersByTimeAsync(1100);

    await vi.waitFor(() => {
      expect(result.current.status).toBe('error');
    });
    expect(onForbidden).toHaveBeenCalledWith(403);
    expect(calls).toBe(2);
    unmount();
  });
});
