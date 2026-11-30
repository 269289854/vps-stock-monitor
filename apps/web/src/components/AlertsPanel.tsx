import { Bell, RefreshCw } from 'lucide-react';
import type { AuditLogEntry } from '../types/api';
import { formatTimestamp } from '../utils/format';

export interface AlertsPanelProps {
  alerts: readonly AuditLogEntry[];
  loading?: boolean;
  onRefresh: () => void;
}

export function AlertsPanel({ alerts, loading, onRefresh }: AlertsPanelProps) {
  return (
    <section
      aria-label="最近告警与审计记录"
      className="space-y-3 rounded-2xl border border-slate-800 bg-slate-900/60 p-4"
    >
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <Bell className="h-4 w-4 text-amber-400" />
          <h2 className="text-sm font-semibold text-white">最近告警投递与审计记录</h2>
          <span className="rounded-full bg-slate-800 px-2 py-0.5 text-[11px] text-slate-300">
            {alerts.length}
          </span>
        </div>
        <button
          type="button"
          onClick={onRefresh}
          disabled={loading}
          className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800 px-2.5 py-1 text-xs text-slate-300 hover:bg-slate-700 disabled:opacity-50"
        >
          <RefreshCw className={`h-3 w-3 ${loading ? 'animate-spin' : ''}`} />
          刷新告警
        </button>
      </div>

      {alerts.length === 0 ? (
        <p className="rounded-xl border border-slate-800/80 bg-slate-950/50 p-4 text-center text-xs text-slate-400">
          暂无最近告警投递记录。
        </p>
      ) : (
        <div className="max-h-72 divide-y divide-slate-800 overflow-y-auto rounded-xl border border-slate-800 bg-slate-950/50">
          {alerts.map((alert) => {
            const ok =
              alert.status.toLowerCase() === 'sent' ||
              alert.status.toLowerCase() === 'ok' ||
              alert.status.toLowerCase() === 'success';
            return (
              <div key={alert.id} className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-xs">
                <div className="min-w-0 space-y-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <span
                      className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                        ok
                          ? 'bg-emerald-500/15 text-emerald-300'
                          : 'bg-rose-500/15 text-rose-300'
                      }`}
                    >
                      {alert.status}
                    </span>
                    <span className="font-mono text-slate-200">{alert.eventType}</span>
                    {alert.channelType ? (
                      <span className="rounded bg-slate-800 px-1.5 py-0.5 text-[10px] uppercase text-slate-400">
                        {alert.channelType}
                      </span>
                    ) : null}
                    {alert.recipientSummary ? (
                      <span className="text-[11px] text-slate-400">{alert.recipientSummary}</span>
                    ) : null}
                  </div>
                  {alert.message ? (
                    <p className="truncate text-[11px] text-slate-300">{alert.message}</p>
                  ) : null}
                </div>
                <span className="shrink-0 font-mono text-[11px] text-slate-500">
                  {formatTimestamp(alert.createdAt)}
                </span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
}
