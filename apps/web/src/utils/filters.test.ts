import { describe, expect, it } from 'vitest';
import type { MonitorGroup, TargetView } from '../types/api';
import { RouteType, StockStatus } from '../types/enums';
import {
  applyFilterChange,
  computeFilterFacets,
  filterTargets,
  INITIAL_FILTERS,
  type DashboardFilters,
} from './filters';

function makeGroup(
  id: string,
  externalGid: string,
  name: string,
  regionCode: string,
  routeTypes: RouteType[],
  chinaOptimized: boolean,
  vendorSlug = 'cstserver',
): MonitorGroup {
  return {
    id,
    vendorSlug,
    externalGid,
    name,
    iconUrl: null,
    regionCode,
    chinaOptimized,
    routeTypes,
    enabled: true,
    pollIntervalSecs: 60,
    lastHash: 'h',
    lastProbedAt: '2026-12-01T00:00:00Z',
    lastCheckpointAt: '2026-12-01T00:00:00Z',
    consecutiveFailures: 0,
    lastError: null,
    createdAt: '2026-12-01T00:00:00Z',
    updatedAt: '2026-12-01T00:00:00Z',
  };
}

function makeTarget(overrides: Partial<TargetView> & { id: string; groupId: string }): TargetView {
  return {
    vendorSlug: 'cstserver',
    externalGid: '1',
    externalPid: overrides.id,
    name: `Plan ${overrides.id}`,
    specs: ['1 Cpu', '1GB RAM'],
    enabled: true,
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: [RouteType.CN2_GIA],
    customTags: [],
    stockStatus: StockStatus.IN_STOCK,
    lastStockChangedAt: null,
    restockAlertEnabled: false,
    restockCooldownSecs: 1800,
    lastRestockAlertAt: null,
    lastFaultAlertAt: null,
    consecutiveFailures: 0,
    priceAmountCents: 498,
    priceCurrency: 'USD',
    billingCycle: 'monthly',
    priceDisplay: '$4.98 USD',
    previousPriceAmountCents: 498,
    lowestPriceAmountCents: 498,
    highestPriceAmountCents: 498,
    priceAlertEnabled: false,
    targetPriceCents: null,
    priceCooldownSecs: 1800,
    lastPriceAlertAt: null,
    orderUrl: 'https://cstserver.com/cart.php',
    customOrderUrl: null,
    storeUrl: 'https://cstserver.com/store.php',
    lastSeenAt: '2026-12-01T00:00:00Z',
    createdAt: '2026-12-01T00:00:00Z',
    updatedAt: '2026-12-01T00:00:00Z',
    isAllTimeLow: true,
    activePromos: [],
    ...overrides,
  };
}

const GROUPS: MonitorGroup[] = [
  makeGroup('grp-la-vip', '14', 'LA VIP', 'us-lax', [RouteType.CHINA_OPTIMIZED_VIP], true),
  makeGroup('grp-la-cn2', '33', 'LA CN2', 'us-lax', [RouteType.CN2_GIA], true),
  makeGroup('grp-hk', '13', 'HK Premium', 'hk-hkg', [RouteType.CHINA_PREMIUM], true),
  makeGroup('grp-de', '22', 'DE Standard', 'de-fra', [RouteType.STANDARD], false, 'othervendor'),
];

