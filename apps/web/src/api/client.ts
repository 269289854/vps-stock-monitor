import { API_ROUTES, HTTP_HEADERS, HTTP_STATUS } from '../constants/routes';
import type {
  AuditLogEntry,
  AuthConfigResponse,
  AuthMeResult,
  CreatePromoCmd,
  ErrorEnvelope,
  GroupFilterQuery,
  HealthResponse,
  MonitorGroup,
  PaginatedResult,
  PriceHistoryEntry,
  PromoCode,
  SmtpSettingsView,
  SmtpTestResult,
  StockEvent,
  TargetFilterQuery,
  TargetHistoryResponse,
  TargetView,
  TestSmtpCmd,
  TriggerDiscoveryResult,
  TriggerProbeResult,
  UpdatePromoCmd,
  UpdateSmtpSettingsCmd,
  UpdateTargetCmd,
  UserRecord,
} from '../types/api';
import { ErrorCode } from '../types/enums';

export type QueryParamValue = string | number | boolean | null | undefined;
export type QueryParams = Record<string, QueryParamValue>;

export class ApiError extends Error {
  readonly status: number;
  readonly code: ErrorCode;
  readonly requestId?: string;
  readonly envelope?: ErrorEnvelope;

  constructor(
    message: string,
    status: number,
    code: ErrorCode,
    requestId?: string,
    envelope?: ErrorEnvelope,
  ) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.requestId = requestId;
    this.envelope = envelope;
    Object.setPrototypeOf(this, ApiError.prototype);
  }
}

export interface ApiClientConfig {
  getBaseUrl: () => string;
  getAccessToken?: () => string | null;
  refreshAccessToken?: () => Promise<string | null>;
  onUnauthorized?: () => void;
  onForbidden?: (err: ApiError) => void;
  fetchImpl?: typeof fetch;
}

const KNOWN_ERROR_CODES: ReadonlySet<string> = new Set(Object.values(ErrorCode));

export function mapStatusToErrorCode(status: number): ErrorCode {
  switch (status) {
    case HTTP_STATUS.BAD_REQUEST:
      return ErrorCode.INVALID_INPUT;
    case HTTP_STATUS.UNAUTHORIZED:
      return ErrorCode.UNAUTHORIZED;
    case HTTP_STATUS.FORBIDDEN:
      return ErrorCode.FORBIDDEN;
    case HTTP_STATUS.NOT_FOUND:
      return ErrorCode.NOT_FOUND;
    case HTTP_STATUS.CONFLICT:
      return ErrorCode.CONFLICT;
    case HTTP_STATUS.UNPROCESSABLE_ENTITY:
      return ErrorCode.SSRF_BLOCKED;
    case HTTP_STATUS.BAD_GATEWAY:
      return ErrorCode.UPSTREAM_ERROR;
    case HTTP_STATUS.GATEWAY_TIMEOUT:
      return ErrorCode.UPSTREAM_TIMEOUT;
    default:
      return ErrorCode.INTERNAL_ERROR;
  }
}

export function normalizeBaseUrl(url: string): string {
  const trimmed = url.trim();
  if (!trimmed) {
    return '';
  }
  const parsed = new URL(trimmed);
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new Error('Server base URL must use http or https protocol');
  }
  return trimmed.replace(/\/+$/, '');
}

export function buildApiUrl(baseUrl: string, path: string, query?: QueryParams): string {
  const normalizedBase = normalizeBaseUrl(baseUrl);
  const normalizedPath = path.startsWith('/') ? path : `/${path}`;
  const search = new URLSearchParams();

  if (query) {
    for (const [key, value] of Object.entries(query)) {
      if (value === undefined || value === null) {
        continue;
      }
      if (typeof value === 'string' && value === '') {
        continue;
      }
      search.set(key, String(value));
    }
  }

  const qs = search.toString();
  return `${normalizedBase}${normalizedPath}${qs ? `?${qs}` : ''}`;
}

function isErrorEnvelope(value: unknown): value is ErrorEnvelope {
  if (!value || typeof value !== 'object') {
    return false;
  }
  const candidate = value as Record<string, unknown>;
  return (
    typeof candidate.code === 'string' &&
    KNOWN_ERROR_CODES.has(candidate.code) &&
    typeof candidate.message === 'string'
  );
}

