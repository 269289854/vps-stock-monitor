import { useMemo, useState } from 'react';
import type { AggregatedPromo, PriceHistoryEntry } from '../types/api';
import { formatCents, formatTimestamp } from '../utils/format';
import { computeDiscountedPriceCents, formatPromoDiscountBadge } from '../utils/promos';

export interface PriceStepChartSvgProps {
  entries: readonly PriceHistoryEntry[];
  currency: string;
  targetPriceCents?: number | null;
  activePromo?: AggregatedPromo | null;
}

interface ChartPoint {
  entry: PriceHistoryEntry;
  x: number;
  y: number;
  originalY: number;
  originalCents: number;
  discountedCents: number;
  timeMs: number;
}

const VIEW_WIDTH = 640;
const VIEW_HEIGHT = 240;
const PAD_LEFT = 56;
const PAD_RIGHT = 24;
const PAD_TOP = 24;
const PAD_BOTTOM = 36;

export function buildStepPath(points: readonly { x: number; y: number }[]): string {
  if (points.length === 0) {
    return '';
  }
  if (points.length === 1) {
    const p = points[0];
    return `M ${p.x} ${p.y} H ${VIEW_WIDTH - PAD_RIGHT}`;
  }
  const segments: string[] = [`M ${points[0].x.toFixed(2)} ${points[0].y.toFixed(2)}`];
  for (let i = 1; i < points.length; i += 1) {
    const prev = points[i - 1];
    const curr = points[i];
    segments.push(`H ${curr.x.toFixed(2)}`);
    if (curr.y !== prev.y) {
      segments.push(`V ${curr.y.toFixed(2)}`);
    }
  }
  return segments.join(' ');
}