const TARGETS: TargetView[] = [
  makeTarget({
    id: 't-la-vip-1',
    groupId: 'grp-la-vip',
    externalGid: '14',
    name: '1H US VIP',
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: [RouteType.CHINA_OPTIMIZED_VIP],
    stockStatus: StockStatus.IN_STOCK,
    customTags: ['hot'],
  }),
  makeTarget({
    id: 't-la-cn2-1',
    groupId: 'grp-la-cn2',
    externalGid: '33',
    name: '1H US CN2',
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: [RouteType.CN2_GIA],
    stockStatus: StockStatus.OUT_OF_STOCK,
    customTags: ['hot', 'cn2'],
  }),
  makeTarget({
    id: 't-hk-1',
    groupId: 'grp-hk',
    externalGid: '13',
    name: '1H HK Prem',
    regionCode: 'hk-hkg',
    chinaOptimized: true,
    routeTypes: [RouteType.CHINA_PREMIUM],
    stockStatus: StockStatus.OUT_OF_STOCK,
    customTags: ['asia'],
  }),
  makeTarget({
    id: 't-de-1',
    groupId: 'grp-de',
    externalGid: '22',
    vendorSlug: 'othervendor',
    name: '1H DE Std',
    regionCode: 'de-fra',
    chinaOptimized: false,
    routeTypes: [RouteType.STANDARD],
    stockStatus: StockStatus.IN_STOCK,
    customTags: ['eu'],
    priceAmountCents: 600,
    lowestPriceAmountCents: 400,
    isAllTimeLow: false,
  }),
];

