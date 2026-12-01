import { AlertCircle, Plus, Save, Ticket, Trash2, X } from 'lucide-react';
import React, { useCallback, useMemo, useState } from 'react';
import type { ApiClient } from '../api/client';
import type {
  CreatePromoCmd,
  MonitorGroup,
  PromoCode,
  TargetView,
  UpdatePromoCmd,
} from '../types/api';
import { PromoDiscountType, PromoScopeType } from '../types/enums';
import { formatCents, formatRegionLabel, formatTimestamp } from '../utils/format';
import {
  computeDiscountedPriceCents,
  formatPromoDiscountBadge,
  formatRateBpsToZhe,
  getPromoScopeLabel,
  isPromoActiveAt,
  MAX_PROMO_DISCOUNT_RATE_BPS,
  MIN_PROMO_DISCOUNT_RATE_BPS,
} from '../utils/promos';
import { AsyncPaginatedCombobox, type ComboboxItem } from './AsyncPaginatedCombobox';

export interface PromoManagerModalProps {
  api: ApiClient;
  promos: readonly PromoCode[];
  groups: readonly MonitorGroup[];
  targets: readonly TargetView[];
  onClose: () => void;
  onPromosChanged: () => Promise<void>;
  onNotify: (variant: 'success' | 'error' | 'info', message: string) => void;
}

function toDatetimeLocalValue(iso: string | null | undefined): string {
  if (!iso) {
    return '';
  }
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) {
    return '';
  }
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function toTargetComboboxItem(t: TargetView): ComboboxItem {
  return {
    id: t.id,
    title: `${t.name} (pid=${t.externalPid})`,
    subtitle: `gid=${t.externalGid} · ${formatRegionLabel(t.regionCode)}`,
    badge: t.priceDisplay || formatCents(t.priceAmountCents, t.priceCurrency),
  };
}

function toGroupComboboxItem(g: MonitorGroup): ComboboxItem {
  return {
    id: g.id,
    title: `${g.name} (gid=${g.externalGid})`,
    subtitle: formatRegionLabel(g.regionCode),
    badge: g.vendorSlug,
  };
}

function formatDiscountValueInput(
  discountType: PromoDiscountType | null | undefined,
  discountValue: number | null | undefined,
): string {
  if (!discountType || discountValue === null || discountValue === undefined) {
    return '';
  }
  if (discountType === PromoDiscountType.RATE) {
    return formatRateBpsToZhe(discountValue);
  }
  if (discountType === PromoDiscountType.FIXED_AMOUNT) {
    return (discountValue / 100).toFixed(2);
  }
  return '';
}

