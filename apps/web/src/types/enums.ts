export const StockStatus = {
  UNKNOWN: 'unknown',
  IN_STOCK: 'in_stock',
  OUT_OF_STOCK: 'out_of_stock',
} as const;
export type StockStatus = (typeof StockStatus)[keyof typeof StockStatus];

export const RouteType = {
  CN2_GIA: 'cn2_gia',
  CN2_GT: 'cn2_gt',
  CHINA_PREMIUM_CN2: 'china_premium_cn2',
  CHINA_PREMIUM: 'china_premium',
  CHINA_OPTIMIZED_VIP: 'china_optimized_vip',
  AS9929: 'as9929',
  CMIN2: 'cmin2',
  CMI: 'cmi',
  BGP_DIRECT: 'bgp_direct',
  SOFTBANK: 'softbank',
  IIJ: 'iij',
  STANDARD: 'standard',
  RESIDENTIAL: 'residential',
} as const;
export type RouteType = (typeof RouteType)[keyof typeof RouteType];

export const ALL_ROUTE_TYPES: readonly RouteType[] = [
  RouteType.CN2_GIA,
  RouteType.CN2_GT,
  RouteType.CHINA_PREMIUM_CN2,
  RouteType.CHINA_PREMIUM,
  RouteType.CHINA_OPTIMIZED_VIP,
  RouteType.AS9929,
  RouteType.CMIN2,
  RouteType.CMI,
  RouteType.BGP_DIRECT,
  RouteType.SOFTBANK,
  RouteType.IIJ,
  RouteType.STANDARD,
  RouteType.RESIDENTIAL,
];

export const PromoScopeType = {
  VENDOR: 'vendor',
  GROUP: 'group',
  TARGET: 'target',
} as const;
export type PromoScopeType = (typeof PromoScopeType)[keyof typeof PromoScopeType];

export const PromoDiscountType = {
  RATE: 'rate',
  FIXED_AMOUNT: 'fixed_amount',
} as const;
export type PromoDiscountType = (typeof PromoDiscountType)[keyof typeof PromoDiscountType];

export const AuthMode = {
  OIDC: 'oidc',
  DEV_BYPASS: 'dev_bypass',
} as const;
export type AuthMode = (typeof AuthMode)[keyof typeof AuthMode];

export const NotificationChannelType = {
  SMTP: 'smtp',
  TELEGRAM: 'telegram',
  WEBHOOK: 'webhook',
} as const;
export type NotificationChannelType =
  (typeof NotificationChannelType)[keyof typeof NotificationChannelType];

export const MonitorEventKind = {
  STOCK_CHANGED: 'stock_changed',
  PRICE_CHANGED: 'price_changed',
  PROBE_FAILED: 'probe_failed',
  PROBE_RECOVERED: 'probe_recovered',
  GROUP_SYNCED: 'group_synced',
  HEARTBEAT: 'heartbeat',
} as const;
export type MonitorEventKind = (typeof MonitorEventKind)[keyof typeof MonitorEventKind];

export const ErrorCode = {
  INVALID_INPUT: 'INVALID_INPUT',
  UNAUTHORIZED: 'UNAUTHORIZED',
  FORBIDDEN: 'FORBIDDEN',
  NOT_FOUND: 'NOT_FOUND',
  CONFLICT: 'CONFLICT',
  SSRF_BLOCKED: 'SSRF_BLOCKED',
  CRYPTO_ERROR: 'CRYPTO_ERROR',
  UPSTREAM_TIMEOUT: 'UPSTREAM_TIMEOUT',
  UPSTREAM_ERROR: 'UPSTREAM_ERROR',
  DATABASE_ERROR: 'DATABASE_ERROR',
  INTERNAL_ERROR: 'INTERNAL_ERROR',
} as const;
export type ErrorCode = (typeof ErrorCode)[keyof typeof ErrorCode];
