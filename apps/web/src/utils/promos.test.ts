import { describe, expect, it } from 'vitest';
import type { PromoCode, TargetView } from '../types/api';
import { PromoDiscountType, PromoScopeType, RouteType, StockStatus } from '../types/enums';
import {
  computeDiscountedPriceCents,
  formatPromoDiscountBadge,
  pickBestPromo,
  resolveTargetPricing,
} from './promos';

const BASE_TARGET: TargetView = {
  id: 'tgt-154',
  groupId: 'grp-13',
  vendorSlug: 'cstserver',
  externalGid: '13',
  externalPid: '154',
  name: '1H HK KVM CLOUD',
  specs: ['1 Cpu', '1GB DDR4 RAM'],
  enabled: true,
  regionCode: 'hk-hkg',
  chinaOptimized: true,
  routeTypes: [RouteType.CHINA_PREMIUM],
  customTags: [],
  stockStatus: StockStatus.OUT_OF_STOCK,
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
  previousPriceAmountCents: 598,
  lowestPriceAmountCents: 498,
  highestPriceAmountCents: 698,
  priceAlertEnabled: false,
  targetPriceCents: null,
  priceCooldownSecs: 1800,
  lastPriceAlertAt: null,
  orderUrl: 'https://cstserver.com/cart.php?pid=154',
  customOrderUrl: null,
  storeUrl: 'https://cstserver.com/store.php?c=cloud',
  lastSeenAt: null,
  createdAt: '2026-12-01T00:00:00Z',
  updatedAt: '2026-12-01T00:00:00Z',
  isAllTimeLow: true,
  activePromos: [],
};

function makePromo(overrides: Partial<PromoCode> & { id: string; code: string }): PromoCode {
  return {
    scopeType: PromoScopeType.VENDOR,
    vendorSlug: 'cstserver',
    groupId: null,
    targetId: null,
    discountLabel: '优惠码',
    discountType: null,
    discountValue: null,
    notes: null,
    expiresAt: null,
    enabled: true,
    createdAt: '2026-12-01T00:00:00Z',
    updatedAt: '2026-12-01T00:00:00Z',
    ...overrides,
  };
}

describe('promo discount math & lowest-price resolution', () => {
  it('computes integer rate and fixed_amount discounts with zero floor', () => {
    expect(computeDiscountedPriceCents(498, PromoDiscountType.RATE, 4000)).toBe(199);
    expect(computeDiscountedPriceCents(798, PromoDiscountType.RATE, 8500)).toBe(678);
    expect(computeDiscountedPriceCents(498, PromoDiscountType.FIXED_AMOUNT, 200)).toBe(298);
    expect(computeDiscountedPriceCents(150, PromoDiscountType.FIXED_AMOUNT, 500)).toBe(0);
    expect(computeDiscountedPriceCents(498, null, null)).toBeNull();
    expect(computeDiscountedPriceCents(null, PromoDiscountType.RATE, 4000)).toBeNull();
    expect(computeDiscountedPriceCents(498, PromoDiscountType.RATE, 10_000)).toBeNull();
    expect(computeDiscountedPriceCents(498, PromoDiscountType.FIXED_AMOUNT, 0)).toBeNull();
  });

  it('formats concise discount badges for rate and fixed_amount', () => {
    expect(formatPromoDiscountBadge(PromoDiscountType.RATE, 4000)).toBe('4折');
    expect(formatPromoDiscountBadge(PromoDiscountType.RATE, 8500)).toBe('8.5折');
    expect(formatPromoDiscountBadge(PromoDiscountType.RATE, 7250)).toBe('7.25折');
    expect(formatPromoDiscountBadge(PromoDiscountType.FIXED_AMOUNT, 200, 'USD')).toBe('立减 $2.00');
    expect(formatPromoDiscountBadge(null, null)).toBeNull();
  });

  it('picks the single promo producing the lowest discounted price across all scopes and computes discounted min/max', () => {
    const promos: PromoCode[] = [
      // Target-level 7折 -> $3.49
      makePromo({
        id: 'p-target',
        scopeType: PromoScopeType.TARGET,
        vendorSlug: null,
        targetId: 'tgt-154',
        code: 'TGT70',
        discountLabel: '7折',
        discountType: PromoDiscountType.RATE,
        discountValue: 7000,
      }),
      // Group-level 立减 $2.00 -> $2.98
      makePromo({
        id: 'p-group',
        scopeType: PromoScopeType.GROUP,
        vendorSlug: null,
        groupId: 'grp-13',
        code: 'GRP2OFF',
        discountLabel: '立减 $2.00',
        discountType: PromoDiscountType.FIXED_AMOUNT,
        discountValue: 200,
      }),
      // Vendor-level 4折 -> $1.99 (CHEAPEST!)
      makePromo({
        id: 'p-vendor',
        scopeType: PromoScopeType.VENDOR,
        vendorSlug: 'cstserver',
        code: 'CSTOU4',
        discountLabel: '4折优惠码',
        discountType: PromoDiscountType.RATE,
        discountValue: 4000,
      }),
    ];

    const pricing = resolveTargetPricing(BASE_TARGET, promos);
    expect(pricing.originalCents).toBe(498);
    expect(pricing.discountedCents).toBe(199);
    expect(pricing.savingsCents).toBe(299);
    expect(pricing.lowestOriginalCents).toBe(498);
    expect(pricing.lowestDiscountedCents).toBe(199);
    expect(pricing.highestOriginalCents).toBe(698);
    expect(pricing.highestDiscountedCents).toBe(279);
    expect(pricing.discountBadge).toBe('4折');
    expect(pricing.bestPromo?.code).toBe('CSTOU4');
    expect(pickBestPromo(BASE_TARGET, promos)?.code).toBe('CSTOU4');
  });

  it('falls back to scope priority (target > group > vendor) when promos have no numeric discount', () => {
    const textOnlyPromos: PromoCode[] = [
      makePromo({
        id: 'p-v',
        scopeType: PromoScopeType.VENDOR,
        vendorSlug: 'cstserver',
        code: 'FALLBACK_V',
        discountLabel: '全站优惠',
      }),
      makePromo({
        id: 'p-t',
        scopeType: PromoScopeType.TARGET,
        vendorSlug: null,
        targetId: 'tgt-154',
        code: 'EXACT_T',
        discountLabel: '单品优惠',
      }),
    ];
    const pricing = resolveTargetPricing(BASE_TARGET, textOnlyPromos);
    expect(pricing.discountedCents).toBeNull();
    expect(pricing.lowestDiscountedCents).toBeNull();
    expect(pricing.bestNumericPromo).toBeNull();
    expect(pricing.bestPromo?.code).toBe('EXACT_T');
  });
});
