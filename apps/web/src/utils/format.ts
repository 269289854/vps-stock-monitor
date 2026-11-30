import { ROUTE_TYPE_OPTIONS } from '../constants/routes';
import type { TargetView } from '../types/api';
import { RouteType, StockStatus } from '../types/enums';

const ROUTE_LABEL_MAP: ReadonlyMap<string, string> = new Map(
  ROUTE_TYPE_OPTIONS.map((item) => [item.value, item.label]),
);

export function getRouteTypeLabel(routeType: RouteType | string): string {
  return ROUTE_LABEL_MAP.get(routeType) ?? routeType;
}

const REGION_LABEL_MAP: ReadonlyMap<string, string> = new Map([
  ['de-fra', '德国 · 法兰克福'],
  ['hk-hkg', '中国香港'],
  ['hk', '中国香港'],
  ['jp-tyo', '日本 · 东京'],
  ['jp-nrt', '日本 · 东京'],
  ['jp-osa', '日本 · 大阪'],
  ['jp-kix', '日本 · 大阪'],
  ['us-lax', '美国 · 洛杉矶'],
  ['us-sjc', '美国 · 圣何塞'],
  ['us-sea', '美国 · 西雅图'],
  ['us-nyc', '美国 · 纽约'],
  ['us-ewr', '美国 · 纽约'],
  ['us-dal', '美国 · 达拉斯'],
  ['us-dfw', '美国 · 达拉斯'],
  ['us-chi', '美国 · 芝加哥'],
  ['us-ord', '美国 · 芝加哥'],
  ['us-mia', '美国 · 迈阿密'],
  ['us-fmt', '美国 · 弗里蒙特'],
  ['us-ash', '美国 · 阿什本'],
  ['us-iad', '美国 · 阿什本'],
  ['us-atl', '美国 · 亚特兰大'],
  ['sg-sin', '新加坡'],
  ['sg', '新加坡'],
  ['tw-tpe', '中国台湾 · 台北'],
  ['tw', '中国台湾'],
  ['mo', '中国澳门'],
  ['cn', '中国大陆'],
  ['kr-sel', '韩国 · 首尔'],
  ['kr-icn', '韩国 · 首尔'],
  ['gb-lon', '英国 · 伦敦'],
  ['uk-lon', '英国 · 伦敦'],
  ['nl-ams', '荷兰 · 阿姆斯特丹'],
  ['fr-par', '法国 · 巴黎'],
  ['ca-yyz', '加拿大 · 多伦多'],
  ['ca-yvr', '加拿大 · 温哥华'],
  ['au-syd', '澳大利亚 · 悉尼'],
  ['global', '全球'],
  ['unknown', '未知地区'],
]);

const COUNTRY_NAME_MAP: ReadonlyMap<string, string> = new Map([
  ['us', '美国'],
  ['hk', '中国香港'],
  ['tw', '中国台湾'],
  ['mo', '中国澳门'],
  ['cn', '中国大陆'],
  ['jp', '日本'],
  ['de', '德国'],
  ['sg', '新加坡'],
  ['kr', '韩国'],
  ['gb', '英国'],
  ['uk', '英国'],
  ['nl', '荷兰'],
  ['fr', '法国'],
  ['ca', '加拿大'],
  ['au', '澳大利亚'],
  ['ru', '俄罗斯'],
  ['tr', '土耳其'],
  ['in', '印度'],
  ['my', '马来西亚'],
  ['th', '泰国'],
  ['vn', '越南'],
  ['ph', '菲律宾'],
  ['id', '印度尼西亚'],
  ['ch', '瑞士'],
  ['se', '瑞典'],
  ['fi', '芬兰'],
  ['pl', '波兰'],
  ['it', '意大利'],
  ['es', '西班牙'],
  ['br', '巴西'],
  ['lu', '卢森堡'],
]);

export function formatRegionLabel(regionCode: string | null | undefined): string {
  const trimmed = regionCode?.trim() ?? '';
  if (!trimmed) {
    return '未知地区';
  }
  const normalized = trimmed.toLowerCase().replace(/_/g, '-');
  const exact = REGION_LABEL_MAP.get(normalized);
  if (exact) {
    return exact;
  }
  const countryOnly = COUNTRY_NAME_MAP.get(normalized);
  if (countryOnly) {
    return countryOnly;
  }
  const dashIdx = normalized.indexOf('-');
  if (dashIdx > 0 && dashIdx < normalized.length - 1) {
    const cc = normalized.slice(0, dashIdx);
    const rest = normalized.slice(dashIdx + 1);
    const country = COUNTRY_NAME_MAP.get(cc);
    if (country) {
      return `${country} · ${rest.toUpperCase()}`;
    }
  }
  return trimmed;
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
