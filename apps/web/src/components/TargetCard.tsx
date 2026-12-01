import {
  Bell,
  BellOff,
  Copy,
  Edit3,
  ExternalLink,
  History,
  ShoppingCart,
  Store,
  Tag,
  TrendingDown,
  TrendingUp,
} from 'lucide-react';
import { useState } from 'react';
import type { AggregatedPromo, PromoCode, TargetView, UpdateTargetCmd } from '../types/api';
import { copyTextToClipboard } from '../utils/clipboard';
import {
  computePriceDelta,
  formatBillingCycle,
  formatCents,
  formatRegionLabel,
  formatTimestamp,
  getRouteTypeLabel,
  getStockStatusMeta,
  isTargetAllTimeLow,
} from '../utils/format';
import { getActivePromosForTarget, getPromoScopeLabel, resolveTargetPricing } from '../utils/promos';
import { safeOpenExternalUrl } from '../utils/url';

export interface TargetCardProps {
  target: TargetView;
  groupName?: string;
  allPromos?: readonly PromoCode[];
  onEdit: (target: TargetView) => void;
  onOpenHistory: (target: TargetView) => void;
  onQuickUpdate?: (targetId: string, cmd: UpdateTargetCmd) => Promise<void>;
  onNotify: (variant: 'success' | 'error' | 'info', message: string) => void;
}