export function PromoManagerModal({
  api,
  promos,
  groups,
  targets,
  onClose,
  onPromosChanged,
  onNotify,
}: PromoManagerModalProps) {
  const vendors = Array.from(
    new Set([
      ...groups.map((g) => g.vendorSlug),
      ...targets.map((t) => t.vendorSlug),
      'cstserver',
    ]),
  );

  const [editingId, setEditingId] = useState<string | null>(null);
  const [scopeType, setScopeType] = useState<PromoScopeType>(PromoScopeType.VENDOR);
  const [vendorSlug, setVendorSlug] = useState<string>(vendors[0] ?? 'cstserver');
  const [groupId, setGroupId] = useState<string>(groups[0]?.id ?? '');
  const [targetId, setTargetId] = useState<string>(targets[0]?.id ?? '');
  const [code, setCode] = useState('');
  const [discountType, setDiscountType] = useState<PromoDiscountType | ''>('');
  const [discountValueInput, setDiscountValueInput] = useState('');
  const [discountLabel, setDiscountLabel] = useState('');
  const [notes, setNotes] = useState('');
  const [expiresAtInput, setExpiresAtInput] = useState('');
  const [enabled, setEnabled] = useState(true);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const selectedTarget = useMemo(
    () => targets.find((t) => t.id === targetId) ?? null,
    [targets, targetId],
  );
  const selectedGroup = useMemo(
    () => groups.find((g) => g.id === groupId) ?? null,
    [groups, groupId],
  );

  const fetchTargetPage = useCallback(
    async ({ q, offset, limit }: { q: string; offset: number; limit: number }) => {
      const needle = q.trim().toLowerCase();
      try {
        const res = await api.listTargetsPage({ q: q || undefined, offset, limit });
        const hasValidShape =
          Array.isArray(res.items) &&
          res.items.length <= limit &&
          res.items.every(
            (item) => typeof item?.id === 'string' && typeof item?.externalPid === 'string',
          );
        if (hasValidShape) {
          return {
            items: res.items.map(toTargetComboboxItem),
            total: res.total,
          };
        }
      } catch {
        // Fallback to locally loaded targets list if backend pagination is unavailable
      }
      const localFiltered = targets.filter((t) => {
        if (!needle) {
          return true;
        }
        return [
          t.name,
          t.externalPid,
          t.externalGid,
          t.regionCode,
          formatRegionLabel(t.regionCode),
          t.vendorSlug,
        ]
          .join(' ')
          .toLowerCase()
          .includes(needle);
      });
      return {
        items: localFiltered.slice(offset, offset + limit).map(toTargetComboboxItem),
        total: localFiltered.length,
      };
    },
    [api, targets],
  );

  const fetchGroupPage = useCallback(
    async ({ q, offset, limit }: { q: string; offset: number; limit: number }) => {
      const needle = q.trim().toLowerCase();
      try {
        const res = await api.listGroupsPage({ q: q || undefined, offset, limit });
        const hasValidShape =
          Array.isArray(res.items) &&
          res.items.length <= limit &&
          res.items.every(
            (item) => typeof item?.id === 'string' && typeof item?.externalGid === 'string',
          );
        if (hasValidShape) {
          return {
            items: res.items.map(toGroupComboboxItem),
            total: res.total,
          };
        }
      } catch {
        // Fallback to locally loaded groups list
      }
      const localFiltered = groups.filter((g) => {
        if (!needle) {
          return true;
        }
        return [
          g.name,
          g.externalGid,
          g.regionCode,
          formatRegionLabel(g.regionCode),
          g.vendorSlug,
        ]
          .join(' ')
          .toLowerCase()
          .includes(needle);
      });
      return {
        items: localFiltered.slice(offset, offset + limit).map(toGroupComboboxItem),
        total: localFiltered.length,
      };
    },
    [api, groups],
  );

  const parsedNumericDiscount = useMemo((): {
    type: PromoDiscountType | null;
    value: number | null;
    error: string | null;
    autoLabel: string | null;
  } => {
    if (discountType === '') {
      return { type: null, value: null, error: null, autoLabel: null };
    }
    const raw = Number.parseFloat(discountValueInput.trim());
    if (!Number.isFinite(raw)) {
      return {
        type: discountType,
        value: null,
        error:
          discountType === PromoDiscountType.RATE
            ? '请输入 0.1 ~ 9.9 之间的几折数值（如 4 或 8.5）'
            : '请输入大于 0 的立减金额（如 2.00）',
        autoLabel: null,
      };
    }

    if (discountType === PromoDiscountType.RATE) {
      const bps = Math.round(raw * 1000);
      if (bps < MIN_PROMO_DISCOUNT_RATE_BPS || bps > MAX_PROMO_DISCOUNT_RATE_BPS) {
        return {
          type: discountType,
          value: null,
          error: '折扣几折必须在 0.1 ~ 9.9 之间（例如 4 折或 8.5 折）',
          autoLabel: null,
        };
      }
      return {
        type: PromoDiscountType.RATE,
        value: bps,
        error: null,
        autoLabel: formatPromoDiscountBadge(PromoDiscountType.RATE, bps),
      };
    }

    const cents = Math.round(raw * 100);
    if (cents <= 0) {
      return {
        type: discountType,
        value: null,
        error: '立减金额必须大于 0',
        autoLabel: null,
      };
    }
    return {
      type: PromoDiscountType.FIXED_AMOUNT,
      value: cents,
      error: null,
      autoLabel: formatPromoDiscountBadge(PromoDiscountType.FIXED_AMOUNT, cents),
    };
  }, [discountType, discountValueInput]);

  const previewOriginalCents =
    scopeType === PromoScopeType.TARGET && selectedTarget?.priceAmountCents != null
      ? selectedTarget.priceAmountCents
      : 1000;
  const previewCurrency =
    scopeType === PromoScopeType.TARGET && selectedTarget ? selectedTarget.priceCurrency : 'USD';
  const previewDiscountedCents =
    parsedNumericDiscount.type && parsedNumericDiscount.value !== null
      ? computeDiscountedPriceCents(
          previewOriginalCents,
          parsedNumericDiscount.type,
          parsedNumericDiscount.value,
        )
      : null;

  const resetForm = () => {
    setEditingId(null);
    setScopeType(PromoScopeType.VENDOR);
    setVendorSlug(vendors[0] ?? 'cstserver');
    setGroupId(groups[0]?.id ?? '');
    setTargetId(targets[0]?.id ?? '');
    setCode('');
    setDiscountType('');
    setDiscountValueInput('');
    setDiscountLabel('');
    setNotes('');
    setExpiresAtInput('');
    setEnabled(true);
    setError(null);
  };

  const startEdit = (promo: PromoCode) => {
    setEditingId(promo.id);
    setScopeType(promo.scopeType);
    setVendorSlug(promo.vendorSlug ?? vendors[0] ?? 'cstserver');
    setGroupId(promo.groupId ?? groups[0]?.id ?? '');
    setTargetId(promo.targetId ?? targets[0]?.id ?? '');
    setCode(promo.code);
    setDiscountType(promo.discountType ?? '');
    setDiscountValueInput(formatDiscountValueInput(promo.discountType, promo.discountValue));
    setDiscountLabel(promo.discountLabel);
    setNotes(promo.notes ?? '');
    setExpiresAtInput(toDatetimeLocalValue(promo.expiresAt));
    setEnabled(promo.enabled);
    setError(null);
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);

    const trimmedCode = code.trim();
    if (!trimmedCode) {
      setError('优惠码不能为空');
      return;
    }

    if (parsedNumericDiscount.error) {
      setError(parsedNumericDiscount.error);
      return;
    }

    const effectiveDiscountLabel =
      discountLabel.trim() || parsedNumericDiscount.autoLabel || '';
    if (!effectiveDiscountLabel) {
      setError('请填写折扣说明或设置折扣数值');
      return;
    }

    let expiresAtIso: string | null = null;
    if (expiresAtInput.trim()) {
      const parsed = Date.parse(expiresAtInput.trim());
      if (!Number.isFinite(parsed)) {
        setError('过期时间格式无效');
        return;
      }
      expiresAtIso = new Date(parsed).toISOString();
    }

    setSubmitting(true);
    try {
      if (editingId) {
        const editingPromo = promos.find((p) => p.id === editingId) ?? null;
        const hadNumericDiscount = Boolean(editingPromo?.discountType);
        const cmd: UpdatePromoCmd = {
          code: trimmedCode,
          discountLabel: effectiveDiscountLabel,
          notes: notes.trim() ? notes.trim() : null,
          expiresAt: expiresAtIso,
          enabled,
        };
        if (parsedNumericDiscount.type && parsedNumericDiscount.value !== null) {
          cmd.discountType = parsedNumericDiscount.type;
          cmd.discountValue = parsedNumericDiscount.value;
        } else if (hadNumericDiscount) {
          cmd.discountType = null;
          cmd.discountValue = null;
        }
        await api.updatePromo(editingId, cmd);
        onNotify('success', `已更新优惠码 ${trimmedCode}`);
      } else {
        const cmd: CreatePromoCmd = {
          scopeType,
          vendorSlug: scopeType === PromoScopeType.VENDOR ? vendorSlug.trim() || 'cstserver' : null,
          groupId: scopeType === PromoScopeType.GROUP ? groupId || null : null,
          targetId: scopeType === PromoScopeType.TARGET ? targetId || null : null,
          code: trimmedCode,
          discountLabel: effectiveDiscountLabel,
          notes: notes.trim() ? notes.trim() : null,
          expiresAt: expiresAtIso,
          enabled,
        };
        if (parsedNumericDiscount.type && parsedNumericDiscount.value !== null) {
          cmd.discountType = parsedNumericDiscount.type;
          cmd.discountValue = parsedNumericDiscount.value;
        }
        if (scopeType === PromoScopeType.GROUP && !cmd.groupId) {
          setError('请选择目标分组');
          setSubmitting(false);
          return;
        }
        if (scopeType === PromoScopeType.TARGET && !cmd.targetId) {
          setError('请选择目标套餐');
          setSubmitting(false);
          return;
        }
        await api.createPromo(cmd);
        onNotify('success', `已创建优惠码 ${trimmedCode}`);
      }
      await onPromosChanged();
      resetForm();
    } catch (err) {
      setError(err instanceof Error ? err.message : '操作失败');
    } finally {
      setSubmitting(false);
    }
  };

  const handleToggleEnabled = async (promo: PromoCode) => {
    try {
      await api.updatePromo(promo.id, { enabled: !promo.enabled });
      await onPromosChanged();
      onNotify('success', `优惠码 ${promo.code} 已${promo.enabled ? '停用' : '启用'}`);
    } catch (err) {
      onNotify('error', err instanceof Error ? err.message : '切换状态失败');
    }
  };

  const handleDelete = async (promo: PromoCode) => {
    try {
      await api.deletePromo(promo.id);
      if (editingId === promo.id) {
        resetForm();
      }
      await onPromosChanged();
      onNotify('success', `已删除优惠码 ${promo.code}`);
    } catch (err) {
      onNotify('error', err instanceof Error ? err.message : '删除优惠码失败');
    }
  };

  const describeScopeTarget = (promo: PromoCode): string => {
    if (promo.scopeType === PromoScopeType.VENDOR) {
      return promo.vendorSlug ?? 'unknown';
    }
    if (promo.scopeType === PromoScopeType.GROUP) {
      const grp = groups.find((g) => g.id === promo.groupId);
      return grp ? `${grp.name} (gid=${grp.externalGid})` : promo.groupId ?? '—';
    }
    const tgt = targets.find((t) => t.id === promo.targetId);
    return tgt ? tgt.name : promo.targetId ?? '—';
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="promo-manager-title"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/80 p-4 backdrop-blur-sm"
    >
      <div className="flex max-h-[90vh] w-full max-w-3xl flex-col overflow-hidden rounded-2xl border border-slate-800 bg-slate-900 shadow-2xl">
        <div className="flex items-center justify-between border-b border-slate-800 px-6 py-4">
          <div className="flex items-center gap-2">
            <Ticket className="h-5 w-5 text-amber-400" />
            <h2 id="promo-manager-title" className="text-base font-semibold text-white">
              三级优惠码管理 (厂商 / 分组 / 单品)
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭优惠码管理"
            className="rounded-lg p-1 text-slate-400 hover:bg-slate-800 hover:text-white"
          >
            <X className="h-5 w-5" />
          </button>
        </div>

        <div className="flex-1 space-y-5 overflow-y-auto p-6">
          <form
            noValidate
            onSubmit={(e) => void handleSubmit(e)}
            className="space-y-3 rounded-xl border border-slate-800 bg-slate-950/60 p-4"
          >
            <div className="flex items-center justify-between">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-300">
                {editingId ? '编辑优惠码' : '新增优惠码'}
              </h3>
              {editingId ? (
                <button
                  type="button"
                  onClick={resetForm}
                  className="text-xs text-slate-400 hover:text-white"
                >
                  取消编辑
                </button>
              ) : null}
            </div>

            {error ? (
              <div
                role="alert"
                className="flex items-start gap-2 rounded-lg border border-rose-500/40 bg-rose-500/10 p-2.5 text-xs text-rose-200"
              >
                <AlertCircle className="mt-0.5 h-4 w-4 shrink-0 text-rose-400" />
                <span>{error}</span>
              </div>
            ) : null}

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">作用域级别</span>
                <select
                  aria-label="优惠码作用域"
                  value={scopeType}
                  disabled={Boolean(editingId)}
                  onChange={(e) => setScopeType(e.target.value as PromoScopeType)}
                  className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-xs text-white disabled:opacity-60"
                >
                  <option value={PromoScopeType.VENDOR}>厂商全站 (vendor)</option>
                  <option value={PromoScopeType.GROUP}>分组通用 (group)</option>
                  <option value={PromoScopeType.TARGET}>单品专属 (target)</option>
                </select>
              </label>

              {scopeType === PromoScopeType.VENDOR ? (
                <label className="block space-y-1 text-xs">
                  <span className="text-slate-300">目标厂商 (vendorSlug)</span>
                  <select
                    aria-label="选择厂商"
                    value={vendorSlug}
                    disabled={Boolean(editingId)}
                    onChange={(e) => setVendorSlug(e.target.value)}
                    className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-xs text-white disabled:opacity-60"
                  >
                    {vendors.map((v) => (
                      <option key={v} value={v}>
                        {v}
                      </option>
                    ))}
                  </select>
                </label>
              ) : scopeType === PromoScopeType.GROUP ? (
                <div className="space-y-1 text-xs">
                  <span className="block text-slate-300">目标分组</span>
                  <AsyncPaginatedCombobox
                    label="分组"
                    ariaLabel="选择分组"
                    placeholder="请选择目标分组"
                    searchPlaceholder="搜索分组名 / GID / 国家地区..."
                    selectedId={groupId}
                    selectedFallback={selectedGroup ? toGroupComboboxItem(selectedGroup) : null}
                    disabled={Boolean(editingId)}
                    fetchPage={fetchGroupPage}
                    onSelect={setGroupId}
                  />
                </div>
              ) : (
                <div className="space-y-1 text-xs">
                  <span className="block text-slate-300">目标套餐</span>
                  <AsyncPaginatedCombobox
                    label="套餐"
                    ariaLabel="选择套餐"
                    placeholder="请选择目标套餐"
                    searchPlaceholder="搜索套餐名 / PID / GID / 国家地区..."
                    selectedId={targetId}
                    selectedFallback={selectedTarget ? toTargetComboboxItem(selectedTarget) : null}
                    disabled={Boolean(editingId)}
                    fetchPage={fetchTargetPage}
                    onSelect={setTargetId}
                  />
                </div>
              )}

              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">优惠码</span>
                <input
                  type="text"
                  value={code}
                  onChange={(e) => setCode(e.target.value)}
                  placeholder="例如 CSTSAVE20"
                  className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 font-mono text-xs text-white"
                />
              </label>

              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">折扣类型</span>
                <select
                  aria-label="折扣类型"
                  value={discountType}
                  onChange={(e) => {
                    const nextType = e.target.value as PromoDiscountType | '';
                    setDiscountType(nextType);
                    if (!nextType) {
                      setDiscountValueInput('');
                    }
                  }}
                  className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-xs text-white"
                >
                  <option value="">不设数值（仅文字说明）</option>
                  <option value={PromoDiscountType.RATE}>按几折（例如 4 折 / 8.5 折）</option>
                  <option value={PromoDiscountType.FIXED_AMOUNT}>立减固定金额（例如立减 $2.00）</option>
                </select>
              </label>

              {discountType === PromoDiscountType.RATE ? (
                <label className="block space-y-1 text-xs">
                  <span className="text-slate-300">折扣几折 (0.1 ~ 9.9 折)</span>
                  <input
                    type="number"
                    aria-label="折扣几折"
                    step="0.1"
                    min="0.1"
                    max="9.9"
                    value={discountValueInput}
                    onChange={(e) => setDiscountValueInput(e.target.value)}
                    placeholder="例如 4 或 8.5"
                    className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 font-mono text-xs text-white"
                  />
                  {previewDiscountedCents !== null && parsedNumericDiscount.autoLabel ? (
                    <span className="block text-[11px] text-emerald-300">
                      {parsedNumericDiscount.autoLabel}：原价{' '}
                      {formatCents(previewOriginalCents, previewCurrency)} → 折后{' '}
                      {formatCents(previewDiscountedCents, previewCurrency)}
                    </span>
                  ) : null}
                </label>
              ) : discountType === PromoDiscountType.FIXED_AMOUNT ? (
                <label className="block space-y-1 text-xs">
                  <span className="text-slate-300">立减金额 ({previewCurrency})</span>
                  <input
                    type="number"
                    aria-label="立减金额"
                    step="0.01"
                    min="0.01"
                    value={discountValueInput}
                    onChange={(e) => setDiscountValueInput(e.target.value)}
                    placeholder="例如 2.00"
                    className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 font-mono text-xs text-white"
                  />
                  {previewDiscountedCents !== null && parsedNumericDiscount.autoLabel ? (
                    <span className="block text-[11px] text-emerald-300">
                      {parsedNumericDiscount.autoLabel}：原价{' '}
                      {formatCents(previewOriginalCents, previewCurrency)} → 折后{' '}
                      {formatCents(previewDiscountedCents, previewCurrency)}
                    </span>
                  ) : null}
                </label>
              ) : null}

              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">
                  折扣说明
                  {discountType ? '（可选，留空按上方数值自动生成）' : ''}
                </span>
                <input
                  type="text"
                  value={discountLabel}
                  onChange={(e) => setDiscountLabel(e.target.value)}
                  placeholder="例如 循环 8 折 / 首月立减 $2"
                  className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-xs text-white"
                />
              </label>

              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">备注（可选）</span>
                <input
                  type="text"
                  value={notes}
                  onChange={(e) => setNotes(e.target.value)}
                  placeholder="适用周期或限制条件"
                  className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-xs text-white"
                />
              </label>

              <label className="block space-y-1 text-xs">
                <span className="text-slate-300">过期时间（可选，留空长期有效）</span>
                <input
                  type="datetime-local"
                  value={expiresAtInput}
                  onChange={(e) => setExpiresAtInput(e.target.value)}
                  className="w-full rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-xs text-white"
                />
              </label>
            </div>

            <div className="flex items-center justify-between pt-1">
              <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-200">
                <input
                  type="checkbox"
                  checked={enabled}
                  onChange={(e) => setEnabled(e.target.checked)}
                  className="h-4 w-4 rounded border-slate-600 bg-slate-900 text-emerald-500"
                />
                立即启用
              </label>
              <button
                type="submit"
                disabled={submitting}
                className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-600 px-3.5 py-2 text-xs font-semibold text-white hover:bg-emerald-500 disabled:opacity-50"
              >
                {editingId ? <Save className="h-3.5 w-3.5" /> : <Plus className="h-3.5 w-3.5" />}
                {submitting ? '提交中...' : editingId ? '保存更新' : '添加优惠码'}
              </button>
            </div>
          </form>

          <div className="space-y-2">
            <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400">
              已有优惠码 ({promos.length})
            </h3>

            {promos.length === 0 ? (
              <div className="rounded-xl border border-slate-800 bg-slate-950/40 p-6 text-center text-xs text-slate-400">
                暂无优惠码记录。
              </div>
            ) : (
              <div className="divide-y divide-slate-800 overflow-hidden rounded-xl border border-slate-800 bg-slate-950/40">
                {promos.map((promo) => {
                  const active = isPromoActiveAt(promo.expiresAt, promo.enabled);
                  const numericBadge = formatPromoDiscountBadge(
                    promo.discountType,
                    promo.discountValue,
                  );
                  return (
                    <div
                      key={promo.id}
                      className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 text-xs"
                    >
                      <div className="min-w-0 space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="rounded bg-amber-500/20 px-1.5 py-0.5 text-[10px] font-medium text-amber-300">
                            {getPromoScopeLabel(promo.scopeType)}
                          </span>
                          <code className="font-mono font-bold text-white">{promo.code}</code>
                          {numericBadge ? (
                            <span className="rounded bg-emerald-500/20 px-1.5 py-0.5 text-[10px] font-semibold text-emerald-300">
                              {numericBadge}
                            </span>
                          ) : null}
                          <span className="text-amber-300">{promo.discountLabel}</span>
                          <span
                            className={`rounded-full px-2 py-0.5 text-[10px] ${
                              active
                                ? 'bg-emerald-500/15 text-emerald-300'
                                : 'bg-slate-800 text-slate-400'
                            }`}
                          >
                            {!promo.enabled ? '已停用' : active ? '生效中' : '已过期'}
                          </span>
                        </div>
                        <div className="text-[11px] text-slate-400">
                          适用: {describeScopeTarget(promo)}
                          {promo.expiresAt ? ` · 过期: ${formatTimestamp(promo.expiresAt)}` : ''}
                          {promo.notes ? ` · ${promo.notes}` : ''}
                        </div>
                      </div>

                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => void handleToggleEnabled(promo)}
                          className="rounded-md border border-slate-700 bg-slate-800 px-2 py-1 text-[11px] text-slate-200 hover:bg-slate-700"
                        >
                          {promo.enabled ? '停用' : '启用'}
                        </button>
                        <button
                          type="button"
                          onClick={() => startEdit(promo)}
                          className="rounded-md border border-slate-700 bg-slate-800 px-2 py-1 text-[11px] text-slate-200 hover:bg-slate-700"
                        >
                          编辑
                        </button>
                        <button
                          type="button"
                          aria-label={`删除优惠码 ${promo.code}`}
                          onClick={() => void handleDelete(promo)}
                          className="rounded-md border border-rose-500/30 bg-rose-500/10 p-1 text-rose-300 hover:bg-rose-500/20"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
