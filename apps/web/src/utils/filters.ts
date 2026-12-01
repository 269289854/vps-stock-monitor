import { ROUTE_TYPE_OPTIONS } from '../constants/routes';
import type { MonitorGroup, TargetView } from '../types/api';
import { type RouteType, StockStatus } from '../types/enums';
import { formatRegionLabel, isTargetAllTimeLow } from './format';

export type QuickFilterMode = 'all' | 'out_of_stock' | 'watched' | 'all_time_low';

export interface DashboardFilters {
  vendorSlug: string;
  groupId: string;
  regionCode: string;
  routeType: RouteType | '';
  chinaOptimized: boolean;
  stockStatus: StockStatus | '';
  tag: string;
  q: string;
  quick: QuickFilterMode;
}

export const INITIAL_FILTERS: DashboardFilters = {
  vendorSlug: '',
  groupId: '',
  regionCode: '',
  routeType: '',
  chinaOptimized: false,
  stockStatus: '',
  tag: '',
  q: '',
  quick: 'all',
};

export interface FacetOption<T extends string = string> {
  value: T;
  label: string;
  count: number;
}

export interface GroupFacetOption {
  group: MonitorGroup;
  count: number;
}

export interface FilterFacets {
  vendors: FacetOption<string>[];
  regions: FacetOption<string>[];
  groups: GroupFacetOption[];
  routeTypes: FacetOption<RouteType>[];
  stockStatuses: FacetOption<StockStatus>[];
  tags: FacetOption<string>[];
  quickCounts: Record<QuickFilterMode, number>;
  chinaOptimizedCount: number;
}

const STOCK_STATUS_ORDER: readonly StockStatus[] = [
  StockStatus.IN_STOCK,
  StockStatus.OUT_OF_STOCK,
  StockStatus.UNKNOWN,
];

const STOCK_STATUS_LABELS: Readonly<Record<StockStatus, string>> = {
  [StockStatus.IN_STOCK]: '有货',
  [StockStatus.OUT_OF_STOCK]: '缺货',
  [StockStatus.UNKNOWN]: '未知',
};

const CLEANUP_PRIORITY: readonly (keyof DashboardFilters)[] = [
  'groupId',
  'tag',
  'routeType',
  'stockStatus',
  'chinaOptimized',
  'quick',
  'regionCode',
  'vendorSlug',
  'q',
];

function clearFilterKey(filters: DashboardFilters, key: keyof DashboardFilters): void {
  switch (key) {
    case 'vendorSlug':
      filters.vendorSlug = INITIAL_FILTERS.vendorSlug;
      break;
    case 'groupId':
      filters.groupId = INITIAL_FILTERS.groupId;
      break;
    case 'regionCode':
      filters.regionCode = INITIAL_FILTERS.regionCode;
      break;
    case 'routeType':
      filters.routeType = INITIAL_FILTERS.routeType;
      break;
    case 'chinaOptimized':
      filters.chinaOptimized = INITIAL_FILTERS.chinaOptimized;
      break;
    case 'stockStatus':
      filters.stockStatus = INITIAL_FILTERS.stockStatus;
      break;
    case 'tag':
      filters.tag = INITIAL_FILTERS.tag;
      break;
    case 'q':
      filters.q = INITIAL_FILTERS.q;
      break;
    case 'quick':
      filters.quick = INITIAL_FILTERS.quick;
      break;
  }
}

export function matchesTargetFilters(
  target: TargetView,
  filters: DashboardFilters,
  excludeKeys?: ReadonlySet<keyof DashboardFilters>,
): boolean {
  const skip = (key: keyof DashboardFilters) => excludeKeys?.has(key) === true;

  if (!skip('vendorSlug') && filters.vendorSlug && target.vendorSlug !== filters.vendorSlug) {
    return false;
  }
  if (!skip('groupId') && filters.groupId && target.groupId !== filters.groupId) {
    return false;
  }
  if (!skip('regionCode') && filters.regionCode && target.regionCode !== filters.regionCode) {
    return false;
  }
  if (!skip('routeType') && filters.routeType && !target.routeTypes.includes(filters.routeType)) {
    return false;
  }
  if (!skip('chinaOptimized') && filters.chinaOptimized && !target.chinaOptimized) {
    return false;
  }
  if (!skip('stockStatus') && filters.stockStatus && target.stockStatus !== filters.stockStatus) {
    return false;
  }
  if (!skip('tag') && filters.tag && !target.customTags.includes(filters.tag)) {
    return false;
  }
  if (!skip('quick')) {
    if (filters.quick === 'out_of_stock' && target.stockStatus !== StockStatus.OUT_OF_STOCK) {
      return false;
    }
    if (
      filters.quick === 'watched' &&
      !target.restockAlertEnabled &&
      !target.priceAlertEnabled
    ) {
      return false;
    }
    if (filters.quick === 'all_time_low' && !isTargetAllTimeLow(target)) {
      return false;
    }
  }
  if (!skip('q')) {
    const keyword = filters.q.trim().toLowerCase();
    if (keyword) {
      const haystack = [
        target.name,
        target.vendorSlug,
        target.externalGid,
        target.externalPid,
        target.regionCode,
        formatRegionLabel(target.regionCode),
        ...target.specs,
        ...target.customTags,
        ...target.routeTypes,
      ]
        .join(' ')
        .toLowerCase();
      if (!haystack.includes(keyword)) {
        return false;
      }
    }
  }
  return true;
}

