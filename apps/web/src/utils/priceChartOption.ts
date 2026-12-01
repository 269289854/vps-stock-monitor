import type { LineSeriesOption } from 'echarts/charts';
import type {
  DataZoomComponentOption,
  GridComponentOption,
  LegendComponentOption,
  MarkLineComponentOption,
  MarkPointComponentOption,
  TooltipComponentOption,
} from 'echarts/components';
import type { ComposeOption } from 'echarts/core';
import type { AggregatedPromo, PriceHistoryEntry } from '../types/api';
import { formatCents, formatTimestamp } from './format';
import { computeDiscountedPriceCents, formatPromoDiscountBadge } from './promos';

export type PriceChartOption = ComposeOption<
  | LineSeriesOption
  | GridComponentOption
  | TooltipComponentOption
  | LegendComponentOption
  | MarkLineComponentOption
  | MarkPointComponentOption
  | DataZoomComponentOption
>;

export type PriceChartRange = 'all' | '7d' | '30d';

export interface PriceChartPoint {
  timeMs: number;
  recordedAt: string;
  originalCents: number;
  discountedCents: number;
  billingCycle: string;
  isCarryIn: boolean;
  isCurrentProjection: boolean;
}

export interface PriceChartModel {
  points: PriceChartPoint[];
  realPointCount: number;
  hasNumericDiscount: boolean;
  discountBadge: string | null;
  minOriginalCents: number;
  maxOriginalCents: number;
  minDiscountedCents: number;
  maxDiscountedCents: number;
  hasPriceVariance: boolean;
  yMinCents: number;
  yMaxCents: number;
  enableZoom: boolean;
}

const DAY_MS = 86_400_000;
const PROJECTION_GAP_MS = 60_000;

