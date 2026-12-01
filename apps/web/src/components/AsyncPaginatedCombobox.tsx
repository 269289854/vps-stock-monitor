import { Check, ChevronDown, Loader2, Search, X } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';

export interface ComboboxItem {
  id: string;
  title: string;
  subtitle?: string;
  badge?: string;
}

export interface AsyncPaginatedComboboxProps {
  label: string;
  ariaLabel: string;
  placeholder: string;
  searchPlaceholder: string;
  selectedId: string;
  selectedFallback?: ComboboxItem | null;
  disabled?: boolean;
  pageSize?: number;
  fetchPage: (params: { q: string; offset: number; limit: number }) => Promise<{
    items: ComboboxItem[];
    total: number;
  }>;
  onSelect: (id: string) => void;
}

export function AsyncPaginatedCombobox({
  label,
  ariaLabel,
  placeholder,
  searchPlaceholder,
  selectedId,
  selectedFallback,
  disabled = false,
  pageSize = 12,
  fetchPage,
  onSelect,
}: AsyncPaginatedComboboxProps) {
  const [open, setOpen] = useState(false);
  const [searchTerm, setSearchTerm] = useState('');
  const [debouncedQuery, setDebouncedQuery] = useState('');
  const [items, setItems] = useState<ComboboxItem[]>([]);
  const [total, setTotal] = useState<number>(0);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selectedCache, setSelectedCache] = useState<ComboboxItem | null>(null);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const requestSeqRef = useRef(0);

  useEffect(() => {
    const timer = setTimeout(() => {
      setDebouncedQuery(searchTerm.trim());
    }, 200);
    return () => clearTimeout(timer);
  }, [searchTerm]);

  const loadPage = useCallback(
    async (offset: number, q: string, append: boolean) => {
      const seq = ++requestSeqRef.current;
      if (append) {
        setLoadingMore(true);
      } else {
        setLoading(true);
      }
      setError(null);
      try {
        const res = await fetchPage({ q, offset, limit: pageSize });
        if (seq !== requestSeqRef.current) {
          return;
        }
        setTotal(res.total);
        setItems((prev) => {
          if (!append) {
            return res.items;
          }
          const seen = new Set(prev.map((item) => item.id));
          const merged = [...prev];
          for (const item of res.items) {
            if (!seen.has(item.id)) {
              seen.add(item.id);
              merged.push(item);
            }
          }
          return merged;
        });
      } catch (err) {
        if (seq !== requestSeqRef.current) {
          return;
        }
        setError(err instanceof Error ? err.message : '加载可选项失败');
      } finally {
        if (seq === requestSeqRef.current) {
          setLoading(false);
          setLoadingMore(false);
        }
      }
    },
    [fetchPage, pageSize],
  );

  useEffect(() => {
    if (!open) {
      return;
    }
    void loadPage(0, debouncedQuery, false);
  }, [open, debouncedQuery, loadPage]);

  useEffect(() => {
    if (!open) {
      return;
    }
    searchInputRef.current?.focus();

    const handlePointerDown = (evt: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(evt.target as Node)) {
        setOpen(false);
      }
    };
    const handleKeyDown = (evt: KeyboardEvent) => {
      if (evt.key === 'Escape') {
        setOpen(false);
      }
    };
    document.addEventListener('mousedown', handlePointerDown);
    document.addEventListener('keydown', handleKeyDown);
    return () => {
      document.removeEventListener('mousedown', handlePointerDown);
      document.removeEventListener('keydown', handleKeyDown);
    };
  }, [open]);

  const selectedItem =
    items.find((item) => item.id === selectedId) ??
    (selectedCache?.id === selectedId ? selectedCache : null) ??
    (selectedFallback?.id === selectedId ? selectedFallback : null);

  const hasMore = items.length < total;

  const handleLoadMore = () => {
    if (loading || loadingMore || !hasMore) {
      return;
    }
    void loadPage(items.length, debouncedQuery, true);
  };

  const handleListScroll = (e: React.UIEvent<HTMLDivElement>) => {
    const el = e.currentTarget;
    if (el.scrollTop + el.clientHeight >= el.scrollHeight - 24) {
      handleLoadMore();
    }
  };

  return (
    <div ref={containerRef} className="relative">
      <button
        type="button"
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => {
          if (!disabled) {
            setOpen((prev) => !prev);
          }
        }}
        className="flex w-full items-center justify-between gap-2 rounded-lg border border-slate-700 bg-slate-900 px-3 py-2 text-left text-xs text-white transition hover:border-slate-600 disabled:cursor-not-allowed disabled:opacity-60"
      >
        <div className="min-w-0 flex-1">
          {selectedItem ? (
            <div className="flex items-center gap-2">
              <span className="truncate font-medium text-white">{selectedItem.title}</span>
              {selectedItem.subtitle ? (
                <span className="hidden truncate text-[11px] text-slate-400 sm:inline">
                  {selectedItem.subtitle}
                </span>
              ) : null}
            </div>
          ) : (
            <span className="text-slate-400">{placeholder}</span>
          )}
        </div>
        <ChevronDown
          className={`h-4 w-4 shrink-0 text-slate-400 transition ${open ? 'rotate-180' : ''}`}
        />
      </button>

      {open ? (
        <div className="absolute left-0 right-0 z-50 mt-1.5 overflow-hidden rounded-xl border border-slate-700 bg-slate-950 shadow-2xl">
          <div className="border-b border-slate-800 p-2">
            <div className="relative flex items-center">
              <Search className="pointer-events-none absolute left-2.5 h-3.5 w-3.5 text-slate-500" />
              <input
                ref={searchInputRef}
                type="search"
                aria-label={`搜索${label}`}
                value={searchTerm}
                onChange={(e) => setSearchTerm(e.target.value)}
                placeholder={searchPlaceholder}
                className="w-full rounded-lg border border-slate-700 bg-slate-900 py-1.5 pl-8 pr-7 text-xs text-white placeholder-slate-500 focus:border-emerald-500 focus:outline-none"
              />
              {searchTerm ? (
                <button
                  type="button"
                  aria-label="清空搜索关键词"
                  onClick={() => setSearchTerm('')}
                  className="absolute right-2 rounded p-0.5 text-slate-400 hover:text-white"
                >
                  <X className="h-3 w-3" />
                </button>
              ) : null}
            </div>
          </div>

          <div
            role="listbox"
            aria-label={`${label}列表`}
            onScroll={handleListScroll}
            className="max-h-60 overflow-y-auto divide-y divide-slate-800/60"
          >
            {loading && items.length === 0 ? (
              <div className="flex items-center justify-center gap-2 py-6 text-xs text-slate-400">
                <Loader2 className="h-3.5 w-3.5 animate-spin text-emerald-400" />
                正在加载{label}...
              </div>
            ) : error ? (
              <div className="px-3 py-4 text-center text-xs text-rose-300">{error}</div>
            ) : items.length === 0 ? (
              <div className="px-3 py-5 text-center text-xs text-slate-400">
                没有匹配的{label}
              </div>
            ) : (
              items.map((item) => {
                const isSelected = item.id === selectedId;
                return (
                  <button
                    key={item.id}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    onClick={() => {
                      setSelectedCache(item);
                      onSelect(item.id);
                      setOpen(false);
                    }}
                    className={`flex w-full items-center justify-between gap-2 px-3 py-2 text-left text-xs transition ${
                      isSelected
                        ? 'bg-emerald-500/15 text-emerald-200'
                        : 'text-slate-200 hover:bg-slate-900'
                    }`}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5">
                        {isSelected ? (
                          <Check className="h-3.5 w-3.5 shrink-0 text-emerald-400" />
                        ) : null}
                        <span className="truncate font-medium">{item.title}</span>
                      </div>
                      {item.subtitle ? (
                        <div className="truncate text-[11px] text-slate-400">{item.subtitle}</div>
                      ) : null}
                    </div>
                    {item.badge ? (
                      <span className="shrink-0 rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[10px] text-slate-300">
                        {item.badge}
                      </span>
                    ) : null}
                  </button>
                );
              })
            )}
          </div>

          <div className="flex items-center justify-between gap-2 border-t border-slate-800 bg-slate-900/90 px-3 py-1.5 text-[11px] text-slate-400">
            <span>
              已加载 {items.length} / {total} 项
            </span>
            {hasMore ? (
              <button
                type="button"
                disabled={loadingMore || loading}
                onClick={handleLoadMore}
                className="inline-flex items-center gap-1 rounded border border-slate-700 bg-slate-800 px-2 py-0.5 text-[11px] text-emerald-300 hover:bg-slate-700 disabled:opacity-50"
              >
                {loadingMore ? <Loader2 className="h-3 w-3 animate-spin" /> : null}
                加载更多 (剩余 {total - items.length} 项)
              </button>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}