export async function parseApiErrorResponse(response: Response): Promise<ApiError> {
  const headerRequestId = response.headers.get(HTTP_HEADERS.REQUEST_ID)?.trim() || undefined;
  let rawText = '';
  try {
    rawText = await response.text();
  } catch {
    rawText = '';
  }

  if (rawText) {
    try {
      const parsed: unknown = JSON.parse(rawText);
      if (isErrorEnvelope(parsed)) {
        const requestId =
          typeof parsed.requestId === 'string' && parsed.requestId.trim()
            ? parsed.requestId.trim()
            : headerRequestId;
        const details =
          parsed.details && typeof parsed.details === 'object' && !Array.isArray(parsed.details)
            ? parsed.details
            : undefined;
        const envelope: ErrorEnvelope = {
          code: parsed.code,
          message: parsed.message,
          details,
          requestId: requestId ?? null,
        };
        return new ApiError(parsed.message, response.status, parsed.code, requestId, envelope);
      }
    } catch {
      // Fall through to status-based error construction when body is not JSON.
    }
  }

  const fallbackMessage = rawText.trim() || response.statusText || `HTTP ${response.status}`;
  return new ApiError(
    fallbackMessage,
    response.status,
    mapStatusToErrorCode(response.status),
    headerRequestId,
  );
}

export function unwrapArray<T>(data: unknown, candidateKeys: readonly string[] = ['items']): T[] {
  if (Array.isArray(data)) {
    return data as T[];
  }
  if (data && typeof data === 'object') {
    const obj = data as Record<string, unknown>;
    for (const key of candidateKeys) {
      if (Array.isArray(obj[key])) {
        return obj[key] as T[];
      }
    }
  }
  return [];
}

export function unwrapMe(data: unknown): AuthMeResult {
  if (data && typeof data === 'object') {
    const obj = data as Record<string, unknown>;
    const rawUser =
      obj.user && typeof obj.user === 'object' ? (obj.user as UserRecord) : (obj as unknown as UserRecord);
    const isAdmin = typeof obj.isAdmin === 'boolean' ? obj.isAdmin : true;
    return { user: rawUser, isAdmin };
  }
  throw new Error('Invalid /auth/me response payload');
}

export function normalizeTargetHistory(targetId: string, data: unknown): TargetHistoryResponse {
  if (data && typeof data === 'object') {
    const obj = data as Record<string, unknown>;
    const priceHistory = Array.isArray(obj.priceHistory)
      ? (obj.priceHistory as PriceHistoryEntry[])
      : Array.isArray(obj.price_history)
        ? (obj.price_history as PriceHistoryEntry[])
        : [];
    const stockEvents = Array.isArray(obj.stockEvents)
      ? (obj.stockEvents as StockEvent[])
      : Array.isArray(obj.stock_events)
        ? (obj.stock_events as StockEvent[])
        : [];
    const resolvedTargetId =
      typeof obj.targetId === 'string'
        ? obj.targetId
        : typeof obj.target_id === 'string'
          ? obj.target_id
          : targetId;
    return {
      targetId: resolvedTargetId,
      priceHistory,
      stockEvents,
    };
  }
  return { targetId, priceHistory: [], stockEvents: [] };
}

interface RequestOptions {
  method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
  path: string;
  query?: QueryParams;
  body?: unknown;
  accept?: string;
  responseType?: 'json' | 'text' | 'void';
  skipAuth?: boolean;
}

