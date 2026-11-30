import { ROUTE_TYPE_OPTIONS } from '../constants/routes';
import type { TargetView } from '../types/api';
import { RouteType, StockStatus } from '../types/enums';

const ROUTE_LABEL_MAP: ReadonlyMap<string, string> = new Map(
  ROUTE_TYPE_OPTIONS.map((item) => [item.value, item.label]),
);

export function getRouteTypeLabel(routeType: RouteType | string): string {
  return ROUTE_LABEL_MAP.get(routeType) ?? routeType;
}

export function formatCents(
  cents: number | null | undefined,
  currency = 'USD',
  includeCurrency = false,
): string {
  if (cents === null || cents === undefined || !Number.isFinite(cents)) {
    return 'N/A';
  }
  const symbol = currency.toUpperCase() === 'CNY' ? '¥' : '$';
  const amount = (cents / 100).toFixed(2);
  return includeCurrency ? `${symbol}${amount} ${currency.toUpperCase()}` : `${symbol}${amount}`;
}

export function formatBillingCycle(cycle: string | null | undefined): string {
  switch (cycle?.trim().toLowerCase()) {
    case 'monthly':
      return '月付';
    case 'quarterly':
      return '季付';
    case 'semi_annually':
    case 'semiannually':
      return '半年付';
    case 'annually':
    case 'yearly':
      return '年付';
    case 'biennially':
      return '两年付';
    case 'triennially':
      return '三年付';
    case 'one_time':
    case 'onetime':
      return '一次性';
    default:
      return cycle?.trim() || '未知周期';
  }
}

export interface PriceDeltaInfo {
  deltaCents: number;
  direction: 'down' | 'up' | 'flat';
  label: string;
}

export function computePriceDelta(
  currentCents: number | null | undefined,
  previousCents: number | null | undefined,
  currency = 'USD',
): PriceDeltaInfo | null {
  if (
    currentCents === null ||
    currentCents === undefined ||
    previousCents === null ||
    previousCents === undefined ||
    !Number.isFinite(currentCents) ||
    !Number.isFinite(previousCents)
  ) {
    return null;
  }
  const deltaCents = currentCents - previousCents;
  if (deltaCents === 0) {
    return null;
  }
  const absFormatted = formatCents(Math.abs(deltaCents), currency, false);
  if (deltaCents < 0) {
    return {
      deltaCents,
      direction: 'down',
      label: `-${absFormatted}`,
    };
  }
  return {
    deltaCents,
    direction: 'up',
    label: `+${absFormatted}`,
  };
}

export function isTargetAllTimeLow(
  target: Pick<TargetView, 'isAllTimeLow' | 'priceAmountCents' | 'lowestPriceAmountCents'>,
): boolean {
  if (target.isAllTimeLow) {
    return true;
  }
  return (
    target.priceAmountCents !== null &&
    target.lowestPriceAmountCents !== null &&
    target.priceAmountCents <= target.lowestPriceAmountCents
  );
}

export function getStockStatusMeta(status: StockStatus): {
  label: string;
  badgeClass: string;
  dotClass: string;
} {
  switch (status) {
    case StockStatus.IN_STOCK:
      return {
        label: '有货',
        badgeClass: 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300',
        dotClass: 'bg-emerald-400',
      };
    case StockStatus.OUT_OF_STOCK:
      return {
        label: '缺货',
        badgeClass: 'border-rose-500/40 bg-rose-500/15 text-rose-300',
        dotClass: 'bg-rose-400',
      };
    case StockStatus.UNKNOWN:
    default:
      return {
        label: '未知',
        badgeClass: 'border-slate-600 bg-slate-800/80 text-slate-300',
        dotClass: 'bg-slate-400',
      };
  }
}

export function formatTimestamp(iso: string | null | undefined): string {
  if (!iso) {
    return '—';
  }
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) {
    return iso;
  }
  try {
    return new Intl.DateTimeFormat('zh-CN', {
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
      hour12: false,
    }).format(new Date(ms));
  } catch {
    return new Date(ms).toISOString();
  }
}
