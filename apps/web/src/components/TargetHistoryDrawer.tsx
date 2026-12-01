import { Activity, ArrowRight, History, Loader2, TrendingDown, X } from 'lucide-react';
import { useEffect, useState } from 'react';
import type { ApiClient } from '../api/client';
import type { PromoCode, TargetHistoryResponse, TargetView } from '../types/api';
import {
  formatBillingCycle,
  formatCents,
  formatTimestamp,
  getStockStatusMeta,
} from '../utils/format';
import { computeDiscountedPriceCents, resolveTargetPricing } from '../utils/promos';
import { PriceStepChartSvg } from './PriceStepChartSvg';

export interface TargetHistoryDrawerProps {
  target: TargetView;
  allPromos?: readonly PromoCode[];
  api: ApiClient;
  onClose: () => void;
}

export function TargetHistoryDrawer({
  target,
  allPromos,
  api,
  onClose,
}: TargetHistoryDrawerProps) {
  const [activeTab, setActiveTab] = useState<'price' | 'stock'>('price');
  const [history, setHistory] = useState<TargetHistoryResponse | null>(null);
  const [loading, setLoading] = useState<boolean>(true);
  const [error, setError] = useState<string | null>(null);

  const pricing = resolveTargetPricing(target, allPromos);
  const activePromo = pricing.bestNumericPromo;
  const hasNumericDiscount = Boolean(activePromo && pricing.discountBadge);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setError(null);

    void api
      .getTargetHistory(target.id)
      .then((res) => {
        if (!cancelled) {
          setHistory(res);
          setLoading(false);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : '加载历史记录失败');
          setLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [api, target.id]);

  const priceDesc = [...(history?.priceHistory ?? [])].sort(
    (a, b) => Date.parse(b.recordedAt) - Date.parse(a.recordedAt),
  );
  const stockDesc = [...(history?.stockEvents ?? [])].sort(
    (a, b) => Date.parse(b.recordedAt) - Date.parse(a.recordedAt),
  );

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="history-drawer-title"
      className="fixed inset-0 z-50 flex justify-end bg-slate-950/75 backdrop-blur-sm"
    >
      <div className="flex h-full w-full max-w-2xl flex-col border-l border-slate-800 bg-slate-900 shadow-2xl">
        {/* Header */}
        <div className="flex items-start justify-between gap-3 border-b border-slate-800 px-6 py-4">
          <div className="min-w-0">
            <h2 id="history-drawer-title" className="truncate text-base font-semibold text-white">
              {target.name} · 历史记录
            </h2>
            <p className="mt-0.5 text-xs text-slate-400">
              {target.vendorSlug} · gid:{target.externalGid} / pid:{target.externalPid} ·{' '}
              {hasNumericDiscount && pricing.discountedCents !== null && activePromo ? (
                <>
                  当前折后{' '}
                  <strong className="text-emerald-300">
                    {formatCents(pricing.discountedCents, target.priceCurrency)}
                  </strong>{' '}
                  (原价 {target.priceDisplay} · {pricing.discountBadge} {activePromo.code})
                </>
              ) : (
                <>当前 {target.priceDisplay}</>
              )}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭历史抽屉"
            className="rounded-lg p-1.5 text-slate-400 hover:bg-slate-800 hover:text-white"
          >
            <X className="h-5 w-5" />
          </button>
        </div>

        {/* Tabs */}
        <div className="flex border-b border-slate-800 px-6" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'price'}
            onClick={() => setActiveTab('price')}
            className={`inline-flex items-center gap-1.5 border-b-2 px-4 py-3 text-xs font-semibold transition ${
              activeTab === 'price'
                ? 'border-emerald-400 text-emerald-300'
                : 'border-transparent text-slate-400 hover:text-slate-200'
            }`}
          >
            <TrendingDown className="h-3.5 w-3.5" />
            价格走势与明细 ({priceDesc.length})
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === 'stock'}
            onClick={() => setActiveTab('stock')}
            className={`inline-flex items-center gap-1.5 border-b-2 px-4 py-3 text-xs font-semibold transition ${
              activeTab === 'stock'
                ? 'border-emerald-400 text-emerald-300'
                : 'border-transparent text-slate-400 hover:text-slate-200'
            }`}
          >
            <Activity className="h-3.5 w-3.5" />
            库存时间线 ({stockDesc.length})
          </button>
        </div>

        {/* Body */}
        <div className="flex-1 overflow-y-auto p-6">
          {loading ? (
            <div className="flex h-48 items-center justify-center gap-2 text-sm text-slate-400">
              <Loader2 className="h-5 w-5 animate-spin text-emerald-400" />
              正在加载历史记录...
            </div>
          ) : error ? (
            <div
              role="alert"
              className="rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-200"
            >
              {error}
            </div>
          ) : activeTab === 'price' ? (
            <div className="space-y-5" role="tabpanel" aria-label="价格走势与明细">
              <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
                <div className="rounded-xl border border-slate-800 bg-slate-950/60 p-3">
                  <div className="text-[11px] text-slate-400">
                    {hasNumericDiscount ? '当前折后价' : '当前价格'}
                  </div>
                  {hasNumericDiscount && pricing.discountedCents !== null && activePromo ? (
                    <>
                      <div
                        data-testid="drawer-current-price"
                        className="mt-1 text-sm font-semibold text-emerald-300"
                      >
                        {formatCents(pricing.discountedCents, target.priceCurrency)}
                      </div>
                      <div className="mt-0.5 text-[10px] text-slate-400">
                        原价 {formatCents(target.priceAmountCents, target.priceCurrency)} ·{' '}
                        {pricing.discountBadge}
                      </div>
                    </>
                  ) : (
                    <div
                      data-testid="drawer-current-price"
                      className="mt-1 text-sm font-semibold text-white"
                    >
                      {formatCents(target.priceAmountCents, target.priceCurrency)}
                    </div>
                  )}
                </div>

                <div className="rounded-xl border border-slate-800 bg-slate-950/60 p-3">
                  <div className="text-[11px] text-slate-400">
                    {hasNumericDiscount ? '折后历史最低' : '历史最低'}
                  </div>
                  {hasNumericDiscount && pricing.lowestDiscountedCents !== null ? (
                    <>
                      <div
                        data-testid="drawer-lowest-price"
                        className="mt-1 text-sm font-semibold text-emerald-300"
                      >
                        {formatCents(pricing.lowestDiscountedCents, target.priceCurrency)}
                      </div>
                      <div className="mt-0.5 text-[10px] text-slate-400">
                        原价最低 {formatCents(target.lowestPriceAmountCents, target.priceCurrency)}
                      </div>
                    </>
                  ) : (
                    <div
                      data-testid="drawer-lowest-price"
                      className="mt-1 text-sm font-semibold text-emerald-300"
                    >
                      {formatCents(target.lowestPriceAmountCents, target.priceCurrency)}
                    </div>
                  )}
                </div>

                <div className="rounded-xl border border-slate-800 bg-slate-950/60 p-3">
                  <div className="text-[11px] text-slate-400">
                    {hasNumericDiscount ? '折后历史最高' : '历史最高'}
                  </div>
                  {hasNumericDiscount && pricing.highestDiscountedCents !== null ? (
                    <>
                      <div
                        data-testid="drawer-highest-price"
                        className="mt-1 text-sm font-semibold text-rose-300"
                      >
                        {formatCents(pricing.highestDiscountedCents, target.priceCurrency)}
                      </div>
                      <div className="mt-0.5 text-[10px] text-slate-400">
                        原价最高 {formatCents(target.highestPriceAmountCents, target.priceCurrency)}
                      </div>
                    </>
                  ) : (
                    <div
                      data-testid="drawer-highest-price"
                      className="mt-1 text-sm font-semibold text-rose-300"
                    >
                      {formatCents(target.highestPriceAmountCents, target.priceCurrency)}
                    </div>
                  )}
                </div>

                <div className="rounded-xl border border-slate-800 bg-slate-950/60 p-3">
                  <div className="text-[11px] text-slate-400">
                    {hasNumericDiscount ? '目标告警价 (原价阈值)' : '目标告警价'}
                  </div>
                  <div className="mt-1 text-sm font-semibold text-sky-300">
                    {target.targetPriceCents !== null
                      ? formatCents(target.targetPriceCents, target.priceCurrency)
                      : '未设置'}
                  </div>
                </div>
              </div>

              <PriceStepChartSvg
                entries={history?.priceHistory ?? []}
                currency={target.priceCurrency}
                targetPriceCents={target.targetPriceCents}
                activePromo={activePromo}
              />

              <div className="overflow-hidden rounded-xl border border-slate-800">
                <table className="w-full text-left text-xs">
                  <thead className="bg-slate-950 text-slate-400">
                    {hasNumericDiscount ? (
                      <tr>
                        <th className="px-3 py-2.5 font-medium">记录时间</th>
                        <th className="px-3 py-2.5 font-medium">原价</th>
                        <th className="px-3 py-2.5 font-medium">优惠折扣</th>
                        <th className="px-3 py-2.5 font-medium">折后价</th>
                        <th className="px-3 py-2.5 font-medium">周期</th>
                      </tr>
                    ) : (
                      <tr>
                        <th className="px-3 py-2.5 font-medium">记录时间</th>
                        <th className="px-3 py-2.5 font-medium">展示价格</th>
                        <th className="px-3 py-2.5 font-medium">周期</th>
                        <th className="px-3 py-2.5 font-medium text-right">金额 (分)</th>
                      </tr>
                    )}
                  </thead>
                  <tbody className="divide-y divide-slate-800/80 bg-slate-900/50 text-slate-200">
                    {priceDesc.length === 0 ? (
                      <tr>
                        <td
                          colSpan={hasNumericDiscount ? 5 : 4}
                          className="px-3 py-6 text-center text-slate-400"
                        >
                          暂无价格变更记录
                        </td>
                      </tr>
                    ) : hasNumericDiscount && activePromo ? (
                      priceDesc.map((entry) => {
                        const discCents = computeDiscountedPriceCents(
                          entry.priceAmountCents,
                          activePromo.discountType,
                          activePromo.discountValue,
                        );
                        const savings =
                          discCents !== null ? Math.max(0, entry.priceAmountCents - discCents) : null;
                        return (
                          <tr key={entry.id} className="hover:bg-slate-800/40">
                            <td className="px-3 py-2 font-mono text-[11px] text-slate-400">
                              {formatTimestamp(entry.recordedAt)}
                            </td>
                            <td className="px-3 py-2 text-slate-400">
                              {formatCents(entry.priceAmountCents, entry.priceCurrency)}
                            </td>
                            <td className="px-3 py-2 text-amber-300">
                              {pricing.discountBadge} ({activePromo.code})
                              {savings !== null
                                ? ` · 省 ${formatCents(savings, entry.priceCurrency)}`
                                : ''}
                            </td>
                            <td className="px-3 py-2 font-semibold text-emerald-300">
                              {discCents !== null
                                ? formatCents(discCents, entry.priceCurrency)
                                : entry.priceDisplay}
                            </td>
                            <td className="px-3 py-2 text-slate-300">
                              {formatBillingCycle(entry.billingCycle)}
                            </td>
                          </tr>
                        );
                      })
                    ) : (
                      priceDesc.map((entry) => (
                        <tr key={entry.id} className="hover:bg-slate-800/40">
                          <td className="px-3 py-2 font-mono text-[11px] text-slate-400">
                            {formatTimestamp(entry.recordedAt)}
                          </td>
                          <td className="px-3 py-2 font-semibold text-white">
                            {entry.priceDisplay}
                          </td>
                          <td className="px-3 py-2 text-slate-300">
                            {formatBillingCycle(entry.billingCycle)}
                          </td>
                          <td className="px-3 py-2 text-right font-mono text-slate-400">
                            {entry.priceAmountCents}
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          ) : (
            <div className="space-y-3" role="tabpanel" aria-label="库存时间线">
              {stockDesc.length === 0 ? (
                <div className="flex flex-col items-center justify-center gap-2 rounded-xl border border-slate-800 bg-slate-950/60 p-10 text-xs text-slate-400">
                  <History className="h-5 w-5 text-slate-500" />
                  暂无库存变更事件
                </div>
              ) : (
                <ol className="space-y-3">
                  {stockDesc.map((evt) => {
                    const fromMeta = getStockStatusMeta(evt.fromStatus);
                    const toMeta = getStockStatusMeta(evt.toStatus);
                    return (
                      <li
                        key={evt.id}
                        className="rounded-xl border border-slate-800 bg-slate-950/60 p-3.5"
                      >
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <div className="flex items-center gap-2">
                            <span
                              className={`rounded-full border px-2 py-0.5 text-[11px] ${fromMeta.badgeClass}`}
                            >
                              {fromMeta.label}
                            </span>
                            <ArrowRight className="h-3.5 w-3.5 text-slate-500" />
                            <span
                              className={`rounded-full border px-2 py-0.5 text-[11px] font-medium ${toMeta.badgeClass}`}
                            >
                              {toMeta.label}
                            </span>
                          </div>
                          <span className="font-mono text-[11px] text-slate-400">
                            {formatTimestamp(evt.recordedAt)}
                          </span>
                        </div>
                        {evt.reason ? (
                          <p className="mt-2 text-xs text-slate-300">说明: {evt.reason}</p>
                        ) : null}
                      </li>
                    );
                  })}
                </ol>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
