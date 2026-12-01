import { describe, expect, it } from 'vitest';
import type { AggregatedPromo, PriceHistoryEntry } from '../types/api';
import { PromoDiscountType, PromoScopeType } from '../types/enums';
import {
  buildPriceChartModel,
  buildPriceChartOption,
  formatPriceCompositionTooltipHtml,
} from './priceChartOption';

const PROMO_RATE_4: AggregatedPromo = {
  id: 'pr-4',
  scopeType: PromoScopeType.VENDOR,
  code: 'CSTOU4',
  discountLabel: '4折',
  discountType: PromoDiscountType.RATE,
  discountValue: 4000,
  notes: null,
  expiresAt: null,
};

function makeEntry(id: number, cents: number, recordedAt: string): PriceHistoryEntry {
  return {
    id,
    targetId: 'tgt-356',
    priceAmountCents: cents,
    priceCurrency: 'USD',
    billingCycle: 'monthly',
    priceDisplay: `$${(cents / 100).toFixed(2)} USD`,
    recordedAt,
  };
}

describe('priceChartOption (Apache ECharts model & composition builder)', () => {
  it('extends single-point history to current time without markPoint clutter', () => {
    const nowMs = Date.parse('2026-12-01T10:00:00Z');
    const entries = [makeEntry(1, 798, '2026-11-30T11:26:29Z')];

    const model = buildPriceChartModel(entries, 'USD', 'all', PROMO_RATE_4, null, nowMs);
    expect(model).not.toBeNull();
    expect(model!.realPointCount).toBe(1);
    expect(model!.points).toHaveLength(2);
    expect(model!.points[1].isCurrentProjection).toBe(true);
    expect(model!.points[1].timeMs).toBe(nowMs);
    expect(model!.hasPriceVariance).toBe(false);
    expect(model!.minDiscountedCents).toBe(319);
    expect(model!.maxDiscountedCents).toBe(319);

    const opt = buildPriceChartOption(model!, 'USD', PROMO_RATE_4, null);
    const series = opt.series as Array<{ name?: string; markPoint?: unknown }>;
    expect(series).toHaveLength(2);
    expect(series[0].name).toBe('折后价 (4折)');
    expect(series[1].name).toBe('原价');
    expect(series[0].markPoint).toBeUndefined();
    expect(opt.dataZoom).toBeUndefined();
  });

  it('carries forward pre-cutoff price for 7d/30d ranges and adds markPoint/markLine/dataZoom when applicable', () => {
    const nowMs = Date.parse('2026-12-01T10:00:00Z');
    const entries: PriceHistoryEntry[] = [
      makeEntry(1, 1198, '2026-10-01T00:00:00Z'),
      makeEntry(2, 798, '2026-11-10T00:00:00Z'),
    ];

    const model7d = buildPriceChartModel(entries, 'USD', '7d', PROMO_RATE_4, 800, nowMs);
    expect(model7d).not.toBeNull();
    expect(model7d!.points[0].isCarryIn).toBe(true);
    expect(model7d!.points[0].originalCents).toBe(798);
    expect(model7d!.points[model7d!.points.length - 1].isCurrentProjection).toBe(true);

    // Full history with variance enables markPoint min/max + markLine threshold
    const modelAll = buildPriceChartModel(entries, 'USD', 'all', PROMO_RATE_4, 800, nowMs);
    expect(modelAll!.hasPriceVariance).toBe(true);
    const optAll = buildPriceChartOption(modelAll!, 'USD', PROMO_RATE_4, 800);
    const seriesAll = optAll.series as Array<{ markPoint?: unknown; markLine?: unknown }>;
    expect(seriesAll[0].markPoint).toBeDefined();
    expect(seriesAll[0].markLine).toBeDefined();

    // > 15 records auto-enables dataZoom
    const manyEntries = Array.from({ length: 16 }, (_, idx) =>
      makeEntry(idx + 1, 798 + idx * 10, `2026-11-${String(idx + 1).padStart(2, '0')}T00:00:00Z`),
    );
    const modelZoom = buildPriceChartModel(manyEntries, 'USD', 'all', PROMO_RATE_4, null, nowMs);
    expect(modelZoom!.enableZoom).toBe(true);
    const optZoom = buildPriceChartOption(modelZoom!, 'USD', PROMO_RATE_4, null);
    expect(Array.isArray(optZoom.dataZoom)).toBe(true);
  });

  it('formats XSS-safe price composition tooltip with original, promo savings, and discounted price', () => {
    const xssPromo: AggregatedPromo = {
      ...PROMO_RATE_4,
      code: 'CST<script>alert(1)</script>',
    };
    const model = buildPriceChartModel(
      [makeEntry(1, 798, '2026-11-30T11:26:29Z')],
      'USD',
      'all',
      xssPromo,
      800,
      Date.parse('2026-12-01T10:00:00Z'),
    );
    const html = formatPriceCompositionTooltipHtml(
      model!.points[1],
      'USD',
      xssPromo,
      model!.discountBadge,
      800,
    );
    expect(html).toContain('原价');
    expect(html).toContain('$7.98 USD');
    expect(html).toContain('4折');
    expect(html).toContain('省 $4.79');
    expect(html).toContain('折后价');
    expect(html).toContain('$3.19 USD');
    expect(html).toContain('目标告警阈值');
    expect(html).toContain('$8.00 USD');
    expect(html).not.toContain('<script>');
    expect(html).toContain('&lt;script&gt;alert(1)&lt;/script&gt;');
  });
});
