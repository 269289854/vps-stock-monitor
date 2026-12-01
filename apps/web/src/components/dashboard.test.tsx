import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { App } from '../App';
import type { AuditLogEntry, MonitorGroup, PromoCode, TargetView } from '../types/api';
import {
  NotificationChannelType,
  PromoDiscountType,
  PromoScopeType,
  RouteType,
  StockStatus,
} from '../types/enums';

const SAMPLE_GROUPS: MonitorGroup[] = [
  {
    id: 'grp-33',
    vendorSlug: 'cstserver',
    externalGid: '33',
    name: 'LA CN2 EPYC',
    iconUrl: null,
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: [RouteType.CN2_GIA],
    enabled: true,
    pollIntervalSecs: 60,
    lastHash: 'abc',
    lastProbedAt: '2026-11-30T07:00:00Z',
    lastCheckpointAt: '2026-11-30T07:00:00Z',
    consecutiveFailures: 5,
    lastError: 'Upstream HTTP 502',
    createdAt: '2026-11-30T00:00:00Z',
    updatedAt: '2026-11-30T07:00:00Z',
  },
  {
    id: 'grp-19',
    vendorSlug: 'cstserver',
    externalGid: '19',
    name: 'HK BGP Cloud',
    iconUrl: null,
    regionCode: 'hk',
    chinaOptimized: false,
    routeTypes: [RouteType.BGP_DIRECT],
    enabled: true,
    pollIntervalSecs: 60,
    lastHash: 'def',
    lastProbedAt: '2026-11-30T07:00:00Z',
    lastCheckpointAt: '2026-11-30T07:00:00Z',
    consecutiveFailures: 0,
    lastError: null,
    createdAt: '2026-11-30T00:00:00Z',
    updatedAt: '2026-11-30T07:00:00Z',
  },
];

const SAMPLE_TARGETS: TargetView[] = [
  {
    id: 'tgt-356',
    groupId: 'grp-33',
    vendorSlug: 'cstserver',
    externalGid: '33',
    externalPid: '356',
    name: 'CVM EPYC LACN2 X2',
    specs: ['2 vCPU', '2G RAM', '40G NVMe'],
    enabled: true,
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: [RouteType.CN2_GIA],
    customTags: ['priority'],
    stockStatus: StockStatus.OUT_OF_STOCK,
    lastStockChangedAt: null,
    restockAlertEnabled: false,
    restockCooldownSecs: 1800,
    lastRestockAlertAt: null,
    lastFaultAlertAt: null,
    consecutiveFailures: 0,
    priceAmountCents: 798,
    priceCurrency: 'USD',
    billingCycle: 'monthly',
    priceDisplay: '$7.98 USD',
    previousPriceAmountCents: 998,
    lowestPriceAmountCents: 798,
    highestPriceAmountCents: 1198,
    priceAlertEnabled: false,
    targetPriceCents: 800,
    priceCooldownSecs: 1800,
    lastPriceAlertAt: null,
    orderUrl: 'https://cstserver.com/cart.php?a=add&pid=356&mode=console',
    customOrderUrl: null,
    storeUrl: 'https://cstserver.com/store.php?c=cloud',
    lastSeenAt: '2026-11-30T07:00:00Z',
    createdAt: '2026-11-30T00:00:00Z',
    updatedAt: '2026-11-30T07:00:00Z',
    isAllTimeLow: true,
    activePromos: [],
  },
  {
    id: 'tgt-291',
    groupId: 'grp-19',
    vendorSlug: 'cstserver',
    externalGid: '19',
    externalPid: '291',
    name: 'CVM EX HKX1',
    specs: ['1 vCPU', '1G RAM'],
    enabled: true,
    regionCode: 'hk',
    chinaOptimized: false,
    routeTypes: [RouteType.BGP_DIRECT],
    customTags: [],
    stockStatus: StockStatus.IN_STOCK,
    lastStockChangedAt: null,
    restockAlertEnabled: false,
    restockCooldownSecs: 1800,
    lastRestockAlertAt: null,
    lastFaultAlertAt: null,
    consecutiveFailures: 0,
    priceAmountCents: 500,
    priceCurrency: 'USD',
    billingCycle: 'monthly',
    priceDisplay: '$5.00 USD',
    previousPriceAmountCents: 500,
    lowestPriceAmountCents: 400,
    highestPriceAmountCents: 600,
    priceAlertEnabled: false,
    targetPriceCents: null,
    priceCooldownSecs: 1800,
    lastPriceAlertAt: null,
    orderUrl: 'https://cstserver.com/cart.php?a=add&pid=291&mode=console',
    customOrderUrl: 'javascript:alert(1)',
    storeUrl: 'https://cstserver.com/store.php?c=cloud',
    lastSeenAt: '2026-11-30T07:00:00Z',
    createdAt: '2026-11-30T00:00:00Z',
    updatedAt: '2026-11-30T07:00:00Z',
    isAllTimeLow: false,
    activePromos: [],
  },
];

