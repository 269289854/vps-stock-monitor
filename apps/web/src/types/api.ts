import type {
  AuthMode,
  ErrorCode,
  MonitorEventKind,
  NotificationChannelType,
  PromoDiscountType,
  PromoScopeType,
  RouteType,
  StockStatus,
} from './enums';

export interface ErrorEnvelope {
  code: ErrorCode;
  message: string;
  requestId?: string | null;
  details?: Record<string, unknown>;
}

export interface HealthResponse {
  status: string;
  service: string;
  lastFlushAt?: string | null;
  lastFlushStatus?: string | null;
  flushedCount?: number | null;
}

export interface AuthConfigResponse {
  authMode: AuthMode;
  issuerUrl: string | null;
  clientId: string | null;
  scopes: string[];
}

export interface UserRecord {
  id: string;
  oidcSub: string;
  email: string | null;
  displayName: string | null;
  role: string;
  createdAt: string;
  lastLoginAt: string | null;
}

export interface AuthMeResult {
  user: UserRecord;
  isAdmin: boolean;
}

export interface MonitorGroup {
  id: string;
  vendorSlug: string;
  externalGid: string;
  name: string;
  iconUrl: string | null;
  regionCode: string;
  chinaOptimized: boolean;
  routeTypes: RouteType[];
  enabled: boolean;
  pollIntervalSecs: number;
  lastHash: string | null;
  lastProbedAt: string | null;
  lastCheckpointAt: string | null;
  consecutiveFailures: number;
  lastError: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface AggregatedPromo {
  id: string;
  scopeType: PromoScopeType;
  code: string;
  discountLabel: string;
  discountType?: PromoDiscountType | null;
  discountValue?: number | null;
  notes: string | null;
  expiresAt: string | null;
}

export interface MonitorTarget {
  id: string;
  groupId: string;
  vendorSlug: string;
  externalGid: string;
  externalPid: string;
  name: string;
  specs: string[];
  enabled: boolean;
  regionCode: string;
  chinaOptimized: boolean;
  routeTypes: RouteType[];
  customTags: string[];
  stockStatus: StockStatus;
  lastStockChangedAt: string | null;
  restockAlertEnabled: boolean;
  restockCooldownSecs: number;
  lastRestockAlertAt: string | null;
  lastFaultAlertAt: string | null;
  consecutiveFailures: number;
  priceAmountCents: number | null;
  priceCurrency: string;
  billingCycle: string;
  priceDisplay: string;
  previousPriceAmountCents: number | null;
  lowestPriceAmountCents: number | null;
  highestPriceAmountCents: number | null;
  priceAlertEnabled: boolean;
  targetPriceCents: number | null;
  priceCooldownSecs: number;
  lastPriceAlertAt: string | null;
  orderUrl: string;
  customOrderUrl: string | null;
  storeUrl: string;
  lastSeenAt: string | null;
  createdAt: string;
  updatedAt: string;
}

export interface TargetView extends MonitorTarget {
  isAllTimeLow: boolean;
  activePromos: AggregatedPromo[];
}

export interface TargetFilterQuery {
  vendorSlug?: string;
  groupId?: string;
  regionCode?: string;
  routeType?: RouteType | '';
  chinaOptimized?: boolean;
  stockStatus?: StockStatus | '';
  tag?: string;
  q?: string;
  offset?: number;
  limit?: number;
}

export interface GroupFilterQuery {
  vendorSlug?: string;
  q?: string;
  offset?: number;
  limit?: number;
}

export interface PaginatedResult<T> {
  items: T[];
  total: number;
}

export interface UpdateTargetCmd {
  regionCode?: string;
  chinaOptimized?: boolean;
  routeTypes?: RouteType[];
  customTags?: string[];
  restockAlertEnabled?: boolean;
  priceAlertEnabled?: boolean;
  targetPriceCents?: number | null;
  customOrderUrl?: string | null;
  enabled?: boolean;
}

export interface PriceHistoryEntry {
  id: number;
  targetId: string;
  priceAmountCents: number;
  priceCurrency: string;
  billingCycle: string;
  priceDisplay: string;
  recordedAt: string;
}

export interface StockEvent {
  id: number;
  targetId: string;
  fromStatus: StockStatus;
  toStatus: StockStatus;
  reason: string | null;
  recordedAt: string;
}

export interface TargetHistoryResponse {
  targetId: string;
  priceHistory: PriceHistoryEntry[];
  stockEvents: StockEvent[];
}

export interface PromoCode {
  id: string;
  scopeType: PromoScopeType;
  vendorSlug: string | null;
  groupId: string | null;
  targetId: string | null;
  code: string;
  discountLabel: string;
  discountType?: PromoDiscountType | null;
  discountValue?: number | null;
  notes: string | null;
  expiresAt: string | null;
  enabled: boolean;
  createdAt: string;
  updatedAt: string;
}

export interface CreatePromoCmd {
  scopeType: PromoScopeType;
  vendorSlug?: string | null;
  groupId?: string | null;
  targetId?: string | null;
  code: string;
  discountLabel: string;
  discountType?: PromoDiscountType | null;
  discountValue?: number | null;
  notes?: string | null;
  expiresAt?: string | null;
  enabled: boolean;
}

export interface UpdatePromoCmd {
  code?: string;
  discountLabel?: string;
  discountType?: PromoDiscountType | null;
  discountValue?: number | null;
  notes?: string | null;
  expiresAt?: string | null;
  enabled?: boolean;
}

export interface SmtpSettingsView {
  enabled: boolean;
  host: string;
  port: number;
  usernameHint: string;
  hasPassword: boolean;
  from: string;
  to: string[];
  useStarttls: boolean;
  useTls: boolean;
  allowInsecurePlain: boolean;
  updatedAt: string | null;
}

export interface UpdateSmtpSettingsCmd {
  enabled: boolean;
  host: string;
  port: number;
  username: string;
  password?: string | null;
  from?: string | null;
  to: string[];
  useStarttls?: boolean | null;
  useTls?: boolean | null;
  allowInsecurePlain?: boolean | null;
}

export interface TestSmtpCmd {
  to?: string | null;
}

export interface SmtpTestResult {
  ok?: boolean;
  sent?: boolean;
  message?: string;
  recipient?: string;
  recipients?: string[];
  sentAt?: string;
}

export interface AuditLogEntry {
  id: string;
  eventType: string;
  channelType: NotificationChannelType | null;
  vendorSlug: string | null;
  groupId: string | null;
  targetId: string | null;
  actorSub: string | null;
  recipientSummary: string | null;
  status: string;
  message: string | null;
  metadata: Record<string, unknown>;
  createdAt: string;
}

export interface MonitorEvent {
  kind: MonitorEventKind;
  vendorSlug: string;
  groupId: string | null;
  targetId: string | null;
  payload: Record<string, unknown>;
  occurredAt: string;
}

export interface TriggerProbeResult {
  probedGroups: number;
  updatedGroups: number;
  unchangedGroups: number;
  failedGroups: number;
}

export interface TriggerDiscoveryResult {
  vendorsScanned: number;
  groupsDiscovered: number;
}