export function escapeHtml(raw: string): string {
  return raw
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function formatAxisTimeLabel(timeMs: number): string {
  const d = new Date(timeMs);
  if (!Number.isFinite(d.getTime())) {
    return '';
  }
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${pad(d.getMonth() + 1)}/${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function buildPriceChartModel(
  entries: readonly PriceHistoryEntry[],
  currency: string,
  range: PriceChartRange,
  activePromo?: AggregatedPromo | null,
  targetPriceCents?: number | null,
  nowMs: number = Date.now(),
): PriceChartModel | null {
  const parsedEntries = entries
    .map((entry) => ({
      entry,
      timeMs: Date.parse(entry.recordedAt),
    }))
    .filter((item) => Number.isFinite(item.timeMs))
    .sort((a, b) => a.timeMs - b.timeMs);

  if (parsedEntries.length === 0) {
    return null;
  }

  const discountBadge = activePromo
    ? formatPromoDiscountBadge(activePromo.discountType, activePromo.discountValue, currency)
    : null;
  const hasNumericDiscount = Boolean(
    activePromo &&
      discountBadge &&
      computeDiscountedPriceCents(10_000, activePromo.discountType, activePromo.discountValue) !==
        null,
  );

  const toChartPoint = (
    entry: PriceHistoryEntry,
    timeMs: number,
    flags: { isCarryIn: boolean; isCurrentProjection: boolean },
  ): PriceChartPoint => {
    const originalCents = entry.priceAmountCents;
    const discountedCents =
      hasNumericDiscount && activePromo
        ? (computeDiscountedPriceCents(
            originalCents,
            activePromo.discountType,
            activePromo.discountValue,
          ) ?? originalCents)
        : originalCents;

    return {
      timeMs,
      recordedAt: entry.recordedAt,
      originalCents,
      discountedCents,
      billingCycle: entry.billingCycle,
      isCarryIn: flags.isCarryIn,
      isCurrentProjection: flags.isCurrentProjection,
    };
  };

  let points: PriceChartPoint[];
  if (range === 'all') {
    points = parsedEntries.map((item) =>
      toChartPoint(item.entry, item.timeMs, { isCarryIn: false, isCurrentProjection: false }),
    );
  } else {
    const days = range === '7d' ? 7 : 30;
    const cutoffMs = nowMs - days * DAY_MS;
    const beforeCutoff = parsedEntries.filter((item) => item.timeMs < cutoffMs);
    const inRange = parsedEntries.filter((item) => item.timeMs >= cutoffMs);

    points = [];
    if (beforeCutoff.length > 0) {
      const carry = beforeCutoff[beforeCutoff.length - 1];
      points.push(
        toChartPoint(carry.entry, cutoffMs, { isCarryIn: true, isCurrentProjection: false }),
      );
    }
    for (const item of inRange) {
      points.push(
        toChartPoint(item.entry, item.timeMs, { isCarryIn: false, isCurrentProjection: false }),
      );
    }
  }

  if (points.length === 0) {
    return null;
  }

  const realPointCount = points.filter((p) => !p.isCarryIn && !p.isCurrentProjection).length;

  // Project the latest price horizontally to "当前" when single-point or older than 1 minute
  const last = points[points.length - 1];
  if (points.length === 1 || last.timeMs < nowMs - PROJECTION_GAP_MS) {
    const endMs = Math.max(nowMs, last.timeMs + PROJECTION_GAP_MS);
    points.push({
      ...last,
      timeMs: endMs,
      isCarryIn: false,
      isCurrentProjection: true,
    });
  }

  const originalPrices = points.map((p) => p.originalCents);
  const discountedPrices = points.map((p) => p.discountedCents);

  const minOriginalCents = Math.min(...originalPrices);
  const maxOriginalCents = Math.max(...originalPrices);
  const minDiscountedCents = Math.min(...discountedPrices);
  const maxDiscountedCents = Math.max(...discountedPrices);
  const hasPriceVariance = maxDiscountedCents > minDiscountedCents;

  const domainCandidates = [...discountedPrices];
  if (hasNumericDiscount) {
    domainCandidates.push(...originalPrices);
  }
  if (typeof targetPriceCents === 'number' && Number.isFinite(targetPriceCents)) {
    domainCandidates.push(targetPriceCents);
  }

  const rawMin = Math.min(...domainCandidates);
  const rawMax = Math.max(...domainCandidates);
  const span = rawMax - rawMin;
  const pad =
    span === 0 ? Math.max(50, Math.round(rawMax * 0.15)) : Math.max(25, Math.round(span * 0.16));
  const yMinCents = Math.max(0, rawMin - pad);
  const yMaxCents = rawMax + pad;

  return {
    points,
    realPointCount,
    hasNumericDiscount,
    discountBadge,
    minOriginalCents,
    maxOriginalCents,
    minDiscountedCents,
    maxDiscountedCents,
    hasPriceVariance,
    yMinCents,
    yMaxCents,
    enableZoom: entries.length > 15,
  };
}

export function formatPriceCompositionTooltipHtml(
  point: PriceChartPoint,
  currency: string,
  activePromo?: AggregatedPromo | null,
  discountBadge?: string | null,
  targetPriceCents?: number | null,
): string {
  const timeTitle = point.isCurrentProjection
    ? `当前（延续自 ${formatTimestamp(point.recordedAt)}）`
    : point.isCarryIn
      ? `${formatTimestamp(new Date(point.timeMs).toISOString())}（延续自 ${formatTimestamp(point.recordedAt)}）`
      : formatTimestamp(point.recordedAt);

  const safeTitle = escapeHtml(timeTitle);
  const origText = escapeHtml(formatCents(point.originalCents, currency, true));

  const lines: string[] = [
    `<div style="font-size:11px;color:#94a3b8;margin-bottom:6px;border-bottom:1px solid #1e293b;padding-bottom:4px;">${safeTitle}</div>`,
  ];

  if (activePromo && discountBadge && point.discountedCents <= point.originalCents) {
    const savings = Math.max(0, point.originalCents - point.discountedCents);
    const discText = escapeHtml(formatCents(point.discountedCents, currency, true));
    const savingsText = escapeHtml(formatCents(savings, currency));
    const safeBadge = escapeHtml(discountBadge);
    const safeCode = escapeHtml(activePromo.code);

    lines.push(
      `<div style="display:flex;justify-content:space-between;gap:16px;font-size:12px;line-height:1.6;">` +
        `<span style="color:#94a3b8;">原价</span>` +
        `<span style="color:#cbd5e1;font-family:monospace;">${origText}</span>` +
        `</div>`,
      `<div style="display:flex;justify-content:space-between;gap:16px;font-size:12px;line-height:1.6;">` +
        `<span style="color:#fbbf24;">生效优惠</span>` +
        `<span style="color:#fcd34d;">${safeBadge} (${safeCode}) · 省 ${savingsText}</span>` +
        `</div>`,
      `<div style="display:flex;justify-content:space-between;gap:16px;font-size:12px;line-height:1.6;margin-top:2px;">` +
        `<span style="color:#34d399;font-weight:600;">折后价</span>` +
        `<span style="color:#34d399;font-weight:700;font-family:monospace;">${discText}</span>` +
        `</div>`,
    );
  } else {
    lines.push(
      `<div style="display:flex;justify-content:space-between;gap:16px;font-size:12px;line-height:1.6;">` +
        `<span style="color:#94a3b8;">价格</span>` +
        `<span style="color:#34d399;font-weight:700;font-family:monospace;">${origText}</span>` +
        `</div>`,
    );
  }

  if (typeof targetPriceCents === 'number' && Number.isFinite(targetPriceCents)) {
    const targetText = escapeHtml(formatCents(targetPriceCents, currency, true));
    lines.push(
      `<div style="display:flex;justify-content:space-between;gap:16px;font-size:11px;line-height:1.5;margin-top:4px;border-top:1px dashed #1e293b;padding-top:4px;">` +
        `<span style="color:#38bdf8;">目标告警阈值</span>` +
        `<span style="color:#7dd3fc;font-family:monospace;">${targetText}</span>` +
        `</div>`,
    );
  }

  return `<div style="min-width:210px;">${lines.join('')}</div>`;
}

export function buildPriceChartOption(
  model: PriceChartModel,
  currency: string,
  activePromo?: AggregatedPromo | null,
  targetPriceCents?: number | null,
): PriceChartOption {
  const primarySeriesName =
    model.hasNumericDiscount && model.discountBadge
      ? `折后价 (${model.discountBadge})`
      : '价格';

  const markLine: MarkLineComponentOption | undefined =
    typeof targetPriceCents === 'number' && Number.isFinite(targetPriceCents)
      ? {
          symbol: 'none',
          silent: true,
          lineStyle: {
            color: '#38bdf8',
            type: 'dashed',
            width: 1.5,
          },
          label: {
            position: 'insideEndTop',
            color: '#38bdf8',
            fontSize: 10,
            formatter: `目标价 ${formatCents(targetPriceCents, currency)}`,
          },
          data: [{ yAxis: targetPriceCents }],
        }
      : undefined;

  const markPoint: MarkPointComponentOption | undefined = model.hasPriceVariance
    ? {
        symbolSize: 42,
        label: {
          color: '#020617',
          fontSize: 10,
          fontWeight: 700,
          formatter: (param) => (param.name === '最低' ? '低' : '高'),
        },
        data: [
          {
            type: 'min',
            name: '最低',
            itemStyle: { color: '#34d399' },
          },
          {
            type: 'max',
            name: '最高',
            itemStyle: { color: '#fb7185' },
          },
        ],
      }
    : undefined;

  const primarySeries: LineSeriesOption = {
    name: primarySeriesName,
    type: 'line',
    step: 'end',
    smooth: false,
    showSymbol: true,
    symbol: 'circle',
    symbolSize: 6,
    itemStyle: {
      color: '#10b981',
      borderColor: '#020617',
      borderWidth: 1.5,
    },
    lineStyle: {
      color: '#10b981',
      width: 2.5,
    },
    areaStyle: {
      color: {
        type: 'linear',
        x: 0,
        y: 0,
        x2: 0,
        y2: 1,
        colorStops: [
          { offset: 0, color: 'rgba(16, 185, 129, 0.24)' },
          { offset: 1, color: 'rgba(16, 185, 129, 0.02)' },
        ],
      },
    },
    emphasis: {
      scale: 1.4,
    },
    data: model.points.map((p) => [p.timeMs, p.discountedCents]),
    markPoint,
    markLine,
  };

  const series: LineSeriesOption[] = [primarySeries];

  if (model.hasNumericDiscount) {
    series.push({
      name: '原价',
      type: 'line',
      step: 'end',
      smooth: false,
      showSymbol: true,
      symbol: 'emptyCircle',
      symbolSize: 5,
      itemStyle: {
        color: '#94a3b8',
      },
      lineStyle: {
        color: '#94a3b8',
        width: 1.75,
        type: 'dashed',
      },
      emphasis: {
        scale: 1.35,
      },
      data: model.points.map((p) => [p.timeMs, p.originalCents]),
    });
  }

  const startMs = model.points[0]?.timeMs;
  const endMs = model.points[model.points.length - 1]?.timeMs;

  return {
    animationDuration: 280,
    backgroundColor: 'transparent',
    tooltip: {
      trigger: 'axis',
      triggerOn: 'mousemove|click|mousewheel',
      confine: true,
      backgroundColor: 'rgba(15, 23, 42, 0.96)',
      borderColor: '#334155',
      borderWidth: 1,
      padding: [10, 12],
      textStyle: {
        color: '#e2e8f0',
        fontSize: 12,
      },
      axisPointer: {
        type: 'line',
        snap: true,
        lineStyle: {
          color: '#34d399',
          width: 1,
          type: 'dashed',
        },
      },
      formatter: (params) => {
        const list = Array.isArray(params) ? params : [params];
        const first = list[0];
        const idx = typeof first?.dataIndex === 'number' ? first.dataIndex : -1;
        const point = idx >= 0 && idx < model.points.length ? model.points[idx] : null;
        if (!point) {
          return '';
        }
        return formatPriceCompositionTooltipHtml(
          point,
          currency,
          activePromo,
          model.discountBadge,
          targetPriceCents,
        );
      },
    },
    legend: {
      top: 0,
      left: 0,
      itemWidth: 16,
      itemHeight: 8,
      textStyle: {
        color: '#cbd5e1',
        fontSize: 11,
      },
      inactiveColor: '#475569',
      data: model.hasNumericDiscount ? [primarySeriesName, '原价'] : [primarySeriesName],
    },
    grid: {
      left: 60,
      right: 20,
      top: 34,
      bottom: model.enableZoom ? 58 : 30,
    },
    xAxis: {
      type: 'time',
      min: startMs,
      max: endMs,
      axisLine: {
        lineStyle: { color: '#334155' },
      },
      axisTick: {
        lineStyle: { color: '#334155' },
      },
      axisLabel: {
        color: '#94a3b8',
        fontSize: 10,
        hideOverlap: true,
        formatter: (value: number) => formatAxisTimeLabel(value),
      },
      splitLine: {
        show: false,
      },
    },
    yAxis: {
      type: 'value',
      min: model.yMinCents,
      max: model.yMaxCents,
      splitNumber: 4,
      splitLine: {
        lineStyle: {
          color: '#1e293b',
          type: 'dashed',
        },
      },
      axisLabel: {
        color: '#94a3b8',
        fontSize: 10,
        formatter: (value: number) => formatCents(Math.round(value), currency),
      },
    },
    series,
    ...(model.enableZoom
      ? {
          dataZoom: [
            {
              type: 'inside',
              filterMode: 'none',
            },
            {
              type: 'slider',
              height: 18,
              bottom: 8,
              borderColor: '#334155',
              backgroundColor: '#0f172a',
              fillerColor: 'rgba(16, 185, 129, 0.2)',
              handleStyle: { color: '#34d399' },
              textStyle: { color: '#94a3b8', fontSize: 10 },
            },
          ],
        }
      : {}),
  };
}