export function PriceStepChartSvg({
  entries,
  currency,
  targetPriceCents,
  activePromo,
}: PriceStepChartSvgProps) {
  const [activeIndex, setActiveIndex] = useState<number | null>(null);

  const sorted = useMemo(
    () =>
      [...entries].sort(
        (a, b) => Date.parse(a.recordedAt) - Date.parse(b.recordedAt),
      ),
    [entries],
  );

  const discountBadge = useMemo(
    () =>
      activePromo
        ? formatPromoDiscountBadge(activePromo.discountType, activePromo.discountValue, currency)
        : null,
    [activePromo, currency],
  );

  const hasNumericDiscount = Boolean(
    activePromo &&
      discountBadge &&
      computeDiscountedPriceCents(10_000, activePromo.discountType, activePromo.discountValue) !==
        null,
  );

  const chartData = useMemo(() => {
    if (sorted.length === 0) {
      return null;
    }

    const originalPrices = sorted.map((e) => e.priceAmountCents);
    const discountedPrices = sorted.map((e) => {
      if (hasNumericDiscount && activePromo) {
        return (
          computeDiscountedPriceCents(
            e.priceAmountCents,
            activePromo.discountType,
            activePromo.discountValue,
          ) ?? e.priceAmountCents
        );
      }
      return e.priceAmountCents;
    });

    const minPrice = Math.min(...discountedPrices);
    const maxPrice = Math.max(...discountedPrices);
    const minOriginalPrice = Math.min(...originalPrices);
    const maxOriginalPrice = Math.max(...originalPrices);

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
    const domainMin = span === 0 ? Math.max(0, rawMin - 100) : Math.max(0, rawMin - span * 0.12);
    const domainMax = span === 0 ? rawMax + 100 : rawMax + span * 0.12;
    const effectiveSpan = Math.max(1, domainMax - domainMin);

    const times = sorted.map((e) => Date.parse(e.recordedAt));
    const minTime = Math.min(...times);
    const maxTime = Math.max(...times);
    const timeSpan = maxTime - minTime;

    const plotW = VIEW_WIDTH - PAD_LEFT - PAD_RIGHT;
    const plotH = VIEW_HEIGHT - PAD_TOP - PAD_BOTTOM;

    const toY = (cents: number): number =>
      PAD_TOP + plotH - ((cents - domainMin) / effectiveSpan) * plotH;

    const points: ChartPoint[] = sorted.map((entry, idx) => {
      const timeMs = times[idx];
      const ratio =
        timeSpan > 0
          ? (timeMs - minTime) / timeSpan
          : sorted.length === 1
            ? 0
            : idx / (sorted.length - 1);
      const originalCents = originalPrices[idx];
      const discountedCents = discountedPrices[idx];
      return {
        entry,
        x: PAD_LEFT + ratio * plotW,
        y: toY(discountedCents),
        originalY: toY(originalCents),
        originalCents,
        discountedCents,
        timeMs,
      };
    });

    const minPointIndex = points.findIndex((p) => p.discountedCents === minPrice);
    const maxPointIndex = points.findIndex((p) => p.discountedCents === maxPrice);
    const targetY =
      typeof targetPriceCents === 'number' && Number.isFinite(targetPriceCents)
        ? toY(targetPriceCents)
        : null;

    return {
      points,
      minPrice,
      maxPrice,
      minOriginalPrice,
      maxOriginalPrice,
      domainMin,
      domainMax,
      minPointIndex,
      maxPointIndex,
      targetY,
      stepPath: buildStepPath(points),
      originalStepPath: hasNumericDiscount
        ? buildStepPath(points.map((p) => ({ x: p.x, y: p.originalY })))
        : null,
    };
  }, [sorted, targetPriceCents, hasNumericDiscount, activePromo]);

  if (!chartData) {
    return (
      <div className="flex h-48 items-center justify-center rounded-xl border border-slate-800 bg-slate-950/60 text-xs text-slate-400">
        暂无价格走势记录
      </div>
    );
  }

  const activePoint =
    activeIndex !== null && chartData.points[activeIndex] ? chartData.points[activeIndex] : null;
  const baselineY = VIEW_HEIGHT - PAD_BOTTOM;

  return (
    <div className="space-y-2 rounded-xl border border-slate-800 bg-slate-950/70 p-3">
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <div className="flex flex-wrap items-center gap-3 text-slate-400">
          {hasNumericDiscount && discountBadge && activePromo ? (
            <>
              <span className="inline-flex items-center gap-1.5 text-emerald-300">
                <span className="inline-block h-0.5 w-3.5 bg-emerald-400" />
                折后价 ({discountBadge} · {activePromo.code})
              </span>
              <span className="inline-flex items-center gap-1.5 text-slate-400">
                <span className="inline-block h-0 w-3.5 border-t border-dashed border-slate-400" />
                原价
              </span>
              <span>
                折后最低:{' '}
                <strong className="text-emerald-300">
                  {formatCents(chartData.minPrice, currency)}
                </strong>
                <span className="text-slate-500">
                  {' '}
                  (原 {formatCents(chartData.minOriginalPrice, currency)})
                </span>
              </span>
              <span>
                折后最高:{' '}
                <strong className="text-rose-300">
                  {formatCents(chartData.maxPrice, currency)}
                </strong>
              </span>
            </>
          ) : (
            <>
              <span>
                区间最低:{' '}
                <strong className="text-emerald-300">
                  {formatCents(chartData.minPrice, currency)}
                </strong>
              </span>
              <span>
                区间最高:{' '}
                <strong className="text-rose-300">
                  {formatCents(chartData.maxPrice, currency)}
                </strong>
              </span>
            </>
          )}
          {typeof targetPriceCents === 'number' ? (
            <span>
              目标阈值:{' '}
              <strong className="text-sky-300">
                {formatCents(targetPriceCents, currency)}
              </strong>
            </span>
          ) : null}
        </div>
        {activePoint ? (
          <div
            data-testid="chart-hover-tooltip"
            className="rounded-md border border-emerald-500/40 bg-slate-900 px-2 py-0.5 text-[11px] text-slate-200"
          >
            {hasNumericDiscount && activePromo && discountBadge ? (
              <>
                原价 {formatCents(activePoint.originalCents, currency)} · {discountBadge} (
                {activePromo.code}) →{' '}
                <strong className="text-emerald-300">
                  折后 {formatCents(activePoint.discountedCents, currency)}
                </strong>{' '}
                (省{' '}
                {formatCents(
                  Math.max(0, activePoint.originalCents - activePoint.discountedCents),
                  currency,
                )}
                ) · {formatTimestamp(activePoint.entry.recordedAt)}
              </>
            ) : (
              <>
                {activePoint.entry.priceDisplay} · {formatTimestamp(activePoint.entry.recordedAt)}
              </>
            )}
          </div>
        ) : (
          <span className="text-[11px] text-slate-500">悬停或聚焦节点查看价格组成</span>
        )}
      </div>

      <svg
        role="img"
        aria-label="价格阶梯走势图"
        viewBox={`0 0 ${VIEW_WIDTH} ${VIEW_HEIGHT}`}
        className="h-52 w-full overflow-visible select-none"
      >
        {/* Horizontal Grid */}
        {[0, 0.5, 1].map((tick) => {
          const y = PAD_TOP + tick * (VIEW_HEIGHT - PAD_TOP - PAD_BOTTOM);
          const tickVal = Math.round(
            chartData.domainMax - tick * (chartData.domainMax - chartData.domainMin),
          );
          return (
            <g key={tick}>
              <line
                x1={PAD_LEFT}
                y1={y}
                x2={VIEW_WIDTH - PAD_RIGHT}
                y2={y}
                stroke="#1e293b"
                strokeDasharray="3 3"
              />
              <text
                x={PAD_LEFT - 8}
                y={y + 4}
                textAnchor="end"
                className="fill-slate-500 text-[10px]"
              >
                {formatCents(tickVal, currency)}
              </text>
            </g>
          );
        })}

        {/* Target price reference line */}
        {chartData.targetY !== null ? (
          <g>
            <line
              data-testid="target-price-ref-line"
              x1={PAD_LEFT}
              y1={chartData.targetY}
              x2={VIEW_WIDTH - PAD_RIGHT}
              y2={chartData.targetY}
              stroke="#38bdf8"
              strokeWidth="1.5"
              strokeDasharray="5 4"
            />
            <text
              x={VIEW_WIDTH - PAD_RIGHT}
              y={chartData.targetY - 5}
              textAnchor="end"
              className="fill-sky-400 text-[10px]"
            >
              目标价 {formatCents(targetPriceCents, currency)}
            </text>
          </g>
        ) : null}

        {/* Original price reference step-line when discounted */}
        {chartData.originalStepPath ? (
          <path
            data-testid="original-price-step-path"
            d={chartData.originalStepPath}
            fill="none"
            stroke="#94a3b8"
            strokeWidth="1.5"
            strokeDasharray="4 4"
            strokeLinejoin="round"
            opacity="0.85"
          />
        ) : null}

        {/* Primary step-line path (discounted when promo applies, else original) */}
        <path
          data-testid="price-step-path"
          d={chartData.stepPath}
          fill="none"
          stroke="#10b981"
          strokeWidth="2.5"
          strokeLinejoin="round"
        />

        {/* Points */}
        {chartData.points.map((pt, idx) => {
          const isMin = idx === chartData.minPointIndex;
          const isMax = idx === chartData.maxPointIndex && chartData.maxPrice !== chartData.minPrice;
          const isActive = idx === activeIndex;
          const fill = isMin ? '#34d399' : isMax ? '#fb7185' : '#10b981';

          return (
            <g key={`${pt.entry.id}-${idx}`}>
              {hasNumericDiscount ? (
                <circle
                  data-testid={`original-chart-point-${idx}`}
                  cx={pt.x}
                  cy={pt.originalY}
                  r={isActive ? 4.5 : 2.5}
                  fill="#94a3b8"
                  stroke="#020617"
                  strokeWidth="1"
                  opacity={isActive ? 1 : 0.75}
                />
              ) : null}
              <circle
                data-testid={`chart-point-${idx}`}
                cx={pt.x}
                cy={pt.y}
                r={isActive ? 6 : isMin || isMax ? 4.5 : 3.5}
                fill={fill}
                stroke="#020617"
                strokeWidth="1.5"
                tabIndex={0}
                role="button"
                aria-label={
                  hasNumericDiscount
                    ? `原价 ${formatCents(pt.originalCents, currency)}，折后 ${formatCents(pt.discountedCents, currency)} (${formatTimestamp(pt.entry.recordedAt)})`
                    : `${pt.entry.priceDisplay} (${formatTimestamp(pt.entry.recordedAt)})`
                }
                onMouseEnter={() => setActiveIndex(idx)}
                onMouseLeave={() => setActiveIndex(null)}
                onFocus={() => setActiveIndex(idx)}
                onBlur={() => setActiveIndex(null)}
                className="cursor-pointer outline-none"
              />
              {isMin ? (
                <text
                  data-testid="chart-min-marker"
                  x={pt.x}
                  y={Math.min(baselineY - 6, pt.y + 14)}
                  textAnchor="middle"
                  className="fill-emerald-300 text-[10px] font-semibold"
                >
                  最低
                </text>
              ) : null}
              {isMax ? (
                <text
                  data-testid="chart-max-marker"
                  x={pt.x}
                  y={Math.max(12, pt.y - 8)}
                  textAnchor="middle"
                  className="fill-rose-300 text-[10px] font-semibold"
                >
                  最高
                </text>
              ) : null}
            </g>
          );
        })}

        {/* X Axis edge timestamps */}
        <text x={PAD_LEFT} y={VIEW_HEIGHT - 10} textAnchor="start" className="fill-slate-500 text-[10px]">
          {formatTimestamp(chartData.points[0].entry.recordedAt)}
        </text>
        {chartData.points.length > 1 ? (
          <text
            x={VIEW_WIDTH - PAD_RIGHT}
            y={VIEW_HEIGHT - 10}
            textAnchor="end"
            className="fill-slate-500 text-[10px]"
          >
            {formatTimestamp(chartData.points[chartData.points.length - 1].entry.recordedAt)}
          </text>
        ) : null}
      </svg>
    </div>
  );
}