export function TargetCard({
  target,
  groupName,
  allPromos,
  onEdit,
  onOpenHistory,
  onQuickUpdate,
  onNotify,
}: TargetCardProps) {
  const [busyToggle, setBusyToggle] = useState<'restock' | 'price' | null>(null);
  const stockMeta = getStockStatusMeta(target.stockStatus);
  const priceDelta = computePriceDelta(
    target.priceAmountCents,
    target.previousPriceAmountCents,
    target.priceCurrency,
  );
  const isAllTimeLow = isTargetAllTimeLow(target);
  const activePromos = getActivePromosForTarget(target, allPromos);
  const pricing = resolveTargetPricing(target, allPromos);
  const bestPromo = pricing.bestPromo;
  const effectiveOrderUrl = target.customOrderUrl?.trim() || target.orderUrl;

  const handleCopyPromo = async (promo: AggregatedPromo) => {
    const ok = await copyTextToClipboard(promo.code);
    if (ok) {
      onNotify('success', `已复制优惠码: ${promo.code} (${promo.discountLabel})`);
    } else {
      onNotify('error', `复制优惠码失败，请手动复制: ${promo.code}`);
    }
  };

  const handleOpenUrl = (rawUrl: string, label: string) => {
    const res = safeOpenExternalUrl(rawUrl);
    if (!res.opened) {
      onNotify('error', `${label}链接被安全拦截: ${res.error}`);
    }
  };

  const handleCopyPromoAndOrder = async () => {
    if (bestPromo) {
      const copied = await copyTextToClipboard(bestPromo.code);
      if (copied) {
        onNotify('success', `已复制最优优惠码 ${bestPromo.code}，正在打开下单页面`);
      } else {
        onNotify('info', `未能自动复制优惠码 (${bestPromo.code})，正在校验下单链接`);
      }
    }
    const res = safeOpenExternalUrl(effectiveOrderUrl);
    if (!res.opened) {
      onNotify('error', `下单链接被安全拦截: ${res.error}`);
    }
  };

  const handleToggleAlert = async (kind: 'restock' | 'price') => {
    if (!onQuickUpdate || busyToggle !== null) {
      return;
    }
    setBusyToggle(kind);
    try {
      if (kind === 'restock') {
        await onQuickUpdate(target.id, { restockAlertEnabled: !target.restockAlertEnabled });
      } else {
        await onQuickUpdate(target.id, { priceAlertEnabled: !target.priceAlertEnabled });
      }
    } catch {
      // Error toast is handled by DashboardPage
    } finally {
      setBusyToggle(null);
    }
  };

  return (
    <article
      data-testid={`target-card-${target.id}`}
      className={`flex flex-col justify-between gap-3 rounded-2xl border p-4 shadow-sm transition ${
        target.enabled
          ? 'border-slate-800 bg-slate-900/80 hover:border-slate-700'
          : 'border-slate-800/60 bg-slate-950/60 opacity-75'
      }`}
    >
      <div className="space-y-3">
        {/* Header */}
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[10px] uppercase text-slate-300">
                {target.vendorSlug}
              </span>
              <span className="rounded bg-slate-800/80 px-1.5 py-0.5 font-mono text-[10px] text-slate-400">
                gid:{target.externalGid} / pid:{target.externalPid}
              </span>
              {!target.enabled ? (
                <span className="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] text-slate-400">
                  已停用
                </span>
              ) : null}
            </div>
            <h3 className="truncate text-sm font-semibold text-white" title={target.name}>
              {target.name}
            </h3>
            {groupName ? (
              <p className="truncate text-xs text-slate-400" title={groupName}>
                {groupName} · {formatRegionLabel(target.regionCode)}
              </p>
            ) : (
              <p className="text-xs text-slate-400">{formatRegionLabel(target.regionCode)}</p>
            )}
          </div>

          <span
            className={`inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2.5 py-0.5 text-xs font-medium ${stockMeta.badgeClass}`}
          >
            <span className={`h-1.5 w-1.5 rounded-full ${stockMeta.dotClass}`} />
            {stockMeta.label}
          </span>
        </div>

        {/* Price + Badges */}
        <div className="flex flex-wrap items-baseline justify-between gap-2 rounded-xl border border-slate-800/80 bg-slate-950/60 px-3 py-2.5">
          <div className="flex flex-wrap items-baseline gap-2">
            {pricing.discountedCents !== null &&
            pricing.bestNumericPromo !== null &&
            pricing.discountBadge ? (
              <>
                <span
                  data-testid="card-discounted-price"
                  className="text-lg font-bold tracking-tight text-emerald-300"
                >
                  {formatCents(pricing.discountedCents, target.priceCurrency, true)}
                </span>
                <span className="text-xs text-slate-400">
                  / {formatBillingCycle(target.billingCycle)}
                </span>
                <span
                  data-testid="card-discount-badge"
                  title={`使用优惠码 ${pricing.bestNumericPromo.code}`}
                  className="inline-flex items-center rounded-md border border-emerald-500/40 bg-emerald-500/15 px-1.5 py-0.5 text-[11px] font-semibold text-emerald-300"
                >
                  {pricing.discountBadge}
                </span>
                <span
                  data-testid="card-original-price"
                  className="text-xs text-slate-400 line-through"
                >
                  原价 {target.priceDisplay || formatCents(target.priceAmountCents, target.priceCurrency)}
                </span>
              </>
            ) : (
              <>
                <span className="text-lg font-bold tracking-tight text-white">
                  {target.priceDisplay || formatCents(target.priceAmountCents, target.priceCurrency)}
                </span>
                <span className="text-xs text-slate-400">
                  / {formatBillingCycle(target.billingCycle)}
                </span>
              </>
            )}

            {isAllTimeLow ? (
              <span className="inline-flex items-center rounded-md border border-amber-500/40 bg-amber-500/15 px-1.5 py-0.5 text-[11px] font-semibold text-amber-300">
                史低
              </span>
            ) : null}

            {priceDelta ? (
              <span
                className={`inline-flex items-center gap-0.5 rounded-md px-1.5 py-0.5 text-[11px] font-medium ${
                  priceDelta.direction === 'down'
                    ? 'bg-emerald-500/15 text-emerald-300'
                    : 'bg-rose-500/15 text-rose-300'
                }`}
              >
                {priceDelta.direction === 'down' ? (
                  <TrendingDown className="h-3 w-3" />
                ) : (
                  <TrendingUp className="h-3 w-3" />
                )}
                {priceDelta.label}
              </span>
            ) : null}
          </div>

          <div className="flex items-center gap-2 text-[11px] text-slate-400">
            {target.lowestPriceAmountCents !== null ? (
              pricing.lowestDiscountedCents !== null ? (
                <span
                  data-testid="card-lowest-price"
                  title={`原价历史最低 ${formatCents(target.lowestPriceAmountCents, target.priceCurrency)}`}
                >
                  最低{' '}
                  <strong className="text-emerald-300">
                    {formatCents(pricing.lowestDiscountedCents, target.priceCurrency)}
                  </strong>{' '}
                  <span className="text-slate-500">
                    (原 {formatCents(target.lowestPriceAmountCents, target.priceCurrency)})
                  </span>
                </span>
              ) : (
                <span data-testid="card-lowest-price">
                  最低 {formatCents(target.lowestPriceAmountCents, target.priceCurrency)}
                </span>
              )
            ) : null}
          </div>
        </div>

        {/* Quick Notification Toggles (Card-level opt-in) */}
        <div className="grid grid-cols-2 gap-2" aria-label="邮件通知快捷配置">
          <button
            type="button"
            role="switch"
            aria-checked={target.restockAlertEnabled}
            aria-label="到货通知"
            disabled={!onQuickUpdate || busyToggle !== null}
            onClick={() => void handleToggleAlert('restock')}
            className={`inline-flex items-center justify-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-medium transition disabled:cursor-wait disabled:opacity-60 ${
              target.restockAlertEnabled
                ? 'border-emerald-500/50 bg-emerald-500/15 text-emerald-200 hover:bg-emerald-500/25'
                : 'border-slate-800 bg-slate-950/70 text-slate-400 hover:border-slate-700 hover:text-slate-200'
            }`}
          >
            {target.restockAlertEnabled ? (
              <Bell className="h-3.5 w-3.5 text-emerald-400" />
            ) : (
              <BellOff className="h-3.5 w-3.5 text-slate-500" />
            )}
            <span>到货通知：{target.restockAlertEnabled ? '开' : '关'}</span>
          </button>

          <button
            type="button"
            role="switch"
            aria-checked={target.priceAlertEnabled}
            aria-label="降价通知"
            disabled={!onQuickUpdate || busyToggle !== null}
            onClick={() => void handleToggleAlert('price')}
            title={
              target.targetPriceCents !== null
                ? `目标阈值: ≤${formatCents(target.targetPriceCents, target.priceCurrency)}`
                : '低于上次价格时触发邮件提醒'
            }
            className={`inline-flex items-center justify-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-xs font-medium transition disabled:cursor-wait disabled:opacity-60 ${
              target.priceAlertEnabled
                ? 'border-sky-500/50 bg-sky-500/15 text-sky-200 hover:bg-sky-500/25'
                : 'border-slate-800 bg-slate-950/70 text-slate-400 hover:border-slate-700 hover:text-slate-200'
            }`}
          >
            {target.priceAlertEnabled ? (
              <Bell className="h-3.5 w-3.5 text-sky-400" />
            ) : (
              <BellOff className="h-3.5 w-3.5 text-slate-500" />
            )}
            <span>
              降价通知：{target.priceAlertEnabled ? '开' : '关'}
              {target.priceAlertEnabled && target.targetPriceCents !== null
                ? ` ≤${formatCents(target.targetPriceCents, target.priceCurrency)}`
                : ''}
            </span>
          </button>
        </div>

        {/* Specs */}
        {target.specs.length > 0 ? (
          <ul className="flex flex-wrap gap-1.5" aria-label="套餐规格">
            {target.specs.map((spec, idx) => (
              <li
                key={`${spec}-${idx}`}
                className="rounded-md border border-slate-800 bg-slate-950/70 px-2 py-0.5 text-[11px] text-slate-300"
              >
                {spec}
              </li>
            ))}
          </ul>
        ) : null}

        {/* Routes & Custom Tags */}
        <div className="flex flex-wrap items-center gap-1.5">
          {target.chinaOptimized ? (
            <span className="rounded-md border border-emerald-500/30 bg-emerald-500/10 px-2 py-0.5 text-[11px] font-medium text-emerald-300">
              中国优化
            </span>
          ) : null}
          {target.routeTypes.map((route) => (
            <span
              key={route}
              className="rounded-md border border-indigo-500/30 bg-indigo-500/10 px-2 py-0.5 text-[11px] text-indigo-300"
            >
              {getRouteTypeLabel(route)}
            </span>
          ))}
          {target.customTags.map((tag) => (
            <span
              key={tag}
              className="inline-flex items-center gap-0.5 rounded-md border border-slate-700 bg-slate-800/80 px-2 py-0.5 text-[11px] text-slate-300"
            >
              <Tag className="h-2.5 w-2.5 text-slate-400" />
              {tag}
            </span>
          ))}
        </div>

        {/* 3-Tier Aggregated Promos */}
        {activePromos.length > 0 ? (
          <div className="space-y-1.5 rounded-xl border border-amber-500/20 bg-amber-500/5 p-2.5">
            <div className="text-[11px] font-medium text-amber-300/90">
              可用优惠码（点击一键复制）
            </div>
            <div className="flex flex-wrap gap-1.5">
              {activePromos.map((promo) => (
                <button
                  key={promo.id}
                  type="button"
                  onClick={() => void handleCopyPromo(promo)}
                  title={promo.notes || `${getPromoScopeLabel(promo.scopeType)}优惠码`}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-amber-500/30 bg-slate-950/90 px-2 py-1 text-xs text-amber-200 transition hover:border-amber-400 hover:bg-amber-500/15"
                >
                  <span className="rounded bg-amber-500/20 px-1 py-0.2 text-[10px] text-amber-300">
                    {getPromoScopeLabel(promo.scopeType)}
                  </span>
                  <code className="font-mono font-semibold text-white">{promo.code}</code>
                  <span className="text-[11px] text-amber-300">{promo.discountLabel}</span>
                  <Copy className="h-3 w-3 text-amber-400" />
                </button>
              ))}
            </div>
          </div>
        ) : null}
      </div>

      {/* Footer Actions */}
      <div className="space-y-2 border-t border-slate-800/80 pt-2.5">
        <div className="flex flex-wrap items-center gap-1.5">
          {bestPromo ? (
            <button
              type="button"
              onClick={() => void handleCopyPromoAndOrder()}
              className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-lg bg-emerald-600 px-3 py-1.5 text-xs font-semibold text-white transition hover:bg-emerald-500"
            >
              <Copy className="h-3.5 w-3.5" />
              复制优惠码并下单
            </button>
          ) : null}

          <button
            type="button"
            onClick={() => handleOpenUrl(effectiveOrderUrl, '下单')}
            className={`inline-flex items-center justify-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-medium transition ${
              bestPromo
                ? 'border border-emerald-500/40 bg-emerald-500/10 text-emerald-300 hover:bg-emerald-500/20'
                : 'flex-1 bg-emerald-600 font-semibold text-white hover:bg-emerald-500'
            }`}
          >
            <ShoppingCart className="h-3.5 w-3.5" />
            立即下单
          </button>

          <button
            type="button"
            onClick={() => handleOpenUrl(target.storeUrl, '商品页')}
            className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800 px-2.5 py-1.5 text-xs text-slate-200 transition hover:bg-slate-700"
          >
            <Store className="h-3.5 w-3.5" />
            商品页
            <ExternalLink className="h-3 w-3 text-slate-400" />
          </button>
        </div>

        <div className="flex items-center justify-between gap-2 text-[11px] text-slate-500">
          <span className="truncate">更新于 {formatTimestamp(target.lastSeenAt ?? target.updatedAt)}</span>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => onOpenHistory(target)}
              className="inline-flex items-center gap-1 rounded-md border border-slate-800 bg-slate-950 px-2 py-1 text-xs text-slate-300 hover:border-slate-700 hover:text-white"
            >
              <History className="h-3.5 w-3.5" />
              历史趋势
            </button>
            <button
              type="button"
              onClick={() => onEdit(target)}
              className="inline-flex items-center gap-1 rounded-md border border-slate-800 bg-slate-950 px-2 py-1 text-xs text-slate-300 hover:border-slate-700 hover:text-white"
            >
              <Edit3 className="h-3.5 w-3.5" />
              编辑
            </button>
          </div>
        </div>
      </div>
    </article>
  );
}
