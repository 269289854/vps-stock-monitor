import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { createApiClient } from '../api/client';
import type { MonitorGroup, PromoCode, TargetView } from '../types/api';
import { PromoDiscountType, PromoScopeType, RouteType, StockStatus } from '../types/enums';
import { PromoManagerModal } from './PromoManagerModal';
import { SmtpSettingsModal } from './SmtpSettingsModal';
import { TargetHistoryDrawer } from './TargetHistoryDrawer';

const TARGET: TargetView = {
  id: 'tgt-356',
  groupId: 'grp-33',
  vendorSlug: 'cstserver',
  externalGid: '33',
  externalPid: '356',
  name: 'CVM EPYC LACN2 X2',
  specs: ['2 vCPU'],
  enabled: true,
  regionCode: 'us-lax',
  chinaOptimized: true,
  routeTypes: [RouteType.CN2_GIA],
  customTags: [],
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
  priceAlertEnabled: true,
  targetPriceCents: 800,
  priceCooldownSecs: 1800,
  lastPriceAlertAt: null,
  orderUrl: 'https://cstserver.com/cart.php?a=add&pid=356&mode=console',
  customOrderUrl: null,
  storeUrl: 'https://cstserver.com/store.php?c=cloud',
  lastSeenAt: null,
  createdAt: '2026-11-30T00:00:00Z',
  updatedAt: '2026-11-30T07:00:00Z',
  isAllTimeLow: true,
  activePromos: [],
};

const GROUPS: MonitorGroup[] = [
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
    lastHash: null,
    lastProbedAt: null,
    lastCheckpointAt: null,
    consecutiveFailures: 0,
    lastError: null,
    createdAt: '2026-11-30T00:00:00Z',
    updatedAt: '2026-11-30T00:00:00Z',
  },
];