const SAMPLE_PROMOS: PromoCode[] = [
  {
    id: 'pr-1',
    scopeType: PromoScopeType.VENDOR,
    vendorSlug: 'cstserver',
    groupId: null,
    targetId: null,
    code: 'CSTALL10',
    discountLabel: '9折',
    notes: null,
    expiresAt: null,
    enabled: true,
    createdAt: '2026-11-01T00:00:00Z',
    updatedAt: '2026-11-01T00:00:00Z',
  },
  {
    id: 'pr-2',
    scopeType: PromoScopeType.TARGET,
    vendorSlug: null,
    groupId: null,
    targetId: 'tgt-356',
    code: 'EPYC30',
    discountLabel: '7折',
    notes: 'LACN2 专属',
    expiresAt: null,
    enabled: true,
    createdAt: '2026-11-01T00:00:00Z',
    updatedAt: '2026-11-01T00:00:00Z',
  },
];

function createDashboardFetchMock(promosOverride: PromoCode[] = SAMPLE_PROMOS) {
  const probeCalls: Array<{ groupId?: string }> = [];
  const patchCalls: Array<{ id: string; body: Record<string, unknown> }> = [];
  let discoveryCalls = 0;
  let alertCalls = 0;

  const sampleAlerts: AuditLogEntry[] = [
    {
      id: 'al-1',
      eventType: 'restock_alert_sent',
      channelType: NotificationChannelType.SMTP,
      vendorSlug: 'cstserver',
      groupId: 'grp-33',
      targetId: 'tgt-356',
      actorSub: null,
      recipientSummary: 'ops@example.com',
      status: 'sent',
      message: 'Restock email delivered for CVM EPYC LACN2 X2',
      metadata: {},
      createdAt: '2026-11-30T07:05:00Z',
    },
  ];

  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input);
    if (url.endsWith('/api/v1/auth/config')) {
      return new Response(
        JSON.stringify({ authMode: 'dev_bypass', issuerUrl: null, clientId: null, scopes: [] }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    }
    if (url.endsWith('/api/v1/auth/me')) {
      return new Response(
        JSON.stringify({
          id: 'u-1',
          oidcSub: 'dev-admin',
          email: 'admin@example.com',
          displayName: 'Dev Admin',
          role: 'admin',
          createdAt: '2026-11-30T00:00:00Z',
          lastLoginAt: null,
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    }
    if (url.endsWith('/api/v1/groups')) {
      return new Response(JSON.stringify(SAMPLE_GROUPS), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    if (url.endsWith('/api/v1/targets')) {
      return new Response(JSON.stringify(SAMPLE_TARGETS), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    if (url.endsWith('/api/v1/promos')) {
      return new Response(JSON.stringify(promosOverride), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    if (url.endsWith('/api/v1/alerts')) {
      alertCalls += 1;
      return new Response(JSON.stringify(sampleAlerts), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    if (url.endsWith('/api/v1/probes/trigger') && init?.method === 'POST') {
      const parsed = init.body ? (JSON.parse(String(init.body)) as { groupId?: string }) : {};
      probeCalls.push(parsed);
      return new Response(
        JSON.stringify({
          probedGroups: parsed.groupId ? 1 : 2,
          updatedGroups: 1,
          unchangedGroups: parsed.groupId ? 0 : 1,
          failedGroups: 0,
        }),
        {
          status: 200,
          headers: { 'content-type': 'application/json' },
        },
      );
    }
    if (url.endsWith('/api/v1/discovery/trigger') && init?.method === 'POST') {
      discoveryCalls += 1;
      return new Response(JSON.stringify({ vendorsScanned: 1, groupsDiscovered: 7 }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    if (url.endsWith('/api/v1/targets/tgt-356') && init?.method === 'PATCH') {
      const body = JSON.parse(String(init.body)) as Record<string, unknown>;
      patchCalls.push({ id: 'tgt-356', body });
      return new Response(JSON.stringify({ ...SAMPLE_TARGETS[0], ...body }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }
    if (url.endsWith('/api/v1/events/stream')) {
      const stream = new ReadableStream({
        start(controller) {
          controller.enqueue(new TextEncoder().encode(': keep-alive\n\n'));
        },
      });
      return new Response(stream, {
        status: 200,
        headers: { 'content-type': 'text/event-stream' },
      });
    }
    return new Response('{}', { status: 200 });
  }) as unknown as typeof fetch;

  return {
    fetchMock,
    probeCalls,
    patchCalls,
    getDiscoveryCalls: () => discoveryCalls,
    getAlertCalls: () => alertCalls,
  };
}

describe('DashboardPage, FilterBar, GroupView & TargetCard', () => {
  beforeEach(() => {
    window.history.pushState({}, '', '/');
    window.localStorage.clear();
    window.sessionStorage.clear();
  });

  it('filters targets across dimensions and toggles Group/Card dual view', async () => {
    const { fetchMock, probeCalls } = createDashboardFetchMock();
    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByTestId('group-view')).toBeInTheDocument();
    });

    // Shows failure badge and all-time-low badge
    expect(screen.getByText('连续失败 5 次')).toBeInTheDocument();
    expect(screen.getByText('史低')).toBeInTheDocument();

    // Per-group probe button works
    const probeGroupButtons = screen.getAllByRole('button', { name: '探测此组' });
    fireEvent.click(probeGroupButtons[0]);
    await waitFor(() => {
      expect(probeCalls).toContainEqual({ groupId: 'grp-33' });
    });

    // Switch to Card View
    fireEvent.click(screen.getByRole('button', { name: '卡片视图' }));
    expect(screen.getByTestId('card-view')).toBeInTheDocument();
    expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    expect(screen.getByText('CVM EX HKX1')).toBeInTheDocument();

    // Route dropdown only shows routes present in data with counts (no unused enums like SoftBank/IIJ)
    const routeSelect = screen.getByLabelText('按线路筛选') as HTMLSelectElement;
    expect(
      Array.from(routeSelect.options).map((opt) => ({ value: opt.value, text: opt.text })),
    ).toEqual([
      { value: '', text: '全部线路' },
      { value: 'cn2_gia', text: 'CN2 GIA (1)' },
      { value: 'bgp_direct', text: 'BGP Direct (1)' },
    ]);

    // Filter by routeType = cn2_gia -> narrows regions & groups dynamically
    fireEvent.change(routeSelect, { target: { value: 'cn2_gia' } });
    expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    expect(screen.queryByText('CVM EX HKX1')).not.toBeInTheDocument();

    const regionSelect = screen.getByLabelText('按地区筛选') as HTMLSelectElement;
    expect(
      Array.from(regionSelect.options).map((opt) => ({ value: opt.value, text: opt.text })),
    ).toEqual([
      { value: '', text: '全部国家/地区' },
      { value: 'us-lax', text: '美国 · 洛杉矶 (1)' },
    ]);

    const groupSelect = screen.getByLabelText('按分组筛选') as HTMLSelectElement;
    expect(
      Array.from(groupSelect.options).map((opt) => ({ value: opt.value, text: opt.text })),
    ).toEqual([
      { value: '', text: '全部分组' },
      { value: 'grp-33', text: 'LA CN2 EPYC (gid=33) (1)' },
    ]);

    // Clearing routeType restores both regions with Chinese labels and counts
    fireEvent.change(routeSelect, { target: { value: '' } });
    expect(
      Array.from(regionSelect.options).map((opt) => ({ value: opt.value, text: opt.text })),
    ).toEqual([
      { value: '', text: '全部国家/地区' },
      { value: 'us-lax', text: '美国 · 洛杉矶 (1)' },
      { value: 'hk', text: '中国香港 (1)' },
    ]);

    fireEvent.change(regionSelect, { target: { value: 'us-lax' } });
    expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    expect(screen.queryByText('CVM EX HKX1')).not.toBeInTheDocument();
    fireEvent.change(regionSelect, { target: { value: '' } });

    // Keyword search also matches Chinese country/city names
    const searchInput = screen.getByPlaceholderText(/搜索套餐名/);
    fireEvent.change(searchInput, { target: { value: '洛杉矶' } });
    expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    expect(screen.queryByText('CVM EX HKX1')).not.toBeInTheDocument();
    fireEvent.change(searchInput, { target: { value: '' } });

    // Reset filters and test quick filter out_of_stock
    fireEvent.click(screen.getByRole('button', { name: '重置筛选' }));
    expect(screen.getByText('CVM EX HKX1')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: /仅缺货重点盯防/ }));
    expect(screen.queryByText('CVM EX HKX1')).not.toBeInTheDocument();
  });

  it('handles copy-promo-and-order combo safely and blocks XSS order URLs', async () => {
    const { fetchMock } = createDashboardFetchMock();
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });
    const openSpy = vi.spyOn(window, 'open').mockImplementation(() => null);

    render(<App fetchImpl={fetchMock} />);
    await waitFor(() => {
      expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    });

    const comboButtons = screen.getAllByRole('button', { name: /复制优惠码并下单/ });
    // First card (tgt-356) has valid https URL and best promo EPYC30
    fireEvent.click(comboButtons[0]);
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith('EPYC30');
    });
    expect(openSpy).toHaveBeenCalledWith(
      'https://cstserver.com/cart.php?a=add&pid=356&mode=console',
      '_blank',
      'noopener,noreferrer',
    );

    // Second card (tgt-291) has customOrderUrl = "javascript:alert(1)" -> MUST NOT open
    openSpy.mockClear();
    fireEvent.click(comboButtons[1]);
    await waitFor(() => {
      expect(screen.getByText(/下单链接被安全拦截/)).toBeInTheDocument();
    });
    expect(openSpy).not.toHaveBeenCalled();

    openSpy.mockRestore();
  });

  it('edits target fields and rejects unsafe customOrderUrl in TargetEditModal', async () => {
    const { fetchMock, patchCalls } = createDashboardFetchMock();
    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    });

    const editButtons = screen.getAllByRole('button', { name: '编辑' });
    fireEvent.click(editButtons[0]);

    const urlInput = screen.getByPlaceholderText(
      'https://cstserver.com/cart.php?a=add&pid=356&mode=console',
    );
    fireEvent.change(urlInput, { target: { value: 'javascript:alert(1)' } });
    fireEvent.click(screen.getByRole('button', { name: '保存修改' }));

    expect(screen.getByText(/自定义下单链接无效/)).toBeInTheDocument();
    expect(patchCalls).toHaveLength(0);

    fireEvent.change(urlInput, { target: { value: 'https://cstserver.com/cart.php?a=add&pid=356' } });
    fireEvent.click(screen.getByRole('button', { name: '保存修改' }));

    await waitFor(() => {
      expect(patchCalls).toHaveLength(1);
    });
    expect(patchCalls[0].body.customOrderUrl).toBe('https://cstserver.com/cart.php?a=add&pid=356');
  });

  it('triggers full probe, catalog discovery, and displays/refreshes AlertsPanel', async () => {
    const { fetchMock, probeCalls, getDiscoveryCalls, getAlertCalls } = createDashboardFetchMock();
    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByRole('button', { name: /全量探测/ })).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /全量探测/ }));
    await waitFor(() => {
      expect(probeCalls).toContainEqual({});
      expect(screen.getByText(/已触发全量分组探测（探测 2 组，更新 1 组）/)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /目录发现/ }));
    await waitFor(() => {
      expect(getDiscoveryCalls()).toBe(1);
      expect(screen.getByText(/已完成目录自发现同步（扫描 1 个厂商，发现 7 个分组）/)).toBeInTheDocument();
    });

    fireEvent.click(screen.getByRole('button', { name: /告警记录 \(1\)/ }));
    expect(screen.getByText('Restock email delivered for CVM EPYC LACN2 X2')).toBeInTheDocument();

    const beforeRefresh = getAlertCalls();
    fireEvent.click(screen.getByRole('button', { name: /刷新告警/ }));
    await waitFor(() => {
      expect(getAlertCalls()).toBe(beforeRefresh + 1);
    });
  });

  it('toggles restockAlertEnabled and priceAlertEnabled directly from TargetCard quick switches', async () => {
    const { fetchMock, patchCalls } = createDashboardFetchMock();
    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    });

    const restockSwitches = screen.getAllByRole('switch', { name: '到货通知' });
    const priceSwitches = screen.getAllByRole('switch', { name: '降价通知' });
    expect(restockSwitches[0]).toHaveAttribute('aria-checked', 'false');
    expect(priceSwitches[0]).toHaveAttribute('aria-checked', 'false');

    fireEvent.click(restockSwitches[0]);
    await waitFor(() => {
      expect(patchCalls).toContainEqual({
        id: 'tgt-356',
        body: { restockAlertEnabled: true },
      });
    });

    fireEvent.click(priceSwitches[0]);
    await waitFor(() => {
      expect(patchCalls).toContainEqual({
        id: 'tgt-356',
        body: { priceAlertEnabled: true },
      });
    });
  });

  it('supports bidirectional faceted filter linkage, dropdown order, conflict cleanup, and static global KPIs', async () => {
    const { fetchMock } = createDashboardFetchMock();
    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByTestId('group-view')).toBeInTheDocument();
    });

    const filterSection = screen.getByLabelText('多维筛选栏');
    const selectLabels = Array.from(filterSection.querySelectorAll('select')).map((el) =>
      el.getAttribute('aria-label'),
    );
    expect(selectLabels).toEqual([
      '按厂商筛选',
      '按地区筛选',
      '按分组筛选',
      '按线路筛选',
      '按库存状态筛选',
      '按自定义标签筛选',
    ]);

    const regionSelect = screen.getByLabelText('按地区筛选') as HTMLSelectElement;
    const groupSelect = screen.getByLabelText('按分组筛选') as HTMLSelectElement;
    const stockSelect = screen.getByLabelText('按库存状态筛选') as HTMLSelectElement;

    // Selecting a specific group must NOT lock the region dropdown
    fireEvent.change(groupSelect, { target: { value: 'grp-19' } });
    expect(screen.getByText('CVM EX HKX1')).toBeInTheDocument();
    expect(screen.queryByText('CVM EPYC LACN2 X2')).not.toBeInTheDocument();
    expect(Array.from(regionSelect.options).map((opt) => opt.value)).toEqual(['', 'us-lax', 'hk']);

    // Switching region directly to US auto-clears grp-19 instead of getting stuck at 0 results
    fireEvent.change(regionSelect, { target: { value: 'us-lax' } });
    expect(groupSelect.value).toBe('');
    expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    expect(screen.queryByText('CVM EX HKX1')).not.toBeInTheDocument();

    // Global KPI strip remains unaffected while filters are active
    const kpiSection = screen.getByLabelText('监控概览');
    expect(kpiSection).toHaveTextContent('监控套餐总数2');
    expect(kpiSection).toHaveTextContent('当前有货1');
    expect(kpiSection).toHaveTextContent('缺货盯防1');

    // Mutual exclusion: stockStatus=in_stock <-> quick=out_of_stock
    fireEvent.click(screen.getByRole('button', { name: '重置筛选' }));
    fireEvent.change(stockSelect, { target: { value: StockStatus.IN_STOCK } });
    expect(screen.getByText('CVM EX HKX1')).toBeInTheDocument();

    const oosQuickBtn = screen.getByRole('button', { name: /仅缺货重点盯防/ });
    expect(oosQuickBtn).toHaveTextContent('仅缺货重点盯防 (1)');
    fireEvent.click(oosQuickBtn);
    expect(stockSelect.value).toBe('');
    expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    expect(screen.queryByText('CVM EX HKX1')).not.toBeInTheDocument();

    fireEvent.change(stockSelect, { target: { value: StockStatus.IN_STOCK } });
    expect(oosQuickBtn).toHaveAttribute('aria-pressed', 'false');
    expect(screen.getByText('CVM EX HKX1')).toBeInTheDocument();
  });

  it('displays discounted price, strikethrough original, discounted lowest price, and copies cheapest numeric promo', async () => {
    const numericPromos: PromoCode[] = [
      // Vendor 4折 -> tgt-356 ($7.98 -> $3.19) and tgt-291 ($5.00 -> $2.00)
      {
        id: 'pr-rate4',
        scopeType: PromoScopeType.VENDOR,
        vendorSlug: 'cstserver',
        groupId: null,
        targetId: null,
        code: 'CSTOU4',
        discountLabel: '4折',
        discountType: PromoDiscountType.RATE,
        discountValue: 4000,
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-12-01T00:00:00Z',
        updatedAt: '2026-12-01T00:00:00Z',
      },
      // Target 7折 on tgt-356 ($7.98 -> $5.59) - less generous than 4折
      {
        id: 'pr-target7',
        scopeType: PromoScopeType.TARGET,
        vendorSlug: null,
        groupId: null,
        targetId: 'tgt-356',
        code: 'TARGET70',
        discountLabel: '7折',
        discountType: PromoDiscountType.RATE,
        discountValue: 7000,
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-12-01T00:00:00Z',
        updatedAt: '2026-12-01T00:00:00Z',
      },
    ];
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });
    const openSpy = vi.spyOn(window, 'open').mockImplementation(() => null);

    const { fetchMock } = createDashboardFetchMock(numericPromos);
    render(<App fetchImpl={fetchMock} />);

    await waitFor(() => {
      expect(screen.getByText('CVM EPYC LACN2 X2')).toBeInTheDocument();
    });

    const card356 = screen.getByTestId('target-card-tgt-356');
    expect(card356.querySelector('[data-testid="card-discounted-price"]')).toHaveTextContent(
      '$3.19 USD',
    );
    expect(card356.querySelector('[data-testid="card-discount-badge"]')).toHaveTextContent('4折');
    expect(card356.querySelector('[data-testid="card-original-price"]')).toHaveTextContent(
      '原价 $7.98 USD',
    );
    // Lowest price $7.98 -> $3.19 (原 $7.98)
    expect(card356.querySelector('[data-testid="card-lowest-price"]')).toHaveTextContent(
      '最低 $3.19 (原 $7.98)',
    );

    // Copy-promo-and-order picks cheapest CSTOU4 over TARGET70
    const comboBtn = card356.querySelector('button:has(svg)') as HTMLButtonElement | null;
    const comboButtons = screen.getAllByRole('button', { name: /复制优惠码并下单/ });
    expect(comboBtn).not.toBeNull();
    fireEvent.click(comboButtons[0]);
    await waitFor(() => {
      expect(writeText).toHaveBeenCalledWith('CSTOU4');
    });
    openSpy.mockRestore();
  });
});
