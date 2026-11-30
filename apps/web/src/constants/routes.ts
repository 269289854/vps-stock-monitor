export const API_PREFIX = '/api/v1' as const;

export const API_ROUTES = {
  HEALTH: '/health',
  AUTH_CONFIG: `${API_PREFIX}/auth/config`,
  AUTH_ME: `${API_PREFIX}/auth/me`,
  GROUPS: `${API_PREFIX}/groups`,
  TARGETS: `${API_PREFIX}/targets`,
  targetById: (id: string) => `${API_PREFIX}/targets/${encodeURIComponent(id)}`,
  targetHistory: (id: string) => `${API_PREFIX}/targets/${encodeURIComponent(id)}/history`,
  PROBES_TRIGGER: `${API_PREFIX}/probes/trigger`,
  DISCOVERY_TRIGGER: `${API_PREFIX}/discovery/trigger`,
  PROMOS: `${API_PREFIX}/promos`,
  promoById: (id: string) => `${API_PREFIX}/promos/${encodeURIComponent(id)}`,
  SETTINGS_SMTP: `${API_PREFIX}/settings/smtp`,
  SETTINGS_SMTP_TEST: `${API_PREFIX}/settings/smtp/test`,
  ALERTS: `${API_PREFIX}/alerts`,
  EVENTS_STREAM: `${API_PREFIX}/events/stream`,
} as const;

export const APP_ROUTES = {
  DASHBOARD: '/',
  SIGNIN: '/signin',
  FORBIDDEN: '/forbidden',
  AUTH_CALLBACK: '/auth/callback',
} as const;

export const STORAGE_KEYS = {
  SERVER_BASE_URL: 'vsm.server_base_url',
  PKCE_VERIFIER: 'vsm.pkce_verifier',
  OIDC_STATE: 'vsm.oidc_state',
  OIDC_REDIRECT_URI: 'vsm.oidc_redirect_uri',
  ACCESS_TOKEN: 'vsm.access_token',
  ID_TOKEN: 'vsm.id_token',
  REFRESH_TOKEN: 'vsm.refresh_token',
  TOKEN_EXPIRES_AT: 'vsm.token_expires_at',
  POST_LOGIN_REDIRECT: 'vsm.post_login_redirect',
} as const;

export const HTTP_HEADERS = {
  AUTHORIZATION: 'authorization',
  BEARER_PREFIX: 'Bearer ',
  REQUEST_ID: 'x-request-id',
  CONTENT_TYPE: 'content-type',
  ACCEPT: 'accept',
  CONTENT_TYPE_JSON: 'application/json',
  CONTENT_TYPE_FORM: 'application/x-www-form-urlencoded',
  CONTENT_TYPE_TEXT_EVENT_STREAM: 'text/event-stream',
} as const;

export const HTTP_STATUS = {
  OK: 200,
  CREATED: 201,
  NO_CONTENT: 204,
  BAD_REQUEST: 400,
  UNAUTHORIZED: 401,
  FORBIDDEN: 403,
  NOT_FOUND: 404,
  CONFLICT: 409,
  UNPROCESSABLE_ENTITY: 422,
  TOO_MANY_REQUESTS: 429,
  INTERNAL_SERVER_ERROR: 500,
  BAD_GATEWAY: 502,
  GATEWAY_TIMEOUT: 504,
} as const;

export const DEFAULTS = {
  DEFAULT_BASE_URL: '',
  DEFAULT_OIDC_SCOPES: ['openid', 'profile', 'email'] as readonly string[],
  OIDC_EXPIRY_SKEW_SECONDS: 30,
  OIDC_REFRESH_LEAD_SECONDS: 60,
  OIDC_REFRESH_MIN_DELAY_MS: 5_000,
  OIDC_REFRESH_MAX_DELAY_MS: 3_600_000,
  SSE_RECONNECT_BASE_MS: 1_000,
  SSE_RECONNECT_MAX_MS: 30_000,
} as const;

export const SSE_EVENT_NAMES = {
  STOCK_CHANGED: 'stock_changed',
  PRICE_CHANGED: 'price_changed',
  PROBE_FAILED: 'probe_failed',
  PROBE_RECOVERED: 'probe_recovered',
  GROUP_SYNCED: 'group_synced',
  HEARTBEAT: 'heartbeat',
} as const;

export const ROUTE_TYPE_OPTIONS = [
  { value: 'cn2_gia', label: 'CN2 GIA' },
  { value: 'cn2_gt', label: 'CN2 GT' },
  { value: 'china_premium_cn2', label: 'China Premium CN2' },
  { value: 'china_premium', label: 'China Premium' },
  { value: 'china_optimized_vip', label: 'China Optimized VIP' },
  { value: 'as9929', label: 'AS9929' },
  { value: 'cmin2', label: 'CMIN2' },
  { value: 'cmi', label: 'CMI' },
  { value: 'bgp_direct', label: 'BGP Direct' },
  { value: 'softbank', label: 'SoftBank' },
  { value: 'iij', label: 'IIJ' },
  { value: 'standard', label: 'Standard' },
  { value: 'residential', label: 'Residential' },
] as const;