describe('TargetHistoryDrawer & PriceStepChartSvg', () => {
  it('renders native SVG step chart with min/max markers, hover tooltip, price table, and stock timeline tab', async () => {
    const fetchMock = vi.fn(async () => {
      return new Response(
        JSON.stringify({
          targetId: 'tgt-356',
          priceHistory: [
            {
              id: 1,
              targetId: 'tgt-356',
              priceAmountCents: 1198,
              priceCurrency: 'USD',
              billingCycle: 'monthly',
              priceDisplay: '$11.98 USD',
              recordedAt: '2026-11-01T00:00:00Z',
            },
            {
              id: 2,
              targetId: 'tgt-356',
              priceAmountCents: 798,
              priceCurrency: 'USD',
              billingCycle: 'monthly',
              priceDisplay: '$7.98 USD',
              recordedAt: '2026-11-15T00:00:00Z',
            },
          ],
          stockEvents: [
            {
              id: 10,
              targetId: 'tgt-356',
              fromStatus: StockStatus.OUT_OF_STOCK,
              toStatus: StockStatus.IN_STOCK,
              reason: 'Restocked in batch',
              recordedAt: '2026-11-20T00:00:00Z',
            },
          ],
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    }) as unknown as typeof fetch;

    const api = createApiClient({ getBaseUrl: () => '', fetchImpl: fetchMock });

    render(<TargetHistoryDrawer target={TARGET} api={api} onClose={vi.fn()} />);

    await waitFor(() => {
      expect(screen.getByTestId('price-step-path')).toBeInTheDocument();
    });

    expect(screen.getByTestId('chart-min-marker')).toHaveTextContent('最低');
    expect(screen.getByTestId('chart-max-marker')).toHaveTextContent('最高');
    expect(screen.getByTestId('target-price-ref-line')).toBeInTheDocument();

    // Hover point 1 ($7.98 USD)
    fireEvent.mouseEnter(screen.getByTestId('chart-point-1'));
    expect(screen.getByTestId('chart-hover-tooltip')).toHaveTextContent('$7.98 USD');

    // Switch to Stock Timeline tab
    fireEvent.click(screen.getByRole('tab', { name: /库存时间线/ }));
    expect(screen.getByText(/Restocked in batch/)).toBeInTheDocument();
  });

  it('renders dual-line original/discounted chart, discounted lowest KPI, and price composition breakdown when a numeric promo applies', async () => {
    const numericPromo: PromoCode = {
      id: 'pr-rate-4',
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
    };

    const fetchMock = vi.fn(async () => {
      return new Response(
        JSON.stringify({
          targetId: 'tgt-356',
          priceHistory: [
            {
              id: 1,
              targetId: 'tgt-356',
              priceAmountCents: 1198,
              priceCurrency: 'USD',
              billingCycle: 'monthly',
              priceDisplay: '$11.98 USD',
              recordedAt: '2026-11-01T00:00:00Z',
            },
            {
              id: 2,
              targetId: 'tgt-356',
              priceAmountCents: 798,
              priceCurrency: 'USD',
              billingCycle: 'monthly',
              priceDisplay: '$7.98 USD',
              recordedAt: '2026-11-15T00:00:00Z',
            },
          ],
          stockEvents: [],
        }),
        { status: 200, headers: { 'content-type': 'application/json' } },
      );
    }) as unknown as typeof fetch;

    const api = createApiClient({ getBaseUrl: () => '', fetchImpl: fetchMock });

    render(
      <TargetHistoryDrawer
        target={TARGET}
        allPromos={[numericPromo]}
        api={api}
        onClose={vi.fn()}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId('price-step-path')).toBeInTheDocument();
      expect(screen.getByTestId('original-price-step-path')).toBeInTheDocument();
    });

    // $7.98 * 0.4 = $3.19
    expect(screen.getByTestId('drawer-current-price')).toHaveTextContent('$3.19');
    expect(screen.getByTestId('drawer-lowest-price')).toHaveTextContent('$3.19');

    // Hover point 1 -> price composition tooltip (原价 $7.98 · 4折 (CSTOU4) → 折后 $3.19 (省 $4.79))
    fireEvent.mouseEnter(screen.getByTestId('chart-point-1'));
    const tooltip = screen.getByTestId('chart-hover-tooltip');
    expect(tooltip).toHaveTextContent('原价 $7.98');
    expect(tooltip).toHaveTextContent('4折');
    expect(tooltip).toHaveTextContent('CSTOU4');
    expect(tooltip).toHaveTextContent('折后 $3.19');
    expect(tooltip).toHaveTextContent('省 $4.79');

    // Breakdown table columns: 原价, 优惠折扣, 折后价
    expect(screen.getByRole('columnheader', { name: '原价' })).toBeInTheDocument();
    expect(screen.getByRole('columnheader', { name: '优惠折扣' })).toBeInTheDocument();
    expect(screen.getByRole('columnheader', { name: '折后价' })).toBeInTheDocument();
  });
});

describe('PromoManagerModal', () => {
  it('supports creating, updating, and deleting promo codes', async () => {
    const promos: PromoCode[] = [
      {
        id: 'pr-1',
        scopeType: PromoScopeType.VENDOR,
        vendorSlug: 'cstserver',
        groupId: null,
        targetId: null,
        code: 'OLD10',
        discountLabel: '9折',
        notes: null,
        expiresAt: null,
        enabled: true,
        createdAt: '2026-11-01T00:00:00Z',
        updatedAt: '2026-11-01T00:00:00Z',
      },
    ];

    const calls: string[] = [];
    const patchBodies: Array<Record<string, unknown>> = [];
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      calls.push(`${init?.method ?? 'GET'} ${url}`);
      if (url.endsWith('/api/v1/promos') && init?.method === 'POST') {
        return new Response(
          JSON.stringify({
            id: 'pr-2',
            scopeType: PromoScopeType.GROUP,
            vendorSlug: null,
            groupId: 'grp-33',
            targetId: null,
            code: 'NEW25',
            discountLabel: '75折',
            notes: null,
            expiresAt: null,
            enabled: true,
            createdAt: '2026-11-30T00:00:00Z',
            updatedAt: '2026-11-30T00:00:00Z',
          }),
          { status: 201, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/promos/pr-1') && init?.method === 'PATCH') {
        const body = JSON.parse(String(init.body)) as Record<string, unknown>;
        patchBodies.push(body);
        return new Response(
          JSON.stringify({
            ...promos[0],
            ...body,
            updatedAt: '2026-11-30T08:00:00Z',
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/promos/pr-1') && init?.method === 'DELETE') {
        return new Response(null, { status: 204 });
      }
      return new Response(JSON.stringify(promos), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      });
    }) as unknown as typeof fetch;

    const api = createApiClient({ getBaseUrl: () => '', fetchImpl: fetchMock });
    const onPromosChanged = vi.fn().mockResolvedValue(undefined);
    const onNotify = vi.fn();

    render(
      <PromoManagerModal
        api={api}
        promos={promos}
        groups={GROUPS}
        targets={[TARGET]}
        onClose={vi.fn()}
        onPromosChanged={onPromosChanged}
        onNotify={onNotify}
      />,
    );

    fireEvent.change(screen.getByLabelText('优惠码作用域'), { target: { value: 'group' } });
    fireEvent.change(screen.getByPlaceholderText('例如 CSTSAVE20'), { target: { value: 'NEW25' } });
    fireEvent.change(screen.getByPlaceholderText('例如 循环 8 折 / 首月立减 $2'), {
      target: { value: '75折' },
    });
    fireEvent.click(screen.getByRole('button', { name: '添加优惠码' }));

    await waitFor(() => {
      expect(calls).toContain('POST /api/v1/promos');
    });

    // Edit promo pr-1 -> PATCH
    fireEvent.click(screen.getByRole('button', { name: '编辑' }));
    fireEvent.change(screen.getByPlaceholderText('例如 循环 8 折 / 首月立减 $2'), {
      target: { value: '85折' },
    });
    fireEvent.click(screen.getByRole('button', { name: '保存更新' }));

    await waitFor(() => {
      expect(patchBodies).toContainEqual({
        code: 'OLD10',
        discountLabel: '85折',
        notes: null,
        expiresAt: null,
        enabled: true,
      });
    });

    // Toggle enabled -> PATCH
    fireEvent.click(screen.getByRole('button', { name: '停用' }));
    await waitFor(() => {
      expect(patchBodies).toContainEqual({ enabled: false });
    });

    fireEvent.click(screen.getByLabelText('删除优惠码 OLD10'));
    await waitFor(() => {
      expect(calls).toContain('DELETE /api/v1/promos/pr-1');
    });
  });

  it('supports searchable paginated target combobox and numeric discount inputs (rate & fixed_amount)', async () => {
    const manyTargets: TargetView[] = Array.from({ length: 15 }, (_, idx) => ({
      ...TARGET,
      id: `tgt-${idx + 1}`,
      externalPid: String(100 + idx),
      name: idx === 13 ? 'Special LA Tokyo Plan' : `Plan Item ${idx + 1}`,
    }));
    const postBodies: Array<Record<string, unknown>> = [];

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input), 'http://localhost');
      if (url.pathname === '/api/v1/targets') {
        const q = (url.searchParams.get('q') || '').trim().toLowerCase();
        const offset = Number.parseInt(url.searchParams.get('offset') || '0', 10) || 0;
        const limit = Number.parseInt(url.searchParams.get('limit') || '12', 10) || 12;
        const matched = q
          ? manyTargets.filter(
              (t) =>
                t.name.toLowerCase().includes(q) ||
                t.externalPid.toLowerCase().includes(q),
            )
          : manyTargets;
        const page = matched.slice(offset, offset + limit);
        return new Response(JSON.stringify(page), {
          status: 200,
          headers: {
            'content-type': 'application/json',
            'x-total-count': String(matched.length),
          },
        });
      }
      if (url.pathname === '/api/v1/promos' && init?.method === 'POST') {
        const body = JSON.parse(String(init.body)) as Record<string, unknown>;
        postBodies.push(body);
        return new Response(
          JSON.stringify({
            id: `pr-${postBodies.length}`,
            ...body,
            createdAt: '2026-12-01T00:00:00Z',
            updatedAt: '2026-12-01T00:00:00Z',
          }),
          { status: 201, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response('[]', { status: 200, headers: { 'content-type': 'application/json' } });
    }) as unknown as typeof fetch;

    const api = createApiClient({ getBaseUrl: () => '', fetchImpl: fetchMock });

    render(
      <PromoManagerModal
        api={api}
        promos={[]}
        groups={GROUPS}
        targets={manyTargets}
        onClose={vi.fn()}
        onPromosChanged={vi.fn().mockResolvedValue(undefined)}
        onNotify={vi.fn()}
      />,
    );

    // Switch to target scope & open paginated combobox
    fireEvent.change(screen.getByLabelText('优惠码作用域'), { target: { value: 'target' } });
    fireEvent.click(screen.getByLabelText('选择套餐'));

    await waitFor(() => {
      expect(screen.getByText('已加载 12 / 15 项')).toBeInTheDocument();
    });
    expect(screen.getByRole('button', { name: '加载更多 (剩余 3 项)' })).toBeInTheDocument();

    // Load page 2
    fireEvent.click(screen.getByRole('button', { name: '加载更多 (剩余 3 项)' }));
    await waitFor(() => {
      expect(screen.getByText('已加载 15 / 15 项')).toBeInTheDocument();
    });

    // Search via debounced backend query
    fireEvent.change(screen.getByLabelText('搜索套餐'), { target: { value: 'Tokyo' } });
    await waitFor(() => {
      expect(screen.getByText('已加载 1 / 1 项')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole('option', { name: /Special LA Tokyo Plan/ }));

    // Create 4折 promo with blank discountLabel -> auto-generates "4折"
    fireEvent.change(screen.getByPlaceholderText('例如 CSTSAVE20'), {
      target: { value: 'CSTOU4' },
    });
    fireEvent.change(screen.getByLabelText('折扣类型'), { target: { value: 'rate' } });
    fireEvent.change(screen.getByLabelText('折扣几折'), { target: { value: '4' } });
    fireEvent.click(screen.getByRole('button', { name: '添加优惠码' }));

    await waitFor(() => {
      expect(postBodies).toHaveLength(1);
    });
    expect(postBodies[0]).toMatchObject({
      scopeType: 'target',
      targetId: 'tgt-14',
      code: 'CSTOU4',
      discountType: 'rate',
      discountValue: 4000,
      discountLabel: '4折',
    });

    // Create fixed_amount $2.00 promo
    fireEvent.change(screen.getByPlaceholderText('例如 CSTSAVE20'), {
      target: { value: 'LESS2' },
    });
    fireEvent.change(screen.getByLabelText('折扣类型'), { target: { value: 'fixed_amount' } });
    fireEvent.change(screen.getByLabelText('立减金额'), { target: { value: '2.00' } });
    fireEvent.click(screen.getByRole('button', { name: '添加优惠码' }));

    await waitFor(() => {
      expect(postBodies).toHaveLength(2);
    });
    expect(postBodies[1]).toMatchObject({
      code: 'LESS2',
      discountType: 'fixed_amount',
      discountValue: 200,
      discountLabel: '立减 $2.00',
    });
  });
});

describe('SmtpSettingsModal', () => {
  it('loads masked view, requires non-empty username on save, preserves empty password, and sends test email', async () => {
    let savedBody: Record<string, unknown> | null = null;
    let testBody: Record<string, unknown> | null = null;

    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith('/api/v1/settings/smtp') && (!init?.method || init.method === 'GET')) {
        return new Response(
          JSON.stringify({
            enabled: true,
            host: 'smtp.example.com',
            port: 465,
            usernameHint: 'nore****.com',
            hasPassword: true,
            from: '',
            to: ['admin@example.com'],
            useStarttls: false,
            useTls: true,
            allowInsecurePlain: false,
            updatedAt: '2026-11-30T00:00:00Z',
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/settings/smtp') && init?.method === 'PUT') {
        savedBody = JSON.parse(String(init.body)) as Record<string, unknown>;
        return new Response(
          JSON.stringify({
            enabled: true,
            host: 'smtp.example.com',
            port: 465,
            usernameHint: 'nore****.com',
            hasPassword: true,
            from: '',
            to: ['admin@example.com'],
            useStarttls: false,
            useTls: true,
            allowInsecurePlain: false,
            updatedAt: '2026-11-30T07:10:00Z',
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      if (url.endsWith('/api/v1/settings/smtp/test') && init?.method === 'POST') {
        testBody = JSON.parse(String(init.body)) as Record<string, unknown>;
        return new Response(
          JSON.stringify({ ok: true, message: 'Test email sent to admin@example.com' }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        );
      }
      return new Response('', { status: 404 });
    }) as unknown as typeof fetch;

    const api = createApiClient({ getBaseUrl: () => '', fetchImpl: fetchMock });
    const onNotify = vi.fn();

    render(<SmtpSettingsModal api={api} onClose={vi.fn()} onNotify={onNotify} />);

    await waitFor(() => {
      expect(screen.getByText(/nore\*\*\*\*\.com/)).toBeInTheDocument();
    });

    // Submitting without username must show validation error
    fireEvent.click(screen.getByRole('button', { name: '保存配置' }));
    expect(screen.getByText(/保存时必须填写完整的 SMTP 用户名/)).toBeInTheDocument();
    expect(savedBody).toBeNull();

    // Fill username and leave password blank -> preserves stored password (password: null)
    fireEvent.change(screen.getByPlaceholderText('noreply@example.com'), {
      target: { value: 'noreply@example.com' },
    });
    fireEvent.click(screen.getByRole('button', { name: '保存配置' }));

    await waitFor(() => {
      expect(savedBody).not.toBeNull();
    });
    const saved = savedBody as unknown as Record<string, unknown>;
    expect(saved.username).toBe('noreply@example.com');
    expect(saved.password).toBeNull();
    expect(saved.from).toBeNull();
    expect(saved.useTls).toBe(true);

    // Send test email
    fireEvent.change(screen.getByLabelText('测试收件人邮箱'), {
      target: { value: 'ops@example.com' },
    });
    fireEvent.click(screen.getByRole('button', { name: '发送测试邮件' }));

    await waitFor(() => {
      expect(testBody).toEqual({ to: 'ops@example.com' });
      expect(screen.getByText('Test email sent to admin@example.com')).toBeInTheDocument();
    });
  });
});
