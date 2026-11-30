import { afterEach, describe, expect, it, vi } from 'vitest';
import type { PromoCode, TargetView } from '../types/api';
import { PromoScopeType, RouteType, StockStatus } from '../types/enums';
import { copyTextToClipboard } from './clipboard';
import {
  computePriceDelta,
  formatBillingCycle,
  formatCents,
  formatRegionLabel,
  isTargetAllTimeLow,
} from './format';
import { getActivePromosForTarget, pickBestPromo } from './promos';
import { safeOpenExternalUrl, validateSafeHttpUrl } from './url';

function makeTarget(overrides: Partial<TargetView> = {}): TargetView {
  return {
    id: 'target-1',
    groupId: 'group-1',
    vendorSlug: 'cstserver',
    externalGid: '33',
    externalPid: '356',
    name: 'CVM EPYC LACN2 X2',
    specs: ['2 vCPU', '2G RAM'],
    enabled: true,
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: [RouteType.CN2_GIA],
    customTags: ['priority'],
    stockStatus: StockStatus.OUT_OF_STOCK,
    lastStockChangedAt: null,
    restockAlertEnabled: false,
    restockCooldownSecs: 1800,
    lastRestockAlertAt: null,
    lastFaultAlertAt: null,
    consecutiveFailures: 0,
    priceAmountCents: 798,
    priceCurrency: 'USD',
    billingCycle: 'monthly',
    priceDisplay: '$7.98 USD',
    previousPriceAmountCents: 998,
    lowestPriceAmountCents: 798,
    highestPriceAmountCents: 1198,
    priceAlertEnabled: true,
    targetPriceCents: 800,
    priceCooldownSecs: 1800,
    lastPriceAlertAt: null,
    orderUrl: 'https://cstserver.com/cart.php?a=add&pid=356&mode=console',
    customOrderUrl: null,
    storeUrl: 'https://cstserver.com/store.php?c=cloud',
    lastSeenAt: '2026-11-30T07:00:00Z',
    createdAt: '2026-11-30T00:00:00Z',
    updatedAt: '2026-11-30T07:00:00Z',
    isAllTimeLow: true,
    activePromos: [],
    ...overrides,
  };
}

describe('url guard', () => {
  it('accepts valid http/https URLs including path @', () => {
    expect(validateSafeHttpUrl('https://cstserver.com/cart.php?a=add&pid=356')).toEqual({
      valid: true,
      url: 'https://cstserver.com/cart.php?a=add&pid=356',
    });
    expect(validateSafeHttpUrl('http://example.com/path')).toEqual({
      valid: true,
      url: 'http://example.com/path',
    });
    expect(validateSafeHttpUrl('https://example.com/@profile').valid).toBe(true);
  });

  it('rejects XSS schemes, embedded credentials, control chars, and relative URLs', () => {
    const badUrls = [
      '',
      '   ',
      'javascript:alert(1)',
      'JAVASCRIPT:alert(document.cookie)',
      'data:text/html,<script>alert(1)</script>',
      'vbscript:msgbox(1)',
      'file:///etc/passwd',
      'ftp://example.com/file',
      'https://user:pass@example.com/cart',
      'https://@example.com/cart',
      'http:example.com/cart',
      '/cart.php?pid=1',
      '//evil.example/path',
      'https://example.com/\n',
    ];
    for (const bad of badUrls) {
      expect(validateSafeHttpUrl(bad).valid).toBe(false);
    }
  });

  it('safeOpenExternalUrl never calls window.open for unsafe URLs', () => {
    const opener = vi.fn();
    const blocked = safeOpenExternalUrl('javascript:alert(1)', opener as unknown as typeof window.open);
    expect(blocked.opened).toBe(false);
    expect(opener).not.toHaveBeenCalled();

    const ok = safeOpenExternalUrl(
      'https://cstserver.com/cart.php?a=add&pid=356',
      opener as unknown as typeof window.open,
    );
    expect(ok.opened).toBe(true);
    expect(opener).toHaveBeenCalledWith(
      'https://cstserver.com/cart.php?a=add&pid=356',
      '_blank',
      'noopener,noreferrer',
    );
  });

  it('safeOpenExternalUrl preserves window receiver on default 1-argument call (no Illegal invocation)', () => {
    const originalOpen = window.open;
    const calls: Array<{ url?: string | URL; target?: string; features?: string }> = [];
    const strictOpen = function (
      this: unknown,
      url?: string | URL,
      target?: string,
      features?: string,
    ): Window | null {
      if (this !== window) {
        throw new TypeError("Illegal invocation: 'open' called on an object that does not implement interface Window.");
      }
      calls.push({ url, target, features });
      return null;
    };

    Object.defineProperty(window, 'open', {
      configurable: true,
      writable: true,
      value: strictOpen,
    });

    try {
      const blocked = safeOpenExternalUrl('javascript:alert(1)');
      expect(blocked.opened).toBe(false);
      expect(calls).toHaveLength(0);

      const res = safeOpenExternalUrl('https://example.com/cart');
      expect(res).toEqual({ opened: true, url: 'https://example.com/cart' });
      expect(calls).toEqual([
        {
          url: 'https://example.com/cart',
          target: '_blank',
          features: 'noopener,noreferrer',
        },
      ]);
    } finally {
      Object.defineProperty(window, 'open', {
        configurable: true,
        writable: true,
        value: originalOpen,
      });
    }
  });
});