export function filterTargets(
  targets: readonly TargetView[],
  filters: DashboardFilters,
): TargetView[] {
  return targets.filter((target) => matchesTargetFilters(target, filters));
}

export function applyFilterChange<K extends keyof DashboardFilters>(
  prev: DashboardFilters,
  key: K,
  value: DashboardFilters[K],
  targets: readonly TargetView[],
): DashboardFilters {
  const next: DashboardFilters = { ...prev, [key]: value };

  // Never wipe dropdown/quick selections while user types or edits search text
  if (key === 'q') {
    return next;
  }

  // Resolve explicit semantic mutual exclusion between quick OOS filter and non-OOS stock status
  if (
    key === 'quick' &&
    value === 'out_of_stock' &&
    next.stockStatus !== '' &&
    next.stockStatus !== StockStatus.OUT_OF_STOCK
  ) {
    next.stockStatus = '';
  }
  if (
    key === 'stockStatus' &&
    value !== '' &&
    value !== StockStatus.OUT_OF_STOCK &&
    next.quick === 'out_of_stock'
  ) {
    next.quick = 'all';
  }

  // Clearing or widening a dimension never introduces new conflicts
  if (value === INITIAL_FILTERS[key]) {
    return next;
  }

  if (filterTargets(targets, next).length > 0) {
    return next;
  }

  // If the newly chosen condition matches nothing globally, preserve existing selections
  const onlyNew: DashboardFilters = { ...INITIAL_FILTERS, [key]: value };
  if (filterTargets(targets, onlyNew).length === 0) {
    return next;
  }

  // Pass 1: prune every other active dimension that is strictly pairwise incompatible with (key=value)
  const candidate: DashboardFilters = { ...next };
  for (const otherKey of CLEANUP_PRIORITY) {
    if (otherKey === key || candidate[otherKey] === INITIAL_FILTERS[otherKey]) {
      continue;
    }
    const pairwise: DashboardFilters = {
      ...INITIAL_FILTERS,
      [key]: value,
      [otherKey]: candidate[otherKey],
    };
    if (filterTargets(targets, pairwise).length === 0) {
      clearFilterKey(candidate, otherKey);
    }
  }

  if (filterTargets(targets, candidate).length > 0) {
    return candidate;
  }

  // Pass 2: multi-way empty intersection fallback from narrowest to broadest
  for (const otherKey of CLEANUP_PRIORITY) {
    if (otherKey === key || candidate[otherKey] === INITIAL_FILTERS[otherKey]) {
      continue;
    }
    clearFilterKey(candidate, otherKey);
    if (filterTargets(targets, candidate).length > 0) {
      return candidate;
    }
  }

  return candidate;
}

const EXCLUDE_VENDOR = new Set<keyof DashboardFilters>(['vendorSlug', 'groupId']);
const EXCLUDE_REGION = new Set<keyof DashboardFilters>(['regionCode', 'groupId']);
const EXCLUDE_GROUP = new Set<keyof DashboardFilters>(['groupId']);
const EXCLUDE_ROUTE = new Set<keyof DashboardFilters>(['routeType']);
const EXCLUDE_STOCK = new Set<keyof DashboardFilters>(['stockStatus']);
const EXCLUDE_STOCK_AND_QUICK = new Set<keyof DashboardFilters>(['stockStatus', 'quick']);
const EXCLUDE_TAG = new Set<keyof DashboardFilters>(['tag']);
const EXCLUDE_QUICK = new Set<keyof DashboardFilters>(['quick']);
const EXCLUDE_QUICK_AND_STOCK = new Set<keyof DashboardFilters>(['quick', 'stockStatus']);
const EXCLUDE_CHINA_OPT = new Set<keyof DashboardFilters>(['chinaOptimized']);

