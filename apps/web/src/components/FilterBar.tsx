import { LayoutGrid, Layers, RotateCcw, Search } from 'lucide-react';
import {
  type DashboardFilters,
  type FilterFacets,
  INITIAL_FILTERS,
  type QuickFilterMode,
} from '../utils/filters';

export { type DashboardFilters, INITIAL_FILTERS, type QuickFilterMode };
export type ViewMode = 'group' | 'card';

export interface FilterBarProps {
  filters: DashboardFilters;
  onFilterChange: <K extends keyof DashboardFilters>(key: K, value: DashboardFilters[K]) => void;
  onReset: () => void;
  viewMode: ViewMode;
  onViewModeChange: (mode: ViewMode) => void;
  facets: FilterFacets;
  totalCount: number;
  filteredCount: number;
}

export function FilterBar({
  filters,
  onFilterChange,
  onReset,
  viewMode,
  onViewModeChange,
  facets,
  totalCount,
  filteredCount,
}: FilterBarProps) {
  return (
    <section
      aria-label="多维筛选栏"
      className="space-y-3 rounded-2xl border border-slate-800 bg-slate-900/70 p-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-1.5">
          {(
            [
              { id: 'all', label: '全部套餐' },
              { id: 'out_of_stock', label: '仅缺货重点盯防' },
              { id: 'watched', label: '已开启通知' },
              { id: 'all_time_low', label: '当前史低' },
            ] as const
          ).map((item) => {
            const active = filters.quick === item.id;
            const count = facets.quickCounts[item.id];
            return (
              <button
                key={item.id}
                type="button"
                aria-pressed={active}
                onClick={() => onFilterChange('quick', item.id)}
                className={`rounded-lg px-3 py-1.5 text-xs font-medium transition ${
                  active
                    ? 'bg-emerald-500/20 text-emerald-300 ring-1 ring-emerald-500/40'
                    : 'bg-slate-800/80 text-slate-300 hover:bg-slate-800'
                }`}
              >
                {item.label} ({count})
              </button>
            );
          })}
        </div>

        <div className="flex items-center gap-2">
          <span className="text-xs text-slate-400">
            显示 <strong className="text-slate-200">{filteredCount}</strong> / {totalCount} 项
          </span>

          <div
            role="group"
            aria-label="视图模式切换"
            className="inline-flex rounded-lg border border-slate-700 bg-slate-950 p-0.5"
          >
            <button
              type="button"
              aria-pressed={viewMode === 'group'}
              onClick={() => onViewModeChange('group')}
              className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs font-medium transition ${
                viewMode === 'group'
                  ? 'bg-emerald-600 text-white'
                  : 'text-slate-400 hover:text-slate-200'
              }`}
            >
              <Layers className="h-3.5 w-3.5" />
              分组视图
            </button>
            <button
              type="button"
              aria-pressed={viewMode === 'card'}
              onClick={() => onViewModeChange('card')}
              className={`inline-flex items-center gap-1.5 rounded-md px-2.5 py-1 text-xs font-medium transition ${
                viewMode === 'card'
                  ? 'bg-emerald-600 text-white'
                  : 'text-slate-400 hover:text-slate-200'
              }`}
            >
              <LayoutGrid className="h-3.5 w-3.5" />
              卡片视图
            </button>
          </div>
        </div>
      </div>

      <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4 xl:grid-cols-8">
        <label className="relative xl:col-span-2">
          <span className="sr-only">搜索套餐名称或配置</span>
          <Search className="pointer-events-none absolute left-3 top-2.5 h-4 w-4 text-slate-500" />
          <input
            type="search"
            value={filters.q}
            onChange={(e) => onFilterChange('q', e.target.value)}
            placeholder="搜索套餐名 / PID / 规格 / 标签..."
            aria-label="搜索套餐"
            className="w-full rounded-lg border border-slate-700 bg-slate-950 py-1.5 pl-9 pr-3 text-xs text-slate-100 placeholder-slate-500 focus:border-emerald-500 focus:outline-none"
          />
        </label>

        <select
          aria-label="按厂商筛选"
          value={filters.vendorSlug}
          onChange={(e) => onFilterChange('vendorSlug', e.target.value)}
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部厂商</option>
          {facets.vendors.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label} ({opt.count})
            </option>
          ))}
        </select>

        <select
          aria-label="按地区筛选"
          value={filters.regionCode}
          onChange={(e) => onFilterChange('regionCode', e.target.value)}
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部国家/地区</option>
          {facets.regions.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label} ({opt.count})
            </option>
          ))}
        </select>

        <select
          aria-label="按分组筛选"
          value={filters.groupId}
          onChange={(e) => onFilterChange('groupId', e.target.value)}
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部分组</option>
          {facets.groups.map((opt) => (
            <option key={opt.group.id} value={opt.group.id}>
              {opt.group.name} (gid={opt.group.externalGid}) ({opt.count})
            </option>
          ))}
        </select>

        <select
          aria-label="按线路筛选"
          value={filters.routeType}
          onChange={(e) =>
            onFilterChange('routeType', e.target.value as DashboardFilters['routeType'])
          }
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部线路</option>
          {facets.routeTypes.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label} ({opt.count})
            </option>
          ))}
        </select>

        <select
          aria-label="按库存状态筛选"
          value={filters.stockStatus}
          onChange={(e) =>
            onFilterChange('stockStatus', e.target.value as DashboardFilters['stockStatus'])
          }
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部库存状态</option>
          {facets.stockStatuses.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label} ({opt.count})
            </option>
          ))}
        </select>

        <div className="flex items-center gap-2">
          <select
            aria-label="按自定义标签筛选"
            value={filters.tag}
            onChange={(e) => onFilterChange('tag', e.target.value)}
            className="min-w-0 flex-1 rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          >
            <option value="">全部标签</option>
            {facets.tags.map((opt) => (
              <option key={opt.value} value={opt.value}>
                #{opt.label} ({opt.count})
              </option>
            ))}
          </select>
        </div>
      </div>

      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-slate-800/70 pt-2.5">
        <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-slate-300">
          <input
            type="checkbox"
            checked={filters.chinaOptimized}
            onChange={(e) => onFilterChange('chinaOptimized', e.target.checked)}
            className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 text-emerald-500 focus:ring-emerald-500"
          />
          <span>仅看中国优化线路 (China Optimized) ({facets.chinaOptimizedCount})</span>
        </label>

        <button
          type="button"
          onClick={onReset}
          className="inline-flex items-center gap-1 rounded-lg border border-slate-700 bg-slate-800/70 px-2.5 py-1 text-xs text-slate-300 transition hover:bg-slate-800 hover:text-white"
        >
          <RotateCcw className="h-3 w-3" />
          重置筛选
        </button>
      </div>
    </section>
  );
}
