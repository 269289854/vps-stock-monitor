import { AlertTriangle, CheckCircle2, RefreshCw } from 'lucide-react';
import type { MonitorGroup, PromoCode, TargetView, UpdateTargetCmd } from '../types/api';
import { StockStatus } from '../types/enums';
import { formatRegionLabel, formatTimestamp, getRouteTypeLabel } from '../utils/format';
import { TargetCard } from './TargetCard';

export interface GroupViewProps {
  groups: readonly MonitorGroup[];
  targets: readonly TargetView[];
  allPromos?: readonly PromoCode[];
  probingGroupId: string | null;
  onProbeGroup: (groupId: string) => void;
  onEditTarget: (target: TargetView) => void;
  onOpenHistory: (target: TargetView) => void;
  onQuickUpdateTarget?: (targetId: string, cmd: UpdateTargetCmd) => Promise<void>;
  onNotify: (variant: 'success' | 'error' | 'info', message: string) => void;
}

export function GroupView({
  groups,
  targets,
  allPromos,
  probingGroupId,
  onProbeGroup,
  onEditTarget,
  onOpenHistory,
  onQuickUpdateTarget,
  onNotify,
}: GroupViewProps) {
  const targetsByGroup = new Map<string, TargetView[]>();
  for (const target of targets) {
    const list = targetsByGroup.get(target.groupId) ?? [];
    list.push(target);
    targetsByGroup.set(target.groupId, list);
  }

  const groupMap = new Map(groups.map((g) => [g.id, g]));
  const orderedGroups: Array<{ group: MonitorGroup | null; items: TargetView[]; key: string }> = [];

  for (const group of groups) {
    const items = targetsByGroup.get(group.id) ?? [];
    if (items.length > 0) {
      orderedGroups.push({ group, items, key: group.id });
    }
  }

  // Include orphan targets whose group wasn't in `groups`
  for (const [gid, items] of targetsByGroup.entries()) {
    if (!groupMap.has(gid)) {
      orderedGroups.push({ group: null, items, key: gid });
    }
  }

  if (orderedGroups.length === 0) {
    return (
      <div className="rounded-2xl border border-slate-800 bg-slate-900/50 p-10 text-center text-sm text-slate-400">
        没有符合当前筛选条件的监控套餐。
      </div>
    );
  }

  return (
    <div className="space-y-6" data-testid="group-view">
      {orderedGroups.map(({ group, items, key }) => {
        const inStockCount = items.filter((t) => t.stockStatus === StockStatus.IN_STOCK).length;
        const outOfStockCount = items.filter(
          (t) => t.stockStatus === StockStatus.OUT_OF_STOCK,
        ).length;
        const hasFailures = group ? group.consecutiveFailures > 0 : false;
        const isProbing = group ? probingGroupId === group.id : false;

        return (
          <section
            key={key}
            aria-label={group ? `分组 ${group.name}` : `分组 ${key}`}
            className="space-y-3 rounded-2xl border border-slate-800 bg-slate-900/40 p-4"
          >
            <header className="flex flex-wrap items-center justify-between gap-3 border-b border-slate-800/80 pb-3">
              <div className="space-y-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-base font-semibold text-white">
                    {group ? group.name : `未关联分组 (${key})`}
                  </h2>
                  {group ? (
                    <span className="rounded bg-slate-800 px-2 py-0.5 font-mono text-[11px] text-slate-300">
                      {group.vendorSlug} · gid={group.externalGid} · {formatRegionLabel(group.regionCode)}
                    </span>
                  ) : null}
                  {group?.chinaOptimized ? (
                    <span className="rounded bg-emerald-500/15 px-2 py-0.5 text-[11px] text-emerald-300">
                      中国优化
                    </span>
                  ) : null}
                  {group?.routeTypes.map((route) => (
                    <span
                      key={route}
                      className="rounded bg-indigo-500/15 px-2 py-0.5 text-[11px] text-indigo-300"
                    >
                      {getRouteTypeLabel(route)}
                    </span>
                  ))}
                </div>

                <div className="flex flex-wrap items-center gap-3 text-xs text-slate-400">
                  <span>
                    库存: <strong className="text-emerald-300">{inStockCount} 有货</strong> /{' '}
                    <strong className="text-rose-300">{outOfStockCount} 缺货</strong> (共{' '}
                    {items.length} 款)
                  </span>
                  {group ? (
                    <span>上次探测: {formatTimestamp(group.lastProbedAt)}</span>
                  ) : null}
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                {group ? (
                  hasFailures ? (
                    <span
                      title={group.lastError ?? undefined}
                      className="inline-flex items-center gap-1.5 rounded-full border border-rose-500/40 bg-rose-500/15 px-2.5 py-1 text-xs font-medium text-rose-300"
                    >
                      <AlertTriangle className="h-3.5 w-3.5" />
                      连续失败 {group.consecutiveFailures} 次
                    </span>
                  ) : (
                    <span className="inline-flex items-center gap-1 rounded-full border border-emerald-500/30 bg-emerald-500/10 px-2.5 py-1 text-xs text-emerald-300">
                      <CheckCircle2 className="h-3.5 w-3.5" />
                      探测正常
                    </span>
                  )
                ) : null}

                {group ? (
                  <button
                    type="button"
                    disabled={isProbing}
                    onClick={() => onProbeGroup(group.id)}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-medium text-slate-200 transition hover:bg-slate-700 disabled:opacity-50"
                  >
                    <RefreshCw className={`h-3.5 w-3.5 ${isProbing ? 'animate-spin' : ''}`} />
                    {isProbing ? '探测中...' : '探测此组'}
                  </button>
                ) : null}
              </div>
            </header>

            {group?.lastError && hasFailures ? (
              <p className="rounded-lg border border-rose-500/30 bg-rose-500/10 px-3 py-1.5 text-xs text-rose-200">
                最近错误: {group.lastError}
              </p>
            ) : null}

            <div className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
              {items.map((target) => (
                <TargetCard
                  key={target.id}
                  target={target}
                  groupName={group?.name}
                  allPromos={allPromos}
                  onEdit={onEditTarget}
                  onOpenHistory={onOpenHistory}
                  onQuickUpdate={onQuickUpdateTarget}
                  onNotify={onNotify}
                />
              ))}
            </div>
          </section>
        );
      })}
    </div>
  );
}
