import { useCallback, useEffect, useRef, useState } from 'react';
import { buildApiUrl } from '../api/client';
import {
  API_ROUTES,
  DEFAULTS,
  HTTP_HEADERS,
  HTTP_STATUS,
  SSE_EVENT_NAMES,
} from '../constants/routes';
import type { MonitorEvent } from '../types/api';
import { MonitorEventKind } from '../types/enums';

export type SseConnectionStatus = 'idle' | 'connecting' | 'connected' | 'reconnecting' | 'error';

export interface ParsedSseEvent {
  event: string;
  data: string;
  id?: string;
}

export interface UseSseOptions {
  enabled: boolean;
  baseUrl: string;
  accessToken: string | null;
  refreshAccessToken?: () => Promise<string | null>;
  onEvent?: (event: MonitorEvent) => void;
  onHeartbeat?: (occurredAt: string) => void;
  onForbidden?: (status: number) => void;
  fetchImpl?: typeof fetch;
}

export interface UseSseResult {
  status: SseConnectionStatus;
  lastHeartbeatAt: string | null;
  latestEvent: MonitorEvent | null;
  clearLatestEvent: () => void;
  reconnectCount: number;
  error: string | null;
}

const VALID_EVENT_KINDS: ReadonlySet<string> = new Set(Object.values(MonitorEventKind));

export function parseSseEventBlock(rawBlock: string): ParsedSseEvent | null {
  if (!rawBlock) {
    return null;
  }

  let eventName = 'message';
  let eventId: string | undefined;
  const dataLines: string[] = [];

  const lines = rawBlock.split(/\r\n|\r|\n/);
  for (const line of lines) {
    if (!line || line.startsWith(':')) {
      continue;
    }

    const colonIndex = line.indexOf(':');
    let field: string;
    let value: string;
    if (colonIndex === -1) {
      field = line;
      value = '';
    } else {
      field = line.slice(0, colonIndex);
      const rawVal = line.slice(colonIndex + 1);
      value = rawVal.startsWith(' ') ? rawVal.slice(1) : rawVal;
    }

    if (field === 'event') {
      eventName = value || 'message';
    } else if (field === 'data') {
      dataLines.push(value);
    } else if (field === 'id' && !value.includes('\0')) {
      eventId = value;
    }
  }

  if (dataLines.length === 0) {
    return null;
  }

  const parsed: ParsedSseEvent = {
    event: eventName,
    data: dataLines.join('\n'),
  };
  if (eventId !== undefined) {
    parsed.id = eventId;
  }
  return parsed;
}

export function consumeSseBuffer(buffer: string): {
  events: ParsedSseEvent[];
  remainder: string;
} {
  if (!buffer) {
    return { events: [], remainder: '' };
  }

  const hasTrailingCr = buffer.endsWith('\r');
  const working = (hasTrailingCr ? buffer.slice(0, -1) : buffer)
    .replace(/\r\n/g, '\n')
    .replace(/\r/g, '\n');

  const parts = working.split('\n\n');
  const lastPart = parts.pop() ?? '';
  const remainder = hasTrailingCr ? `${lastPart}\r` : lastPart;

  const events: ParsedSseEvent[] = [];
  for (const block of parts) {
    const parsed = parseSseEventBlock(block);
    if (parsed) {
      events.push(parsed);
    }
  }

  return { events, remainder };
}

function safeParseJsonObject(raw: string): Record<string, unknown> | null {
  try {
    const parsed: unknown = JSON.parse(raw);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
    return null;
  } catch {
    return null;
  }
}

export function normalizeMonitorEvent(evt: ParsedSseEvent): MonitorEvent | null {
  const json = safeParseJsonObject(evt.data);
  const rawKind =
    evt.event && evt.event !== 'message'
      ? evt.event
      : json && typeof json.kind === 'string'
        ? json.kind
        : null;

  if (!rawKind || !VALID_EVENT_KINDS.has(rawKind)) {
    return null;
  }

  const kind = rawKind as MonitorEventKind;
  const nowIso = new Date().toISOString();

  if (!json) {
    return {
      kind,
      vendorSlug: 'unknown',
      groupId: null,
      targetId: null,
      payload: { raw: evt.data },
      occurredAt: nowIso,
    };
  }

  const payload =
    json.payload && typeof json.payload === 'object' && !Array.isArray(json.payload)
      ? (json.payload as Record<string, unknown>)
      : json;

  return {
    kind,
    vendorSlug: typeof json.vendorSlug === 'string' ? json.vendorSlug : 'cstserver',
    groupId: typeof json.groupId === 'string' ? json.groupId : null,
    targetId: typeof json.targetId === 'string' ? json.targetId : null,
    payload,
    occurredAt:
      typeof json.occurredAt === 'string'
        ? json.occurredAt
        : typeof json.timestamp === 'string'
          ? json.timestamp
          : nowIso,
  };
}

