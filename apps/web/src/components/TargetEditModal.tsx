import { AlertCircle, Save, X } from 'lucide-react';
import React, { useState } from 'react';
import { ROUTE_TYPE_OPTIONS } from '../constants/routes';
import type { TargetView, UpdateTargetCmd } from '../types/api';
import type { RouteType } from '../types/enums';
import { formatRegionLabel } from '../utils/format';
import { validateSafeHttpUrl } from '../utils/url';

export interface TargetEditModalProps {
  target: TargetView;
  onClose: () => void;
  onSave: (targetId: string, cmd: UpdateTargetCmd) => Promise<void>;
}

export function TargetEditModal({ target, onClose, onSave }: TargetEditModalProps) {
  const [regionCode, setRegionCode] = useState(target.regionCode);
  const [chinaOptimized, setChinaOptimized] = useState(target.chinaOptimized);
  const [routeTypes, setRouteTypes] = useState<RouteType[]>(target.routeTypes);
  const [customTagsInput, setCustomTagsInput] = useState(target.customTags.join(', '));
  const [restockAlertEnabled, setRestockAlertEnabled] = useState(target.restockAlertEnabled);
  const [priceAlertEnabled, setPriceAlertEnabled] = useState(target.priceAlertEnabled);
  const [targetPriceUsd, setTargetPriceUsd] = useState(
    target.targetPriceCents !== null ? (target.targetPriceCents / 100).toFixed(2) : '',
  );
  const [customOrderUrl, setCustomOrderUrl] = useState(target.customOrderUrl ?? '');
  const [enabled, setEnabled] = useState(target.enabled);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const toggleRoute = (route: RouteType) => {
    setRouteTypes((prev) =>
      prev.includes(route) ? prev.filter((item) => item !== route) : [...prev, route],
    );
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);

    let parsedTargetPriceCents: number | null = null;
    const trimmedPrice = targetPriceUsd.trim();
    if (trimmedPrice !== '') {
      const numeric = Number(trimmedPrice);
      if (!Number.isFinite(numeric) || numeric < 0) {
        setError('目标价格必须为非负数字（单位：元/美元，例如 6.99）');
        return;
      }
      parsedTargetPriceCents = Math.round(numeric * 100);
    }

    let normalizedCustomUrl: string | null = null;
    const trimmedCustomUrl = customOrderUrl.trim();
    if (trimmedCustomUrl !== '') {
      const checked = validateSafeHttpUrl(trimmedCustomUrl);
      if (!checked.valid) {
        setError(`自定义下单链接无效: ${checked.error}`);
        return;
      }
      normalizedCustomUrl = checked.url;
    }

    const customTags = Array.from(
      new Set(
        customTagsInput
          .split(/[,，]/)
          .map((item) => item.trim())
          .filter(Boolean),
      ),
    );

    const cmd: UpdateTargetCmd = {
      regionCode: regionCode.trim() || target.regionCode,
      chinaOptimized,
      routeTypes,
      customTags,
      restockAlertEnabled,
      priceAlertEnabled,
      targetPriceCents: parsedTargetPriceCents,
      customOrderUrl: normalizedCustomUrl,
      enabled,
    };

    setSaving(true);
    try {
      await onSave(target.id, cmd);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : '保存失败');
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="target-edit-title"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/80 p-4 backdrop-blur-sm"
    >
      <div className="max-h-[90vh] w-full max-w-xl overflow-y-auto rounded-2xl border border-slate-800 bg-slate-900 p-6 shadow-2xl">
        <div className="flex items-start justify-between gap-3 border-b border-slate-800 pb-3">
          <div>
            <h2 id="target-edit-title" className="text-base font-semibold text-white">
              编辑监控套餐 & 降价告警
            </h2>
            <p className="mt-0.5 text-xs text-slate-400">
              {target.name} ({target.vendorSlug} / pid={target.externalPid})
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭编辑弹窗"
            className="rounded-lg p-1 text-slate-400 hover:bg-slate-800 hover:text-white"
          >
            <X className="h-5 w-5" />
          </button>
        </div>

        <form noValidate onSubmit={(e) => void handleSubmit(e)} className="mt-4 space-y-4">
          {error ? (
            <div
              role="alert"
              className="flex items-start gap-2 rounded-xl border border-rose-500/40 bg-rose-500/10 p-3 text-xs text-rose-200"
            >
              <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-400" />
              <span>{error}</span>
            </div>
          ) : null}

          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <label className="block space-y-1 text-xs">
              <span className="font-medium text-slate-300">地区代码 (regionCode)</span>
              <input
                type="text"
                value={regionCode}
                onChange={(e) => setRegionCode(e.target.value)}
                placeholder="us-lax / hk / jp"
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white focus:border-emerald-500 focus:outline-none"
              />
              <p className="text-[11px] text-slate-400">页面显示：{formatRegionLabel(regionCode)}</p>
            </label>

            <label className="block space-y-1 text-xs">
              <span className="font-medium text-slate-300">
                目标降价阈值 ({target.priceCurrency}，留空清除)
              </span>
              <div className="flex gap-1.5">
                <input
                  type="number"
                  step="0.01"
                  min="0"
                  value={targetPriceUsd}
                  onChange={(e) => setTargetPriceUsd(e.target.value)}
                  placeholder="例如 7.98"
                  className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white focus:border-emerald-500 focus:outline-none"
                />
                {targetPriceUsd ? (
                  <button
                    type="button"
                    onClick={() => setTargetPriceUsd('')}
                    className="shrink-0 rounded-lg border border-slate-700 bg-slate-800 px-2.5 text-xs text-slate-300 hover:bg-slate-700"
                  >
                    清空
                  </button>
                ) : null}
              </div>
            </label>
          </div>

          <div className="flex flex-wrap gap-4">
            <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-200">
              <input
                type="checkbox"
                checked={enabled}
                onChange={(e) => setEnabled(e.target.checked)}
                className="h-4 w-4 rounded border-slate-600 bg-slate-950 text-emerald-500"
              />
              启用监控
            </label>
            <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-200">
              <input
                type="checkbox"
                checked={chinaOptimized}
                onChange={(e) => setChinaOptimized(e.target.checked)}
                className="h-4 w-4 rounded border-slate-600 bg-slate-950 text-emerald-500"
              />
              中国优化线路 (China Optimized)
            </label>
            <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-200">
              <input
                type="checkbox"
                checked={restockAlertEnabled}
                onChange={(e) => setRestockAlertEnabled(e.target.checked)}
                className="h-4 w-4 rounded border-slate-600 bg-slate-950 text-emerald-500"
              />
              开启到货通知邮件
            </label>
            <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-200">
              <input
                type="checkbox"
                checked={priceAlertEnabled}
                onChange={(e) => setPriceAlertEnabled(e.target.checked)}
                className="h-4 w-4 rounded border-slate-600 bg-slate-950 text-emerald-500"
              />
              开启降价通知邮件
            </label>
          </div>

          <div className="space-y-1.5">
            <span className="block text-xs font-medium text-slate-300">
              线路标签 (Route Types)
            </span>
            <div className="flex flex-wrap gap-1.5">
              {ROUTE_TYPE_OPTIONS.map((opt) => {
                const selected = routeTypes.includes(opt.value);
                return (
                  <button
                    key={opt.value}
                    type="button"
                    aria-pressed={selected}
                    onClick={() => toggleRoute(opt.value)}
                    className={`rounded-lg border px-2.5 py-1 text-xs transition ${
                      selected
                        ? 'border-indigo-400 bg-indigo-500/20 text-indigo-200'
                        : 'border-slate-700 bg-slate-950 text-slate-400 hover:border-slate-600'
                    }`}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>
          </div>

          <label className="block space-y-1 text-xs">
            <span className="font-medium text-slate-300">自定义标签（逗号分隔）</span>
            <input
              type="text"
              value={customTagsInput}
              onChange={(e) => setCustomTagsInput(e.target.value)}
              placeholder="例如: priority, 传家宝, 洛杉矶"
              className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 text-sm text-white focus:border-emerald-500 focus:outline-none"
            />
          </label>

          <label className="block space-y-1 text-xs">
            <span className="font-medium text-slate-300">
              自定义下单链接（仅允许 http:// 或 https://，留空恢复默认）
            </span>
            <div className="flex gap-1.5">
              <input
                type="text"
                value={customOrderUrl}
                onChange={(e) => setCustomOrderUrl(e.target.value)}
                placeholder={target.orderUrl}
                className="w-full rounded-lg border border-slate-700 bg-slate-950 px-3 py-2 font-mono text-xs text-white focus:border-emerald-500 focus:outline-none"
              />
              {customOrderUrl ? (
                <button
                  type="button"
                  onClick={() => setCustomOrderUrl('')}
                  className="shrink-0 rounded-lg border border-slate-700 bg-slate-800 px-2.5 text-xs text-slate-300 hover:bg-slate-700"
                >
                  清空
                </button>
              ) : null}
            </div>
          </label>

          <div className="flex items-center justify-end gap-2 border-t border-slate-800 pt-4">
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg border border-slate-700 bg-slate-800 px-4 py-2 text-xs font-medium text-slate-200 hover:bg-slate-700"
            >
              取消
            </button>
            <button
              type="submit"
              disabled={saving}
              className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-600 px-4 py-2 text-xs font-semibold text-white hover:bg-emerald-500 disabled:opacity-50"
            >
              <Save className="h-3.5 w-3.5" />
              {saving ? '保存中...' : '保存修改'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