export function computeFilterFacets(
  targets: readonly TargetView[],
  groups: readonly MonitorGroup[],
  filters: DashboardFilters,
): FilterFacets {
  const vendorCounts = new Map<string, number>();
  const regionCounts = new Map<string, number>();
  const groupCounts = new Map<string, number>();
  const routeCounts = new Map<RouteType, number>();
  const stockCounts = new Map<StockStatus, number>();
  const tagCounts = new Map<string, number>();

  const quickCounts: Record<QuickFilterMode, number> = {
    all: 0,
    out_of_stock: 0,
    watched: 0,
    all_time_low: 0,
  };
  let chinaOptimizedCount = 0;

  const stockExcludes =
    filters.quick === 'out_of_stock' ? EXCLUDE_STOCK_AND_QUICK : EXCLUDE_STOCK;

  for (const target of targets) {
    if (matchesTargetFilters(target, filters, EXCLUDE_VENDOR)) {
      vendorCounts.set(target.vendorSlug, (vendorCounts.get(target.vendorSlug) ?? 0) + 1);
    }
    if (target.regionCode && matchesTargetFilters(target, filters, EXCLUDE_REGION)) {
      regionCounts.set(target.regionCode, (regionCounts.get(target.regionCode) ?? 0) + 1);
    }
    if (matchesTargetFilters(target, filters, EXCLUDE_GROUP)) {
      groupCounts.set(target.groupId, (groupCounts.get(target.groupId) ?? 0) + 1);
    }
    if (matchesTargetFilters(target, filters, EXCLUDE_ROUTE)) {
      for (const rt of new Set(target.routeTypes)) {
        routeCounts.set(rt, (routeCounts.get(rt) ?? 0) + 1);
      }
    }
    if (matchesTargetFilters(target, filters, stockExcludes)) {
      stockCounts.set(target.stockStatus, (stockCounts.get(target.stockStatus) ?? 0) + 1);
    }
    if (matchesTargetFilters(target, filters, EXCLUDE_TAG)) {
      for (const tag of new Set(target.customTags)) {
        if (tag) {
          tagCounts.set(tag, (tagCounts.get(tag) ?? 0) + 1);
        }
      }
    }
    if (matchesTargetFilters(target, filters, EXCLUDE_QUICK)) {
      quickCounts.all += 1;
      if (target.restockAlertEnabled || target.priceAlertEnabled) {
        quickCounts.watched += 1;
      }
      if (isTargetAllTimeLow(target)) {
        quickCounts.all_time_low += 1;
      }
    }
    if (
      target.stockStatus === StockStatus.OUT_OF_STOCK &&
      matchesTargetFilters(target, filters, EXCLUDE_QUICK_AND_STOCK)
    ) {
      quickCounts.out_of_stock += 1;
    }
    if (target.chinaOptimized && matchesTargetFilters(target, filters, EXCLUDE_CHINA_OPT)) {
      chinaOptimizedCount += 1;
    }
  }

  // Ensure any currently selected value stays represented even when count drops to 0
  if (filters.vendorSlug && !vendorCounts.has(filters.vendorSlug)) {
    vendorCounts.set(filters.vendorSlug, 0);
  }
  if (filters.regionCode && !regionCounts.has(filters.regionCode)) {
    regionCounts.set(filters.regionCode, 0);
  }
  if (filters.tag && !tagCounts.has(filters.tag)) {
    tagCounts.set(filters.tag, 0);
  }

  const vendors: FacetOption<string>[] = Array.from(vendorCounts.entries())
    .map(([value, count]) => ({ value, label: value, count }))
    .sort((a, b) => a.value.localeCompare(b.value));

  const regions: FacetOption<string>[] = Array.from(regionCounts.entries())
    .map(([value, count]) => ({ value, label: formatRegionLabel(value), count }))
    .sort((a, b) => a.label.localeCompare(b.label, 'zh-CN'));

  const groupFacetOptions: GroupFacetOption[] = [];
  for (const group of groups) {
    const count = groupCounts.get(group.id) ?? 0;
    if (count > 0 || group.id === filters.groupId) {
      groupFacetOptions.push({ group, count });
    }
  }

  const routeTypes: FacetOption<RouteType>[] = [];
  for (const opt of ROUTE_TYPE_OPTIONS) {
    const count = routeCounts.get(opt.value) ?? 0;
    if (count > 0 || opt.value === filters.routeType) {
      routeTypes.push({ value: opt.value, label: opt.label, count });
    }
  }

  const stockStatuses: FacetOption<StockStatus>[] = [];
  for (const status of STOCK_STATUS_ORDER) {
    const count = stockCounts.get(status) ?? 0;
    if (count > 0 || status === filters.stockStatus) {
      stockStatuses.push({ value: status, label: STOCK_STATUS_LABELS[status], count });
    }
  }

  const tags: FacetOption<string>[] = Array.from(tagCounts.entries())
    .map(([value, count]) => ({ value, label: value, count }))
    .sort((a, b) => a.value.localeCompare(b.value));

  return {
    vendors,
    regions,
    groups: groupFacetOptions,
    routeTypes,
    stockStatuses,
    tags,
    quickCounts,
    chinaOptimizedCount,
  };
}