describe('faceted filter linkage engine', () => {
  it('hides zero-match enum options and narrows groups & routes by region', () => {
    const initialFacets = computeFilterFacets(TARGETS, GROUPS, INITIAL_FILTERS);
    // Only 4 routeTypes present in data (SoftBank/IIJ/etc. omitted)
    expect(initialFacets.routeTypes.map((r) => [r.value, r.count])).toEqual([
      [RouteType.CN2_GIA, 1],
      [RouteType.CHINA_PREMIUM, 1],
      [RouteType.CHINA_OPTIMIZED_VIP, 1],
      [RouteType.STANDARD, 1],
    ]);
    // Unknown stock status omitted
    expect(initialFacets.stockStatuses.map((s) => [s.value, s.count])).toEqual([
      [StockStatus.IN_STOCK, 2],
      [StockStatus.OUT_OF_STOCK, 2],
    ]);

    const filters = applyFilterChange(INITIAL_FILTERS, 'regionCode', 'us-lax', TARGETS);
    const laFacets = computeFilterFacets(TARGETS, GROUPS, filters);
    expect(laFacets.groups.map((g) => [g.group.id, g.count])).toEqual([
      ['grp-la-vip', 1],
      ['grp-la-cn2', 1],
    ]);
    expect(laFacets.routeTypes.map((r) => [r.value, r.count])).toEqual([
      [RouteType.CN2_GIA, 1],
      [RouteType.CHINA_OPTIMIZED_VIP, 1],
    ]);
    expect(laFacets.regions.map((r) => [r.value, r.count])).toEqual([
      ['de-fra', 1],
      ['us-lax', 2],
      ['hk-hkg', 1],
    ]);
  });

  it('does not lock region or vendor when a group is selected, and auto-clears group when region changes', () => {
    let f = applyFilterChange(INITIAL_FILTERS, 'stockStatus', StockStatus.IN_STOCK, TARGETS);
    f = applyFilterChange(f, 'groupId', 'grp-la-vip', TARGETS);

    const facetsWithGroup = computeFilterFacets(TARGETS, GROUPS, f);
    // Group is LA VIP (in_stock), so region dropdown still shows other regions matching stockStatus=in_stock (DE + US)!
    expect(facetsWithGroup.regions.map((r) => [r.value, r.count])).toEqual([
      ['de-fra', 1],
      ['us-lax', 1],
    ]);
    expect(facetsWithGroup.vendors.map((v) => [v.value, v.count])).toEqual([
      ['cstserver', 1],
      ['othervendor', 1],
    ]);

    // Switching region to de-fra auto-clears grp-la-vip while preserving compatible stockStatus=in_stock
    f = applyFilterChange(f, 'regionCode', 'de-fra', TARGETS);
    expect(f.groupId).toBe('');
    expect(f.regionCode).toBe('de-fra');
    expect(f.stockStatus).toBe(StockStatus.IN_STOCK);
    expect(filterTargets(TARGETS, f).map((t) => t.id)).toEqual(['t-de-1']);
  });

  it('narrows regions and groups when routeType is selected', () => {
    const f = applyFilterChange(INITIAL_FILTERS, 'routeType', RouteType.CN2_GIA, TARGETS);
    const facets = computeFilterFacets(TARGETS, GROUPS, f);
    expect(facets.regions.map((r) => [r.value, r.count])).toEqual([['us-lax', 1]]);
    expect(facets.groups.map((g) => [g.group.id, g.count])).toEqual([['grp-la-cn2', 1]]);
  });

  it('Pass 1 preserves compatible dimensions while pruning only strictly conflicting ones', () => {
    // Select region=us-lax (compatible with hot, not compatible with hk) + tag='hot' + region='us-lax'
    // First create filters where groupId='grp-la-cn2' and custom scenario:
    // Actually: select routeType='cn2_gia' and tag='hot' -> Wait, grp-la-cn2 has tag='hot' & 'cn2'.
    // Suppose groupId='grp-la-cn2' (has cn2_gia + hot + us-lax) AND stockStatus='out_of_stock'.
    // Switch tag='hot' -> grp-la-cn2 matches (t-la-cn2-1), no cleanup needed.
    // Now switch routeType=CHINA_OPTIMIZED_VIP when prev has region='us-lax' (compatible!), groupId='grp-la-cn2' (incompatible!), tag='hot' (compatible!)
    let f: DashboardFilters = {
      ...INITIAL_FILTERS,
      regionCode: 'us-lax',
      groupId: 'grp-la-cn2',
      tag: 'hot',
    };
    f = applyFilterChange(f, 'routeType', RouteType.CHINA_OPTIMIZED_VIP, TARGETS);
    expect(f.routeType).toBe(RouteType.CHINA_OPTIMIZED_VIP);
    expect(f.groupId).toBe(''); // incompatible with CHINA_OPTIMIZED_VIP
    expect(f.regionCode).toBe('us-lax'); // compatible!
    expect(f.tag).toBe('hot'); // compatible!
    expect(filterTargets(TARGETS, f).map((t) => t.id)).toEqual(['t-la-vip-1']);
  });

  it('Pass 2 resolves three-way empty intersections cleanly from narrowest to broadest', () => {
    // Both region='us-lax' and tag='hot' are pairwise compatible with groupId='grp-la-vip' (Wait: t-la-vip-1 has both),
    // so test with stockStatus='out_of_stock' (t-la-cn2-1: us-lax, hot, out_of_stock) vs routeType vs tag:
    // Wait: t-la-vip-1 = us-lax + in_stock + hot
    // t-la-cn2-1 = us-lax + out_of_stock + hot + cn2
    // Start with region='us-lax' + stockStatus='in_stock' -> now apply a multi-way conflict:
    // Make prev = { ...INITIAL_FILTERS, regionCode: 'us-lax', chinaOptimized: true, stockStatus: StockStatus.IN_STOCK }
    // Apply stockStatus='out_of_stock' (explicit) -> simple.
    // Better three-way case: custom mini dataset where A+C!=0, B+C!=0, A+B+C=0.
    const triTargets: TargetView[] = [
      makeTarget({
        id: 'x1',
        groupId: 'grp-la-vip',
        regionCode: 'us-lax',
        routeTypes: [RouteType.CN2_GIA],
        stockStatus: StockStatus.IN_STOCK,
        customTags: [],
      }),
      makeTarget({
        id: 'x2',
        groupId: 'grp-hk',
        regionCode: 'us-lax',
        routeTypes: [RouteType.BGP_DIRECT],
        stockStatus: StockStatus.OUT_OF_STOCK,
        customTags: [],
      }),
    ];
    // Both groupId='grp-la-vip' (via x1) and stockStatus='out_of_stock' (via x2) are pairwise compatible with regionCode='us-lax',
    // yet regionCode='us-lax' + grp-la-vip + out_of_stock is empty!
    const prev: DashboardFilters = {
      ...INITIAL_FILTERS,
      groupId: 'grp-la-vip',
      stockStatus: StockStatus.OUT_OF_STOCK,
    };
    const next = applyFilterChange(prev, 'regionCode', 'us-lax', triTargets);
    expect(next.regionCode).toBe('us-lax');
    // Narrower 'groupId' is cleared first in Pass 2, preserving stockStatus='out_of_stock' and finding x2
    expect(next.groupId).toBe('');
    expect(next.stockStatus).toBe(StockStatus.OUT_OF_STOCK);
    expect(filterTargets(triTargets, next).map((t) => t.id)).toEqual(['x2']);
  });

  it('resolves mutual exclusion between quick=out_of_stock and stockStatus=in_stock in both directions', () => {
    let f = applyFilterChange(INITIAL_FILTERS, 'stockStatus', StockStatus.IN_STOCK, TARGETS);
    const facetsInStock = computeFilterFacets(TARGETS, GROUPS, f);
    // Out-of-stock quick count remains clickable even while stockStatus=in_stock
    expect(facetsInStock.quickCounts.out_of_stock).toBe(2);

    f = applyFilterChange(f, 'quick', 'out_of_stock', TARGETS);
    expect(f.quick).toBe('out_of_stock');
    expect(f.stockStatus).toBe('');
    expect(filterTargets(TARGETS, f).map((t) => t.id)).toEqual(['t-la-cn2-1', 't-hk-1']);

    const facetsOosQuick = computeFilterFacets(TARGETS, GROUPS, f);
    // Stock status dropdown still offers 有货 (2) so user can switch back directly
    expect(facetsOosQuick.stockStatuses.map((s) => [s.value, s.count])).toEqual([
      [StockStatus.IN_STOCK, 2],
      [StockStatus.OUT_OF_STOCK, 2],
    ]);

    f = applyFilterChange(f, 'stockStatus', StockStatus.IN_STOCK, TARGETS);
    expect(f.stockStatus).toBe(StockStatus.IN_STOCK);
    expect(f.quick).toBe('all');
    expect(filterTargets(TARGETS, f).map((t) => t.id)).toEqual(['t-la-vip-1', 't-de-1']);
  });

  it('preserves filters when new condition matches 0 globally, and preserves selected-0 option during unmatched search', () => {
    let f = applyFilterChange(INITIAL_FILTERS, 'regionCode', 'us-lax', TARGETS);
    // No target has alerts enabled globally -> watched=0, must NOT wipe regionCode='us-lax'
    f = applyFilterChange(f, 'quick', 'watched', TARGETS);
    expect(f.quick).toBe('watched');
    expect(f.regionCode).toBe('us-lax');
    expect(filterTargets(TARGETS, f)).toEqual([]);

    // Unmatched search keyword also keeps dropdowns intact AND keeps selected region option with count=0
    let fSearch = applyFilterChange(INITIAL_FILTERS, 'regionCode', 'us-lax', TARGETS);
    fSearch = applyFilterChange(fSearch, 'q', 'nonexistent-keyword', TARGETS);
    expect(fSearch.regionCode).toBe('us-lax');
    const facets = computeFilterFacets(TARGETS, GROUPS, fSearch);
    expect(facets.regions).toEqual([{ value: 'us-lax', label: '美国 · 洛杉矶', count: 0 }]);
  });

  it('updates chinaOptimized count dynamically and clears non-china-optimized region when toggled on', () => {
    const baseFacets = computeFilterFacets(TARGETS, GROUPS, INITIAL_FILTERS);
    expect(baseFacets.chinaOptimizedCount).toBe(3);

    let f = applyFilterChange(INITIAL_FILTERS, 'regionCode', 'de-fra', TARGETS);
    expect(computeFilterFacets(TARGETS, GROUPS, f).chinaOptimizedCount).toBe(0);

    // Toggling chinaOptimized=true clears de-fra so user immediately sees the 3 China-optimized plans
    f = applyFilterChange(f, 'chinaOptimized', true, TARGETS);
    expect(f.chinaOptimized).toBe(true);
    expect(f.regionCode).toBe('');
    expect(filterTargets(TARGETS, f)).toHaveLength(3);
  });
});
