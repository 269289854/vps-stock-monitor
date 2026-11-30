import {
  Activity,
  Bell,
  Compass,
  LogOut,
  Mail,
  Radio,
  RefreshCw,
  Server,
  Ticket,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { useAuth } from '../auth/AuthProvider';
import { AlertsPanel } from '../components/AlertsPanel';
import {
  type DashboardFilters,
  FilterBar,
  INITIAL_FILTERS,
  type ViewMode,
} from '../components/FilterBar';
import { GroupView } from '../components/GroupView';
import { PromoManagerModal } from '../components/PromoManagerModal';
import { SmtpSettingsModal } from '../components/SmtpSettingsModal';
import { TargetCard } from '../components/TargetCard';
import { TargetEditModal } from '../components/TargetEditModal';
import { TargetHistoryDrawer } from '../components/TargetHistoryDrawer';
import { type ToastItem, ToastViewport } from '../components/Toast';
import { useSse } from '../hooks/useSse';
import type {
  AuditLogEntry,
  MonitorEvent,
  MonitorGroup,
  PromoCode,
  TargetView,
  UpdateTargetCmd,
} from '../types/api';
import { StockStatus } from '../types/enums';
import { formatRegionLabel, formatTimestamp, isTargetAllTimeLow } from '../utils/format';

export function DashboardPage() {
  const {
    api,
    user,
    accessToken,
    serverBaseUrl,
    fetchImpl,
    refreshAccessToken,
    markForbidden,
    logout,
  } = useAuth();

  const [groups, setGroups] = useState<MonitorGroup[]>([]);
  const [targets, setTargets] = useState<TargetView[]>([]);
  const [promos, setPromos] = useState<PromoCode[]>([]);
  const [alerts, setAlerts] = useState<AuditLogEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);

  const [filters, setFilters] = useState<DashboardFilters>(INITIAL_FILTERS);
  const [viewMode, setViewMode] = useState<ViewMode>('group');
  const [showAlerts, setShowAlerts] = useState(false);

  const [probingAll, setProbingAll] = useState(false);
  const [probingGroupId, setProbingGroupId] = useState<string | null>(null);
  const [discovering, setDiscovering] = useState(false);

  const [editingTarget, setEditingTarget] = useState<TargetView | null>(null);
  const [historyTarget, setHistoryTarget] = useState<TargetView | null>(null);
  const [showPromoModal, setShowPromoModal] = useState(false);
  const [showSmtpModal, setShowSmtpModal] = useState(false);

  const [toasts, setToasts] = useState<ToastItem[]>([]);

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const notify = useCallback(
    (variant: 'success' | 'error' | 'info', message: string) => {
      const id = `${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      setToasts((prev) => [...prev.slice(-4), { id, variant, message }]);
      setTimeout(() => {
        dismissToast(id);
      }, 4500);
    },
    [dismissToast],
  );

  const fetchDashboardData = useCallback(async () => {
    setLoadError(null);
    try {
      const [groupsRes, targetsRes, promosRes, alertsRes] = await Promise.all([
        api.listGroups(),
        api.listTargets(),
        api.listPromos().catch(() => [] as PromoCode[]),
        api.listAlerts().catch(() => [] as AuditLogEntry[]),
      ]);
      setGroups(groupsRes);
      setTargets(targetsRes);
      setPromos(promosRes);
      setAlerts(alertsRes);
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : '加载监控数据失败');
    } finally {
      setLoading(false);
    }
  }, [api]);

  const refreshPromosAndTargets = useCallback(async () => {
    const [targetsRes, promosRes] = await Promise.all([api.listTargets(), api.listPromos()]);
    setTargets(targetsRes);
    setPromos(promosRes);
  }, [api]);

  const refreshAlerts = useCallback(async () => {
    try {
      const next = await api.listAlerts();
      setAlerts(next);
    } catch (err) {
      notify('error', err instanceof Error ? err.message : '刷新告警记录失败');
    }
  }, [api, notify]);

  useEffect(() => {
    void fetchDashboardData();
  }, [fetchDashboardData]);

  const handleSseEvent = useCallback(
    (evt: MonitorEvent) => {
      const labelMap: Record<string, string> = {
        stock_changed: '库存状态发生变化',
        price_changed: '检测到价格波动',
        probe_failed: '分组探测出现异常',
        probe_recovered: '分组探测已恢复',
        group_synced: '目录分组已同步',
      };
      notify('info', `实时事件: ${labelMap[evt.kind] ?? evt.kind} (${evt.vendorSlug})`);
      void fetchDashboardData();
    },
    [fetchDashboardData, notify],
  );

  const sse = useSse({
    enabled: true,
    baseUrl: serverBaseUrl,
    accessToken,
    refreshAccessToken,
    fetchImpl,
    onEvent: handleSseEvent,
    onForbidden: (status) => {
      markForbidden({ message: `实时事件流权限被拒绝 (${status})` });
    },
  });

  const handleTriggerFullProbe = async () => {
    setProbingAll(true);
    try {
      const summary = await api.triggerProbes();
      const detail =
        typeof summary?.probedGroups === 'number'
          ? `（探测 ${summary.probedGroups} 组，更新 ${summary.updatedGroups ?? 0} 组${
              summary.failedGroups ? `，失败 ${summary.failedGroups} 组` : ''
            }）`
          : '';
      notify('success', `已触发全量分组探测${detail}，正在刷新数据...`);
      await fetchDashboardData();
    } catch (err) {
      notify('error', err instanceof Error ? err.message : '触发全量探测失败');
    } finally {
      setProbingAll(false);
    }
  };

  const handleTriggerGroupProbe = async (groupId: string) => {
    setProbingGroupId(groupId);
    try {
      const summary = await api.triggerProbes(groupId);
      const detail =
        typeof summary?.probedGroups === 'number'
          ? `（更新 ${summary.updatedGroups ?? 0}，未变 ${summary.unchangedGroups ?? 0}${
              summary.failedGroups ? `，失败 ${summary.failedGroups}` : ''
            }）`
          : '';
      notify('success', `已触发分组即时探测${detail}`);
      await fetchDashboardData();
    } catch (err) {
      notify('error', err instanceof Error ? err.message : '触发分组探测失败');
    } finally {
      setProbingGroupId(null);
    }
  };

  const handleTriggerDiscovery = async () => {
    setDiscovering(true);
    try {
      const summary = await api.triggerDiscovery();
      const detail =
        typeof summary?.groupsDiscovered === 'number'
          ? `（扫描 ${summary.vendorsScanned ?? 0} 个厂商，发现 ${summary.groupsDiscovered} 个分组）`
          : '';
      notify('success', `已完成目录自发现同步${detail}`);
      await fetchDashboardData();
    } catch (err) {
      notify('error', err instanceof Error ? err.message : '目录自发现失败');
    } finally {
      setDiscovering(false);
    }
  };

  const handleSaveTarget = async (targetId: string, cmd: UpdateTargetCmd) => {
    const updated = await api.updateTarget(targetId, cmd);
    setTargets((prev) =>
      prev.map((item) =>
        item.id === targetId
          ? {
              ...item,
              ...updated,
            }
          : item,
      ),
    );
    notify('success', '套餐监控配置已更新');
  };

  const handleQuickUpdateTarget = async (targetId: string, cmd: UpdateTargetCmd) => {
    try {
      const updated = await api.updateTarget(targetId, cmd);
      setTargets((prev) =>
        prev.map((item) =>
          item.id === targetId
            ? {
                ...item,
                ...updated,
              }
            : item,
        ),
      );
      if (cmd.restockAlertEnabled !== undefined) {
        notify(
          'success',
          `${cmd.restockAlertEnabled ? '已开启' : '已关闭'}「${updated.name}」到货通知`,
        );
      } else if (cmd.priceAlertEnabled !== undefined) {
        notify(
          'success',
          `${cmd.priceAlertEnabled ? '已开启' : '已关闭'}「${updated.name}」降价通知`,
        );
      } else {
        notify('success', '套餐监控配置已更新');
      }
    } catch (err) {
      notify('error', err instanceof Error ? err.message : '更新通知配置失败');
      throw err;
    }
  };

  const vendors = useMemo(
    () =>
      Array.from(
        new Set([...groups.map((g) => g.vendorSlug), ...targets.map((t) => t.vendorSlug)]),
      ).sort(),
    [groups, targets],
  );

  const regions = useMemo(
    () =>
      Array.from(
        new Set([...groups.map((g) => g.regionCode), ...targets.map((t) => t.regionCode)]),
      )
        .filter(Boolean)
        .sort((a, b) => formatRegionLabel(a).localeCompare(formatRegionLabel(b), 'zh-CN')),
    [groups, targets],
  );

  const tags = useMemo(
    () =>
      Array.from(new Set(targets.flatMap((t) => t.customTags)))
        .filter(Boolean)
        .sort(),
    [targets],
  );

  const groupNameMap = useMemo(
    () => new Map(groups.map((g) => [g.id, g.name])),
    [groups],
  );

  const filteredTargets = useMemo(() => {
    const keyword = filters.q.trim().toLowerCase();
    return targets.filter((t) => {
      if (filters.vendorSlug && t.vendorSlug !== filters.vendorSlug) {
        return false;
      }
      if (filters.groupId && t.groupId !== filters.groupId) {
        return false;
      }
      if (filters.regionCode && t.regionCode !== filters.regionCode) {
        return false;
      }
      if (filters.routeType && !t.routeTypes.includes(filters.routeType)) {
        return false;
      }
      if (filters.chinaOptimized && !t.chinaOptimized) {
        return false;
      }
      if (filters.stockStatus && t.stockStatus !== filters.stockStatus) {
        return false;
      }
      if (filters.tag && !t.customTags.includes(filters.tag)) {
        return false;
      }
      if (filters.quick === 'out_of_stock' && t.stockStatus !== StockStatus.OUT_OF_STOCK) {
        return false;
      }
      if (filters.quick === 'watched' && !t.restockAlertEnabled && !t.priceAlertEnabled) {
        return false;
      }
      if (filters.quick === 'all_time_low' && !isTargetAllTimeLow(t)) {
        return false;
      }
      if (keyword) {
        const haystack = [
          t.name,
          t.vendorSlug,
          t.externalGid,
          t.externalPid,
          t.regionCode,
          formatRegionLabel(t.regionCode),
          ...t.specs,
          ...t.customTags,
          ...t.routeTypes,
        ]
          .join(' ')
          .toLowerCase();
        if (!haystack.includes(keyword)) {
          return false;
        }
      }
      return true;
    });
  }, [filters, targets]);

  const stats = useMemo(() => {
    const inStock = targets.filter((t) => t.stockStatus === StockStatus.IN_STOCK).length;
    const outOfStock = targets.filter((t) => t.stockStatus === StockStatus.OUT_OF_STOCK).length;
    const allTimeLow = targets.filter((t) => isTargetAllTimeLow(t)).length;
    const failingGroups = groups.filter((g) => g.consecutiveFailures > 0).length;
    return {
      total: targets.length,
      inStock,
      outOfStock,
      allTimeLow,
      failingGroups,
    };
  }, [groups, targets]);

  const sseBadgeMeta = {
    idle: { label: 'SSE 未连接', cls: 'border-slate-700 bg-slate-800 text-slate-300' },
    connecting: { label: 'SSE 连接中', cls: 'border-sky-500/40 bg-sky-500/15 text-sky-300' },
    connected: {
      label: 'SSE 实时推送正常',
      cls: 'border-emerald-500/40 bg-emerald-500/15 text-emerald-300',
    },
    reconnecting: {
      label: `SSE 重连中 (${sse.reconnectCount})`,
      cls: 'border-amber-500/40 bg-amber-500/15 text-amber-300',
    },
    error: { label: 'SSE 连接异常', cls: 'border-rose-500/40 bg-rose-500/15 text-rose-300' },
  }[sse.status];

  return (
    <div className="min-h-screen bg-slate-950 text-slate-100">
      {/* Top Navbar */}
      <header className="sticky top-0 z-30 border-b border-slate-800/80 bg-slate-950/90 backdrop-blur">
        <div className="mx-auto flex max-w-7xl flex-wrap items-center justify-between gap-3 px-4 py-3 sm:px-6">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-emerald-500/15 text-emerald-400 ring-1 ring-emerald-500/30">
              <Server className="h-5 w-5" />
            </div>
            <div>
              <h1 className="text-base font-bold tracking-tight text-white">VPS Stock Monitor</h1>
              <div className="flex flex-wrap items-center gap-2 text-[11px] text-slate-400">
                <span
                  data-testid="sse-status-badge"
                  className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 ${sseBadgeMeta.cls}`}
                >
                  <Radio className="h-3 w-3" />
                  {sseBadgeMeta.label}
                </span>
                {sse.lastHeartbeatAt ? (
                  <span>心跳: {formatTimestamp(sse.lastHeartbeatAt)}</span>
                ) : null}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={probingAll}
              onClick={() => void handleTriggerFullProbe()}
              className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-600 px-3 py-1.5 text-xs font-semibold text-white transition hover:bg-emerald-500 disabled:opacity-50"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${probingAll ? 'animate-spin' : ''}`} />
              {probingAll ? '探测中...' : '全量探测'}
            </button>

            <button
              type="button"
              disabled={discovering}
              onClick={() => void handleTriggerDiscovery()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-medium text-slate-200 transition hover:bg-slate-700 disabled:opacity-50"
            >
              <Compass className={`h-3.5 w-3.5 ${discovering ? 'animate-spin' : ''}`} />
              目录发现
            </button>

            <button
              type="button"
              onClick={() => setShowPromoModal(true)}
              className="inline-flex items-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-1.5 text-xs font-medium text-amber-200 transition hover:bg-amber-500/20"
            >
              <Ticket className="h-3.5 w-3.5" />
              优惠码管理
            </button>

            <button
              type="button"
              onClick={() => setShowSmtpModal(true)}
              className="inline-flex items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-800 px-3 py-1.5 text-xs font-medium text-slate-200 transition hover:bg-slate-700"
            >
              <Mail className="h-3.5 w-3.5" />
              SMTP 设置
            </button>

            <button
              type="button"
              aria-pressed={showAlerts}
              onClick={() => setShowAlerts((prev) => !prev)}
              className={`inline-flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-xs font-medium transition ${
                showAlerts
                  ? 'border-sky-500/50 bg-sky-500/20 text-sky-200'
                  : 'border-slate-700 bg-slate-800 text-slate-200 hover:bg-slate-700'
              }`}
            >
              <Bell className="h-3.5 w-3.5" />
              告警记录 ({alerts.length})
            </button>

            <div className="flex items-center gap-2 border-l border-slate-800 pl-2">
              <span className="hidden text-xs text-slate-300 sm:inline">
                {user?.displayName || user?.email || user?.oidcSub || 'Admin'}
              </span>
              <button
                type="button"
                onClick={logout}
                title="退出登录"
                className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-900 px-2.5 py-1.5 text-xs text-slate-300 hover:bg-slate-800 hover:text-white"
              >
                <LogOut className="h-3.5 w-3.5" />
                退出
              </button>
            </div>
          </div>
        </div>
      </header>

      <main className="mx-auto max-w-7xl space-y-5 px-4 py-6 sm:px-6">
        {/* KPI Strip */}
        <section
          aria-label="监控概览"
          className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5"
        >
          <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-3.5">
            <div className="text-xs text-slate-400">监控套餐总数</div>
            <div className="mt-1 text-xl font-bold text-white">{stats.total}</div>
          </div>
          <div className="rounded-xl border border-emerald-500/20 bg-emerald-500/5 p-3.5">
            <div className="text-xs text-emerald-300/80">当前有货</div>
            <div className="mt-1 text-xl font-bold text-emerald-300">{stats.inStock}</div>
          </div>
          <div className="rounded-xl border border-rose-500/20 bg-rose-500/5 p-3.5">
            <div className="text-xs text-rose-300/80">缺货盯防</div>
            <div className="mt-1 text-xl font-bold text-rose-300">{stats.outOfStock}</div>
          </div>
          <div className="rounded-xl border border-amber-500/20 bg-amber-500/5 p-3.5">
            <div className="text-xs text-amber-300/80">处于史低价格</div>
            <div className="mt-1 text-xl font-bold text-amber-300">{stats.allTimeLow}</div>
          </div>
          <div className="rounded-xl border border-slate-800 bg-slate-900/60 p-3.5">
            <div className="text-xs text-slate-400">异常分组数</div>
            <div
              className={`mt-1 text-xl font-bold ${
                stats.failingGroups > 0 ? 'text-rose-300' : 'text-slate-200'
              }`}
            >
              {stats.failingGroups}
            </div>
          </div>
        </section>

        {showAlerts ? (
          <AlertsPanel alerts={alerts} onRefresh={() => void refreshAlerts()} />
        ) : null}

        {loadError ? (
          <div
            role="alert"
            className="flex items-center justify-between gap-3 rounded-xl border border-rose-500/40 bg-rose-500/10 p-4 text-sm text-rose-200"
          >
            <span>{loadError}</span>
            <button
              type="button"
              onClick={() => void fetchDashboardData()}
              className="rounded-lg border border-rose-400/40 bg-rose-500/20 px-3 py-1 text-xs font-medium hover:bg-rose-500/30"
            >
              重试
            </button>
          </div>
        ) : null}

        <FilterBar
          filters={filters}
          onChange={setFilters}
          onReset={() => setFilters(INITIAL_FILTERS)}
          viewMode={viewMode}
          onViewModeChange={setViewMode}
          vendors={vendors}
          groups={groups}
          regions={regions}
          tags={tags}
          totalCount={targets.length}
          filteredCount={filteredTargets.length}
        />

        {loading ? (
          <div className="flex h-48 items-center justify-center gap-2 rounded-2xl border border-slate-800 bg-slate-900/50 text-sm text-slate-400">
            <Activity className="h-5 w-5 animate-pulse text-emerald-400" />
            正在加载监控套餐与分组数据...
          </div>
        ) : viewMode === 'group' ? (
          <GroupView
            groups={groups}
            targets={filteredTargets}
            allPromos={promos}
            probingGroupId={probingGroupId}
            onProbeGroup={(gid) => void handleTriggerGroupProbe(gid)}
            onEditTarget={setEditingTarget}
            onOpenHistory={setHistoryTarget}
            onQuickUpdateTarget={handleQuickUpdateTarget}
            onNotify={notify}
          />
        ) : filteredTargets.length === 0 ? (
          <div
            data-testid="card-view"
            className="rounded-2xl border border-slate-800 bg-slate-900/50 p-10 text-center text-sm text-slate-400"
          >
            没有符合当前筛选条件的监控套餐。
          </div>
        ) : (
          <div
            data-testid="card-view"
            className="grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3"
          >
            {filteredTargets.map((target) => (
              <TargetCard
                key={target.id}
                target={target}
                groupName={groupNameMap.get(target.groupId)}
                allPromos={promos}
                onEdit={setEditingTarget}
                onOpenHistory={setHistoryTarget}
                onQuickUpdate={handleQuickUpdateTarget}
                onNotify={notify}
              />
            ))}
          </div>
        )}
      </main>

      {editingTarget ? (
        <TargetEditModal
          target={editingTarget}
          onClose={() => setEditingTarget(null)}
          onSave={handleSaveTarget}
        />
      ) : null}

      {historyTarget ? (
        <TargetHistoryDrawer
          target={historyTarget}
          api={api}
          onClose={() => setHistoryTarget(null)}
        />
      ) : null}

      {showPromoModal ? (
        <PromoManagerModal
          api={api}
          promos={promos}
          groups={groups}
          targets={targets}
          onClose={() => setShowPromoModal(false)}
          onPromosChanged={refreshPromosAndTargets}
          onNotify={notify}
        />
      ) : null}

      {showSmtpModal ? (
        <SmtpSettingsModal
          api={api}
          onClose={() => setShowSmtpModal(false)}
          onNotify={notify}
        />
      ) : null}

      <ToastViewport toasts={toasts} onDismiss={dismissToast} />
    </div>
  );
}