export function createApiClient(config: ApiClientConfig) {
  let activeRefreshPromise: Promise<string | null> | null = null;

  const getFetcher = (): typeof fetch => {
    const impl = config.fetchImpl ?? globalThis.fetch;
    if (!impl) {
      throw new Error('Fetch implementation is not available in this environment');
    }
    return impl;
  };

  const runSingleflightRefresh = async (): Promise<string | null> => {
    if (!config.refreshAccessToken) {
      return null;
    }
    if (!activeRefreshPromise) {
      activeRefreshPromise = config.refreshAccessToken().finally(() => {
        activeRefreshPromise = null;
      });
    }
    return activeRefreshPromise;
  };

  async function requestWithHeaders<T>(
    opts: RequestOptions,
    hasRetriedAuth = false,
    tokenOverride?: string,
  ): Promise<{ data: T; headers: Headers }> {
    const url = buildApiUrl(config.getBaseUrl(), opts.path, opts.query);
    const headers = new Headers();
    headers.set(HTTP_HEADERS.ACCEPT, opts.accept ?? HTTP_HEADERS.CONTENT_TYPE_JSON);

    if (!opts.skipAuth) {
      const token = tokenOverride?.trim() || config.getAccessToken?.()?.trim();
      if (token) {
        headers.set(HTTP_HEADERS.AUTHORIZATION, `${HTTP_HEADERS.BEARER_PREFIX}${token}`);
      }
    }

    let payload: string | undefined;
    if (opts.body !== undefined) {
      headers.set(HTTP_HEADERS.CONTENT_TYPE, HTTP_HEADERS.CONTENT_TYPE_JSON);
      payload = JSON.stringify(opts.body);
    }

    const fetcher = getFetcher();
    const response = await fetcher(url, {
      method: opts.method,
      headers,
      body: payload,
    });

    if (!response.ok) {
      if (
        response.status === HTTP_STATUS.UNAUTHORIZED &&
        !opts.skipAuth &&
        !hasRetriedAuth &&
        config.refreshAccessToken
      ) {
        let refreshedToken: string | null = null;
        try {
          refreshedToken = await runSingleflightRefresh();
        } catch {
          refreshedToken = null;
        }
        if (refreshedToken && refreshedToken.trim()) {
          return requestWithHeaders<T>(opts, true, refreshedToken.trim());
        }
      }
      const apiErr = await parseApiErrorResponse(response);
      if (response.status === HTTP_STATUS.UNAUTHORIZED) {
        config.onUnauthorized?.();
      } else if (response.status === HTTP_STATUS.FORBIDDEN) {
        config.onForbidden?.(apiErr);
      }
      throw apiErr;
    }

    if (opts.responseType === 'void' || response.status === HTTP_STATUS.NO_CONTENT) {
      return { data: undefined as T, headers: response.headers };
    }

    if (opts.responseType === 'text') {
      return { data: (await response.text()) as T, headers: response.headers };
    }

    const contentLength = response.headers.get('content-length');
    if (contentLength === '0') {
      return { data: undefined as T, headers: response.headers };
    }

    const rawBody = await response.text();
    if (!rawBody.trim()) {
      return { data: undefined as T, headers: response.headers };
    }
    return { data: JSON.parse(rawBody) as T, headers: response.headers };
  }

  async function request<T>(
    opts: RequestOptions,
    hasRetriedAuth = false,
    tokenOverride?: string,
  ): Promise<T> {
    const res = await requestWithHeaders<T>(opts, hasRetriedAuth, tokenOverride);
    return res.data;
  }

  function parseTotalHeader(headers: Headers, fallback: number): number {
    const raw = headers.get('x-total-count');
    if (!raw) {
      return fallback;
    }
    const parsed = Number.parseInt(raw, 10);
    return Number.isFinite(parsed) && parsed >= 0 ? parsed : fallback;
  }

  return {
    getHealth(): Promise<HealthResponse> {
      return request<HealthResponse>({
        method: 'GET',
        path: API_ROUTES.HEALTH,
        skipAuth: true,
      });
    },

    getAuthConfig(): Promise<AuthConfigResponse> {
      return request<AuthConfigResponse>({
        method: 'GET',
        path: API_ROUTES.AUTH_CONFIG,
        skipAuth: true,
      });
    },

    async getMe(): Promise<AuthMeResult> {
      const raw = await request<unknown>({
        method: 'GET',
        path: API_ROUTES.AUTH_ME,
      });
      return unwrapMe(raw);
    },

    async listGroups(filters?: GroupFilterQuery): Promise<MonitorGroup[]> {
      const query: QueryParams | undefined = filters
        ? {
            vendorSlug: filters.vendorSlug,
            q: filters.q,
            offset: filters.offset,
            limit: filters.limit,
          }
        : undefined;
      const raw = await request<unknown>({
        method: 'GET',
        path: API_ROUTES.GROUPS,
        query,
      });
      return unwrapArray<MonitorGroup>(raw, ['groups', 'items']);
    },

    async listGroupsPage(filters?: GroupFilterQuery): Promise<PaginatedResult<MonitorGroup>> {
      const query: QueryParams | undefined = filters
        ? {
            vendorSlug: filters.vendorSlug,
            q: filters.q,
            offset: filters.offset,
            limit: filters.limit,
          }
        : undefined;
      const { data, headers } = await requestWithHeaders<unknown>({
        method: 'GET',
        path: API_ROUTES.GROUPS,
        query,
      });
      const items = unwrapArray<MonitorGroup>(data, ['groups', 'items']);
      return {
        items,
        total: parseTotalHeader(headers, items.length),
      };
    },

    async listTargets(filters?: TargetFilterQuery): Promise<TargetView[]> {
      const query: QueryParams | undefined = filters
        ? {
            vendorSlug: filters.vendorSlug,
            groupId: filters.groupId,
            regionCode: filters.regionCode,
            routeType: filters.routeType || undefined,
            chinaOptimized: filters.chinaOptimized,
            stockStatus: filters.stockStatus || undefined,
            tag: filters.tag,
            q: filters.q,
            offset: filters.offset,
            limit: filters.limit,
          }
        : undefined;
      const raw = await request<unknown>({
        method: 'GET',
        path: API_ROUTES.TARGETS,
        query,
      });
      return unwrapArray<TargetView>(raw, ['targets', 'items']);
    },

    async listTargetsPage(filters?: TargetFilterQuery): Promise<PaginatedResult<TargetView>> {
      const query: QueryParams | undefined = filters
        ? {
            vendorSlug: filters.vendorSlug,
            groupId: filters.groupId,
            regionCode: filters.regionCode,
            routeType: filters.routeType || undefined,
            chinaOptimized: filters.chinaOptimized,
            stockStatus: filters.stockStatus || undefined,
            tag: filters.tag,
            q: filters.q,
            offset: filters.offset,
            limit: filters.limit,
          }
        : undefined;
      const { data, headers } = await requestWithHeaders<unknown>({
        method: 'GET',
        path: API_ROUTES.TARGETS,
        query,
      });
      const items = unwrapArray<TargetView>(data, ['targets', 'items']);
      return {
        items,
        total: parseTotalHeader(headers, items.length),
      };
    },

    updateTarget(id: string, cmd: UpdateTargetCmd): Promise<TargetView> {
      return request<TargetView>({
        method: 'PATCH',
        path: API_ROUTES.targetById(id),
        body: cmd,
      });
    },

    async getTargetHistory(id: string): Promise<TargetHistoryResponse> {
      const raw = await request<unknown>({
        method: 'GET',
        path: API_ROUTES.targetHistory(id),
      });
      return normalizeTargetHistory(id, raw);
    },

    triggerProbes(groupId?: string): Promise<TriggerProbeResult> {
      return request<TriggerProbeResult>({
        method: 'POST',
        path: API_ROUTES.PROBES_TRIGGER,
        body: groupId ? { groupId } : {},
      });
    },

    triggerDiscovery(): Promise<TriggerDiscoveryResult> {
      return request<TriggerDiscoveryResult>({
        method: 'POST',
        path: API_ROUTES.DISCOVERY_TRIGGER,
        body: {},
      });
    },

    async listPromos(): Promise<PromoCode[]> {
      const raw = await request<unknown>({
        method: 'GET',
        path: API_ROUTES.PROMOS,
      });
      return unwrapArray<PromoCode>(raw, ['promos', 'items']);
    },

    createPromo(cmd: CreatePromoCmd): Promise<PromoCode> {
      return request<PromoCode>({
        method: 'POST',
        path: API_ROUTES.PROMOS,
        body: cmd,
      });
    },

    updatePromo(id: string, cmd: UpdatePromoCmd): Promise<PromoCode> {
      return request<PromoCode>({
        method: 'PATCH',
        path: API_ROUTES.promoById(id),
        body: cmd,
      });
    },

    deletePromo(id: string): Promise<void> {
      return request<void>({
        method: 'DELETE',
        path: API_ROUTES.promoById(id),
        responseType: 'void',
      });
    },

    getSmtpSettings(): Promise<SmtpSettingsView> {
      return request<SmtpSettingsView>({
        method: 'GET',
        path: API_ROUTES.SETTINGS_SMTP,
      });
    },

    updateSmtpSettings(cmd: UpdateSmtpSettingsCmd): Promise<SmtpSettingsView> {
      return request<SmtpSettingsView>({
        method: 'PUT',
        path: API_ROUTES.SETTINGS_SMTP,
        body: cmd,
      });
    },

    testSmtpSettings(cmd?: TestSmtpCmd): Promise<SmtpTestResult> {
      return request<SmtpTestResult>({
        method: 'POST',
        path: API_ROUTES.SETTINGS_SMTP_TEST,
        body: cmd ?? {},
      });
    },

    async listAlerts(): Promise<AuditLogEntry[]> {
      const raw = await request<unknown>({
        method: 'GET',
        path: API_ROUTES.ALERTS,
      });
      return unwrapArray<AuditLogEntry>(raw, ['alerts', 'items']);
    },
  };
}

export type ApiClient = ReturnType<typeof createApiClient>;
