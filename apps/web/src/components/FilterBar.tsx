import { LayoutGrid, Layers, RotateCcw, Search } from 'lucide-react';
import { ROUTE_TYPE_OPTIONS } from '../constants/routes';
import type { MonitorGroup } from '../types/api';
import type { RouteType, StockStatus } from '../types/enums';
import { StockStatus as StockStatusEnum } from '../types/enums';
import { formatRegionLabel } from '../utils/format';

export type QuickFilterMode = 'all' | 'out_of_stock' | 'watched' | 'all_time_low';
export type ViewMode = 'group' | 'card';

export interface DashboardFilters {
  vendorSlug: string;
  groupId: string;
  regionCode: string;
  routeType: RouteType | '';
  chinaOptimized: boolean;
  stockStatus: StockStatus | '';
  tag: string;
  q: string;
  quick: QuickFilterMode;
}

export const INITIAL_FILTERS: DashboardFilters = {
  vendorSlug: '',
  groupId: '',
  regionCode: '',
  routeType: '',
  chinaOptimized: false,
  stockStatus: '',
  tag: '',
  q: '',
  quick: 'all',
};

export interface FilterBarProps {
  filters: DashboardFilters;
  onChange: (next: DashboardFilters) => void;
  onReset: () => void;
  viewMode: ViewMode;
  onViewModeChange: (mode: ViewMode) => void;
  vendors: readonly string[];
  groups: readonly MonitorGroup[];
  regions: readonly string[];
  tags: readonly string[];
  totalCount: number;
  filteredCount: number;
}

export function FilterBar({
  filters,
  onChange,
  onReset,
  viewMode,
  onViewModeChange,
  vendors,
  groups,
  regions,
  tags,
  totalCount,
  filteredCount,
}: FilterBarProps) {
  const patch = (partial: Partial<DashboardFilters>) => {
    onChange({ ...filters, ...partial });
  };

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
            return (
              <button
                key={item.id}
                type="button"
                aria-pressed={active}
                onClick={() => patch({ quick: item.id })}
                className={`rounded-lg px-3 py-1.5 text-xs font-medium transition ${
                  active
                    ? 'bg-emerald-500/20 text-emerald-300 ring-1 ring-emerald-500/40'
                    : 'bg-slate-800/80 text-slate-300 hover:bg-slate-800'
                }`}
              >
                {item.label}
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
            onChange={(e) => patch({ q: e.target.value })}
            placeholder="搜索套餐名 / PID / 规格 / 标签..."
            aria-label="搜索套餐"
            className="w-full rounded-lg border border-slate-700 bg-slate-950 py-1.5 pl-9 pr-3 text-xs text-slate-100 placeholder-slate-500 focus:border-emerald-500 focus:outline-none"
          />
        </label>

        <select
          aria-label="按厂商筛选"
          value={filters.vendorSlug}
          onChange={(e) => patch({ vendorSlug: e.target.value })}
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部厂商</option>
          {vendors.map((vendor) => (
            <option key={vendor} value={vendor}>
              {vendor}
            </option>
          ))}
        </select>

        <select
          aria-label="按分组筛选"
          value={filters.groupId}
          onChange={(e) => patch({ groupId: e.target.value })}
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部分组</option>
          {groups.map((group) => (
            <option key={group.id} value={group.id}>
              {group.name} (gid={group.externalGid})
            </option>
          ))}
        </select>

        <select
          aria-label="按地区筛选"
          value={filters.regionCode}
          onChange={(e) => patch({ regionCode: e.target.value })}
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部国家/地区</option>
          {regions.map((region) => (
            <option key={region} value={region}>
              {formatRegionLabel(region)}
            </option>
          ))}
        </select>

        <select
          aria-label="按线路筛选"
          value={filters.routeType}
          onChange={(e) => patch({ routeType: e.target.value as RouteType | '' })}
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部线路</option>
          {ROUTE_TYPE_OPTIONS.map((opt) => (
            <option key={opt.value} value={opt.value}>
              {opt.label}
            </option>
          ))}
        </select>

        <select
          aria-label="按库存状态筛选"
          value={filters.stockStatus}
          onChange={(e) => patch({ stockStatus: e.target.value as StockStatus | '' })}
          className="rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          <option value="">全部库存状态</option>
          <option value={StockStatusEnum.IN_STOCK}>有货 (in_stock)</option>
          <option value={StockStatusEnum.OUT_OF_STOCK}>缺货 (out_of_stock)</option>
          <option value={StockStatusEnum.UNKNOWN}>未知 (unknown)</option>
        </select>

        <div className="flex items-center gap-2">
          <select
            aria-label="按自定义标签筛选"
            value={filters.tag}
            onChange={(e) => patch({ tag: e.target.value })}
            className="min-w-0 flex-1 rounded-lg border border-slate-700 bg-slate-950 px-2.5 py-1.5 text-xs text-slate-100 focus:border-emerald-500 focus:outline-none"
          >
            <option value="">全部标签</option>
            {tags.map((tag) => (
              <option key={tag} value={tag}>
                #{tag}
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
            onChange={(e) => patch({ chinaOptimized: e.target.checked })}
            className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 text-emerald-500 focus:ring-emerald-500"
          />
          <span>仅看中国优化线路 (China Optimized)</span>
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