export function useSse(options: UseSseOptions): UseSseResult {
  const {
    enabled,
    baseUrl,
    accessToken,
    refreshAccessToken,
    onEvent,
    onHeartbeat,
    onForbidden,
    fetchImpl,
  } = options;

  const [status, setStatus] = useState<SseConnectionStatus>('idle');
  const [lastHeartbeatAt, setLastHeartbeatAt] = useState<string | null>(null);
  const [latestEvent, setLatestEvent] = useState<MonitorEvent | null>(null);
  const [reconnectCount, setReconnectCount] = useState<number>(0);
  const [error, setError] = useState<string | null>(null);

  const refreshAccessTokenRef = useRef(refreshAccessToken);
  refreshAccessTokenRef.current = refreshAccessToken;
  const onEventRef = useRef(onEvent);
  onEventRef.current = onEvent;
  const onHeartbeatRef = useRef(onHeartbeat);
  onHeartbeatRef.current = onHeartbeat;
  const onForbiddenRef = useRef(onForbidden);
  onForbiddenRef.current = onForbidden;

  const clearLatestEvent = useCallback(() => {
    setLatestEvent(null);
  }, []);

  useEffect(() => {
    if (!enabled) {
      setStatus('idle');
      setError(null);
      return;
    }

    const fetcher = fetchImpl ?? globalThis.fetch;
    if (!fetcher) {
      setStatus('error');
      setError('Fetch implementation is not available');
      return;
    }

    let disposed = false;
    let attempt = 0;
    let activeController: AbortController | null = null;
    let reconnectTimer: ReturnType<typeof setTimeout> | null = null;

    const dispatchEvent = (evt: ParsedSseEvent) => {
      const normalized = normalizeMonitorEvent(evt);
      if (!normalized) {
        return;
      }

      if (normalized.kind === SSE_EVENT_NAMES.HEARTBEAT) {
        setLastHeartbeatAt(normalized.occurredAt);
        onHeartbeatRef.current?.(normalized.occurredAt);
        return;
      }

      setLatestEvent(normalized);
      onEventRef.current?.(normalized);
    };

    const scheduleReconnect = (message: string) => {
      if (disposed) {
        return;
      }
      const delay = Math.min(
        DEFAULTS.SSE_RECONNECT_MAX_MS,
        DEFAULTS.SSE_RECONNECT_BASE_MS * 2 ** attempt,
      );
      attempt += 1;
      setStatus('reconnecting');
      setError(message);
      setReconnectCount((prev) => prev + 1);
      reconnectTimer = setTimeout(() => {
        if (!disposed) {
          void connect(true);
        }
      }, delay);
    };

    const connect = async (isReconnect: boolean) => {
      if (disposed) {
        return;
      }
      activeController = new AbortController();
      setStatus(isReconnect ? 'reconnecting' : 'connecting');

      const headers = new Headers();
      headers.set(HTTP_HEADERS.ACCEPT, HTTP_HEADERS.CONTENT_TYPE_TEXT_EVENT_STREAM);
      const token = accessToken?.trim();
      if (token) {
        headers.set(HTTP_HEADERS.AUTHORIZATION, `${HTTP_HEADERS.BEARER_PREFIX}${token}`);
      }

      try {
        const url = buildApiUrl(baseUrl, API_ROUTES.EVENTS_STREAM);
        const response = await fetcher(url, {
          method: 'GET',
          headers,
          signal: activeController.signal,
        });

        if (disposed) {
          return;
        }

        if (response.status === HTTP_STATUS.UNAUTHORIZED) {
          if (refreshAccessTokenRef.current) {
            setStatus('reconnecting');
            setError('正在刷新会话令牌...');
            let nextToken: string | null = null;
            try {
              nextToken = await refreshAccessTokenRef.current();
            } catch {
              nextToken = null;
            }
            if (disposed) {
              return;
            }
            if (nextToken && nextToken.trim() && nextToken.trim() !== token) {
              return;
            }
          }
          setStatus('error');
          setError(`SSE 认证失败 (${response.status})`);
          return;
        }

        if (response.status === HTTP_STATUS.FORBIDDEN) {
          setStatus('error');
          setError(`SSE 权限被拒绝 (${response.status})`);
          onForbiddenRef.current?.(response.status);
          return;
        }

        if (!response.ok || !response.body) {
          scheduleReconnect(`SSE 连接失败 (${response.status})`);
          return;
        }

        attempt = 0;
        setStatus('connected');
        setError(null);

        const reader = response.body.getReader();
        const decoder = new TextDecoder('utf-8');
        let buffer = '';

        while (!disposed) {
          const { done, value } = await reader.read();
          if (done) {
            break;
          }
          if (value) {
            buffer += decoder.decode(value, { stream: true });
            const { events, remainder } = consumeSseBuffer(buffer);
            buffer = remainder;
            for (const evt of events) {
              dispatchEvent(evt);
            }
          }
        }

        buffer += decoder.decode();
        if (buffer.trim()) {
          const { events } = consumeSseBuffer(`${buffer}\n\n`);
          for (const evt of events) {
            dispatchEvent(evt);
          }
        }

        if (!disposed && !activeController.signal.aborted) {
          scheduleReconnect('SSE 连接已由服务端关闭');
        }
      } catch (err) {
        if (disposed || activeController?.signal.aborted) {
          return;
        }
        const message = err instanceof Error ? err.message : 'SSE 连接异常';
        scheduleReconnect(message);
      }
    };

    void connect(false);

    return () => {
      disposed = true;
      if (reconnectTimer !== null) {
        clearTimeout(reconnectTimer);
      }
      activeController?.abort();
    };
  }, [accessToken, baseUrl, enabled, fetchImpl]);

  return {
    status,
    lastHeartbeatAt,
    latestEvent,
    clearLatestEvent,
    reconnectCount,
    error,
  };
}