describe('clipboard utility', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('uses navigator.clipboard.writeText when available', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });

    const ok = await copyTextToClipboard('CST20OFF');
    expect(ok).toBe(true);
    expect(writeText).toHaveBeenCalledWith('CST20OFF');
  });

  it('falls back to document.execCommand("copy") when clipboard API fails in HTTP dev', async () => {
    const writeText = vi.fn().mockRejectedValue(new Error('NotAllowedError'));
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });
    const execCommandMock = vi.fn().mockReturnValue(true);
    Object.defineProperty(document, 'execCommand', {
      configurable: true,
      value: execCommandMock,
    });

    const ok = await copyTextToClipboard('HTTPFALLBACK');
    expect(ok).toBe(true);
    expect(execCommandMock).toHaveBeenCalledWith('copy');
  });
});

describe('3-tier promo aggregation and formatting', () => {
  it('prioritizes target > group > vendor and excludes disabled/expired promos', () => {
    const now = Date.parse('2026-11-30T10:00:00Z');
    const target = makeTarget();
    const promos: PromoCode[] = [
      {
        id: 'p-vendor',
        scopeType: PromoScopeType.VENDOR,
        vendorSlug: 'cstserver',
        groupId: null,
        targetId: null,
        code: 'VENDOR10',
        discountLabel: '9折',
        notes: null,
        expiresAt: '2026-12-31T00:00:00Z',
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
      {
        id: 'p-group',
        scopeType: PromoScopeType.GROUP,
        vendorSlug: null,
        groupId: 'group-1',
        targetId: null,
        code: 'GROUP20',
        discountLabel: '8折',
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
      {
        id: 'p-target',
        scopeType: PromoScopeType.TARGET,
        vendorSlug: null,
        groupId: null,
        targetId: 'target-1',
        code: 'TARGET30',
        discountLabel: '7折',
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
      {
        id: 'p-expired',
        scopeType: PromoScopeType.TARGET,
        vendorSlug: null,
        groupId: null,
        targetId: 'target-1',
        code: 'EXPIRED',
        discountLabel: '5折',
        notes: null,
        expiresAt: '2026-11-29T00:00:00Z',
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
      {
        id: 'p-disabled',
        scopeType: PromoScopeType.VENDOR,
        vendorSlug: 'cstserver',
        groupId: null,
        targetId: null,
        code: 'DISABLED',
        discountLabel: '6折',
        notes: null,
        expiresAt: null,
        enabled: false,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
    ];

    const active = getActivePromosForTarget(target, promos, now);
    expect(active.map((p) => p.code)).toEqual(['TARGET30', 'GROUP20', 'VENDOR10']);
    expect(pickBestPromo(target, promos, now)?.code).toBe('TARGET30');
  });

  it('ignores whitespace-only promo codes and deduplicates trimmed codes keeping highest-priority scope', () => {
    const now = Date.parse('2026-11-30T10:00:00Z');
    const target = makeTarget();
    const promos: PromoCode[] = [
      {
        id: 'p-blank',
        scopeType: PromoScopeType.TARGET,
        vendorSlug: null,
        groupId: null,
        targetId: 'target-1',
        code: '   \t  ',
        discountLabel: '无效空码',
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
      {
        id: 'p-vendor-dup',
        scopeType: PromoScopeType.VENDOR,
        vendorSlug: 'cstserver',
        groupId: null,
        targetId: null,
        code: 'SAVE20',
        discountLabel: '全站8折',
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
      {
        id: 'p-group-dup',
        scopeType: PromoScopeType.GROUP,
        vendorSlug: null,
        groupId: 'group-1',
        targetId: null,
        code: ' SAVE20 ',
        discountLabel: '分组8折',
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
      {
        id: 'p-target-dup',
        scopeType: PromoScopeType.TARGET,
        vendorSlug: null,
        groupId: null,
        targetId: 'target-1',
        code: '  SAVE20  ',
        discountLabel: '单品8折',
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
    ];

    const active = getActivePromosForTarget(target, promos, now);
    expect(active).toHaveLength(1);
    expect(active[0]).toMatchObject({
      id: 'p-target-dup',
      scopeType: PromoScopeType.TARGET,
      code: 'SAVE20',
      discountLabel: '单品8折',
    });
    expect(pickBestPromo(target, promos, now)?.id).toBe('p-target-dup');
  });

  it('computes price delta, billing cycle, and all-time-low correctly', () => {
    expect(formatCents(798, 'USD')).toBe('$7.98');
    expect(formatBillingCycle('monthly')).toBe('月付');
    expect(computePriceDelta(798, 998, 'USD')).toEqual({
      deltaCents: -200,
      direction: 'down',
      label: '-$2.00',
    });
    expect(computePriceDelta(1098, 998, 'USD')).toEqual({
      deltaCents: 100,
      direction: 'up',
      label: '+$1.00',
    });
    expect(
      isTargetAllTimeLow({
        isAllTimeLow: false,
        priceAmountCents: 798,
        lowestPriceAmountCents: 798,
      }),
    ).toBe(true);
  });

  it('formats region codes into human-readable Chinese country/region names', () => {
    expect(formatRegionLabel('de-fra')).toBe('德国 · 法兰克福');
    expect(formatRegionLabel('hk-hkg')).toBe('中国香港');
    expect(formatRegionLabel('hk')).toBe('中国香港');
    expect(formatRegionLabel('jp-tyo')).toBe('日本 · 东京');
    expect(formatRegionLabel('us-lax')).toBe('美国 · 洛杉矶');
    expect(formatRegionLabel('us')).toBe('美国');
    expect(formatRegionLabel('us-den')).toBe('美国 · DEN');
    expect(formatRegionLabel('  ')).toBe('未知地区');
    expect(formatRegionLabel('')).toBe('未知地区');
    expect(formatRegionLabel('custom-dc')).toBe('custom-dc');
  });
});
