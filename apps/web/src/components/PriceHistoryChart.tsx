import { LineChart } from 'echarts/charts';
import {
  DataZoomComponent,
  GridComponent,
  LegendComponent,
  MarkLineComponent,
  MarkPointComponent,
  TooltipComponent,
} from 'echarts/components';
import * as echarts from 'echarts/core';
import { SVGRenderer } from 'echarts/renderers';
import { useEffect, useMemo, useRef, useState } from 'react';
import type { AggregatedPromo, PriceHistoryEntry } from '../types/api';
import { formatCents } from '../utils/format';
import {
  buildPriceChartModel,
  buildPriceChartOption,
  type PriceChartRange,
} from '../utils/priceChartOption';

echarts.use([
  LineChart,
  GridComponent,
  TooltipComponent,
  LegendComponent,
  MarkLineComponent,
  MarkPointComponent,
  DataZoomComponent,
  SVGRenderer,
]);

export interface PriceHistoryChartProps {
  entries: readonly PriceHistoryEntry[];
  currency: string;
  targetPriceCents?: number | null;
  activePromo?: AggregatedPromo | null;
}

const RANGE_OPTIONS: ReadonlyArray<{ id: PriceChartRange; label: string }> = [
  { id: 'all', label: '全部' },
  { id: '7d', label: '近7天' },
  { id: '30d', label: '近30天' },
];

export function PriceHistoryChart({
  entries,
  currency,
  targetPriceCents,
  activePromo,
}: PriceHistoryChartProps) {
  const [range, setRange] = useState<PriceChartRange>('all');
  const chartContainerRef = useRef<HTMLDivElement | null>(null);
  const chartInstanceRef = useRef<echarts.ECharts | null>(null);

  const model = useMemo(
    () => buildPriceChartModel(entries, currency, range, activePromo, targetPriceCents),
    [entries, currency, range, activePromo, targetPriceCents],
  );

  const option = useMemo(
    () =>
      model ? buildPriceChartOption(model, currency, activePromo, targetPriceCents) : null,
    [model, currency, activePromo, targetPriceCents],
  );

  const hasChart = Boolean(model && option);
  const enableZoom = Boolean(model?.enableZoom);

  useEffect(() => {
    const el = chartContainerRef.current;
    if (!el || !hasChart) {
      return;
    }

    const chart = echarts.init(el, undefined, {
      renderer: 'svg',
      width: el.clientWidth > 0 ? el.clientWidth : 600,
      height: el.clientHeight > 0 ? el.clientHeight : enableZoom ? 284 : 256,
    });
    chartInstanceRef.current = chart;

    const handleResize = () => {
      if (el.clientWidth > 0 && el.clientHeight > 0) {
        chart.resize({ width: el.clientWidth, height: el.clientHeight });
      }
    };

    let resizeObserver: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      resizeObserver = new ResizeObserver(handleResize);
      resizeObserver.observe(el);
    }
    window.addEventListener('resize', handleResize);

    return () => {
      window.removeEventListener('resize', handleResize);
      resizeObserver?.disconnect();
      chart.dispose();
      chartInstanceRef.current = null;
    };
  }, [hasChart, enableZoom]);

  useEffect(() => {
    const chart = chartInstanceRef.current;
    if (!chart || !option) {
      return;
    }
    chart.setOption(option, { notMerge: true });
  }, [option]);

  if (!model || !option) {
    return (
      <div className="flex h-48 items-center justify-center rounded-xl border border-slate-800 bg-slate-950/60 text-xs text-slate-400">
        暂无价格走势记录
      </div>
    );
  }

  return (
    <div className="space-y-3 rounded-xl border border-slate-800 bg-slate-950/70 p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <div className="flex flex-wrap items-center gap-3 text-slate-400">
          {model.hasNumericDiscount ? (
            <>
              <span>
                折后最低:{' '}
                <strong className="text-emerald-300">
                  {formatCents(model.minDiscountedCents, currency)}
                </strong>
                <span className="text-slate-500">
                  {' '}
                  (原 {formatCents(model.minOriginalCents, currency)})
                </span>
              </span>
              <span>
                折后最高:{' '}
                <strong className="text-rose-300">
                  {formatCents(model.maxDiscountedCents, currency)}
                </strong>
              </span>
            </>
          ) : (
            <>
              <span>
                区间最低:{' '}
                <strong className="text-emerald-300">
                  {formatCents(model.minDiscountedCents, currency)}
                </strong>
              </span>
              <span>
                区间最高:{' '}
                <strong className="text-rose-300">
                  {formatCents(model.maxDiscountedCents, currency)}
                </strong>
              </span>
            </>
          )}
          <span className="text-[11px] text-slate-500">
            · 鼠标移动至图表可查看详细价格组成
          </span>
        </div>

        <div
          role="group"
          aria-label="时间跨度筛选"
          className="inline-flex rounded-lg border border-slate-800 bg-slate-900 p-0.5"
        >
          {RANGE_OPTIONS.map((item) => {
            const active = range === item.id;
            return (
              <button
                key={item.id}
                type="button"
                aria-pressed={active}
                onClick={() => setRange(item.id)}
                className={`rounded-md px-2.5 py-1 text-[11px] font-medium transition ${
                  active
                    ? 'bg-emerald-600 text-white'
                    : 'text-slate-400 hover:text-slate-200'
                }`}
              >
                {item.label}
              </button>
            );
          })}
        </div>
      </div>

      <div
        ref={chartContainerRef}
        data-testid="echarts-price-chart"
        role="img"
        aria-label="价格阶梯走势图"
        className={model.enableZoom ? 'h-[284px] w-full' : 'h-64 w-full'}
      />
    </div>
  );
}
