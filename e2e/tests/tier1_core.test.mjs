import assert from 'node:assert/strict';
import { after, before, describe, it } from 'node:test';

import {
  ApiClient,
  assertCamelCaseKeys,
  assertRequestId,
  assertUuidV4,
  readField,
  waitForSmtpMessages,
} from '../lib/client.mjs';
import { createTestContext } from '../lib/contract_server.mjs';

describe('Tier 1: Core Happy-Path Functionality (52 tests across F1..F10)', () => {
  let ctx;
  let adminClient;
  let groups = [];
  let targets = [];
  let pid356Target;
  let gid33Group;
  let gid25Group;
  const createdPromoIds = [];

  before(async () => {
    ctx = await createTestContext();
    adminClient = ctx.client;
    // Run baseline probe so initial 7 groups & 29 targets are populated in write-behind buffer
    const probeRes = await adminClient.post('/api/v1/probes/trigger', {});
    assert.equal(probeRes.status, 200);
    const gRes = await adminClient.get('/api/v1/groups');
    assert.equal(gRes.status, 200);
    groups = gRes.json;
    const tRes = await adminClient.get('/api/v1/targets');
    assert.equal(tRes.status, 200);
    targets = tRes.json;
    gid33Group = groups.find((g) => readField(g, 'externalGid', 'external_gid') === '33');
    gid25Group = groups.find((g) => readField(g, 'externalGid', 'external_gid') === '25');
    pid356Target = targets.find((t) => readField(t, 'externalPid', 'external_pid') === '356');
    assert.ok(gid33Group, 'gid=33 group must exist');
    assert.ok(gid25Group, 'gid=25 group must exist');
    assert.ok(pid356Target, 'pid=356 target must exist');
  });

  after(async () => {
    await ctx?.close();
  });

  // --- F1: Health & Auth Config (5 tests) ---
  it('T1-F1-01: GET /health returns 200 OK with v1.2 flush metadata and executes 0 PG queries', async () => {
    const beforeQueries = ctx.contractServer ? ctx.contractServer.getPgStats().queryCount : 0;
    const r = await adminClient.withoutAuth().get('/health');
    assert.equal(r.status, 200);
    assertRequestId(r.res);
    assert.equal(r.json.status, 'ok');
    assertCamelCaseKeys(r.json, ['status', 'lastFlushAt', 'lastFlushStatus'], '/health');
    if (ctx.contractServer) {
      assert.equal(ctx.contractServer.getPgStats().queryCount, beforeQueries, '/health must execute 0 PG queries');
    }
  });

  it('T1-F1-02: GET /api/v1/auth/config returns public camelCase OIDC/dev_bypass config', async () => {
    const r = await adminClient.withoutAuth().get('/api/v1/auth/config');
    assert.equal(r.status, 200);
    assertRequestId(r.res);
    assertCamelCaseKeys(r.json, ['authMode', 'issuerUrl', 'clientId', 'scopes'], 'auth/config');
    assert.ok(['oidc', 'dev_bypass'].includes(r.json.authMode));
  });

  it('T1-F1-03: GET /health echoes caller-supplied x-request-id verbatim', async () => {
    const customId = 'req-e2e-f1-03';
    const r = await adminClient.withoutAuth().get('/health', { headers: { 'x-request-id': customId } });
    assert.equal(r.status, 200);
    assertRequestId(r.res, customId);
  });

  it('T1-F1-04: GET /api/v1/auth/config never leaks secrets or DSNs', async () => {
    const r = await adminClient.withoutAuth().get('/api/v1/auth/config');
    assert.equal(r.status, 200);
    const bodyLower = r.text.toLowerCase();
    for (const forbidden of ['clientsecret', 'appmasterkey', 'postgres://', 'redis://', 'smtp']) {
      assert.ok(!bodyLower.includes(forbidden), `auth/config leaked '${forbidden}'`);
    }
  });

  it('T1-F1-05: GET /api/v1/auth/me with admin auth returns camelCase admin profile', async () => {
    const r = await adminClient.get('/api/v1/auth/me');
    assert.equal(r.status, 200);
    assertCamelCaseKeys(r.json, ['oidcSub', 'email', 'displayName', 'role'], 'auth/me');
    assert.equal(r.json.role, 'admin');
  });

  // --- F2: OIDC RS256 / AdminRolePolicy / Loopback dev_bypass (6 tests) ---
  it('T1-F2-01: Admin JWT via is_superuser=true grants access to /api/v1/auth/me and /targets', async () => {
    const tok = await ctx.mintAdminJwt({ sub: 'super-1', email: 'other@example.test', groups: [], is_superuser: true });
    const c = adminClient.withToken(tok);
    const me = await c.get('/api/v1/auth/me');
    const tg = await c.get('/api/v1/targets');
    assert.equal(me.status, 200);
    assert.equal(tg.status, 200);
  });

  it('T1-F2-02: Admin JWT via ADMIN_OIDC_GROUPS (case-insensitive) grants access', async () => {
    const tok = await ctx.mintAdminJwt({ sub: 'grp-admin', email: 'nobody@example.test', groups: ['aUtHeNtIk AdMiNs'], is_superuser: false });
    const r = await adminClient.withToken(tok).get('/api/v1/auth/me');
    assert.equal(r.status, 200);
  });

  it('T1-F2-03: Admin JWT via ADMIN_EMAILS (case-insensitive) grants access', async () => {
    const tok = await ctx.mintAdminJwt({ sub: 'mail-admin', email: 'Admin-Email@EXAMPLE.com', groups: [], is_superuser: false });
    const r = await adminClient.withToken(tok).get('/api/v1/auth/me');
    assert.equal(r.status, 200);
  });

  it('T1-F2-04: Admin JWT via ADMIN_OIDC_SUBS grants access', async () => {
    const tok = await ctx.mintAdminJwt({ sub: 'admin-sub-1', email: 'plain@example.test', groups: [], is_superuser: false });
    const r = await adminClient.withToken(tok).get('/api/v1/auth/me');
    assert.equal(r.status, 200);
  });

  it('T1-F2-05: JWKS cache hit on repeated requests + automatic refresh on kid-rotated', async () => {
    const subCtx = await createTestContext();
    try {
      await subCtx.mocks.oidcProvider.resetKeys();
      await subCtx.mocks.oidcProvider.resetCounters();
      const t1 = await subCtx.mintAdminJwt({ kid: 'kid-primary' });
      const r1 = await subCtx.client.withToken(t1).get('/api/v1/auth/me');
      assert.equal(r1.status, 200);
      const afterFirst = (await subCtx.mocks.oidcProvider.getStats()).jwksFetchCount;
      if (!subCtx.isLive) {
        assert.equal(afterFirst, 1);
      }

      const r2 = await subCtx.client.withToken(t1).get('/api/v1/targets');
      assert.equal(r2.status, 200);
      const afterSecond = (await subCtx.mocks.oidcProvider.getStats()).jwksFetchCount;
      assert.equal(afterSecond, afterFirst, 'JWKS should be cached across repeated requests');

      await subCtx.mocks.oidcProvider.rotateKey({ keepPrimary: false });
      const tRotated = await subCtx.mintAdminJwt({ kid: 'kid-rotated' });
      const r3 = await subCtx.client.withToken(tRotated).get('/api/v1/auth/me');
      assert.equal(r3.status, 200);
      const afterRotate = (await subCtx.mocks.oidcProvider.getStats()).jwksFetchCount;
      assert.equal(afterRotate, afterSecond + 1, 'JWKS must refresh once on rotated kid');
    } finally {
      await subCtx.mocks.oidcProvider.resetKeys();
      await subCtx.close();
    }
  });

  it('T1-F2-06: Loopback dev_bypass mode grants local admin identity without Bearer token', async () => {
    if (ctx.isLive) {
      // Live mode note: skipped unless VSM_DEV_BYPASS_URL is provided
      const bypassUrl = process.env.VSM_DEV_BYPASS_URL;
      if (!bypassUrl) return;
      const bypassClient = new ApiClient({ baseUrl: bypassUrl });
      const cfg = await bypassClient.get('/api/v1/auth/config');
      assert.equal(cfg.status, 200);
      assert.equal(cfg.json.authMode, 'dev_bypass');
      const me = await bypassClient.get('/api/v1/auth/me');
      assert.equal(me.status, 200);
      assert.equal(me.json.role, 'admin');
      return;
    }
    const bypassCtx = await createTestContext({ contract: { authMode: 'dev_bypass' } });
    try {
      const cfg = await bypassCtx.client.withoutAuth().get('/api/v1/auth/config');
      assert.equal(cfg.json.authMode, 'dev_bypass');
      const me = await bypassCtx.client.withoutAuth().get('/api/v1/auth/me');
      assert.equal(me.status, 200);
      assert.equal(me.json.role, 'admin');
    } finally {
      await bypassCtx.close();
    }
  });

  // --- F3: Target & Group Listing + Multi-Dimensional Filters (6 tests) ---
  it('T1-F3-01: GET /api/v1/groups returns all 7 seeded CSTServer groups with camelCase fields', async () => {
    assert.equal(groups.length, 7);
    const gids = new Set(groups.map((g) => g.externalGid));
    for (const expected of ['25', '19', '26', '33', '13', '30', '14']) {
      assert.ok(gids.has(expected), `missing group gid=${expected}`);
    }
    assertCamelCaseKeys(groups[0], ['id', 'vendorSlug', 'externalGid', 'regionCode', 'chinaOptimized', 'routeTypes'], 'group');
  });

  it('T1-F3-02: GET /api/v1/targets returns all 29 seeded targets (5 OOS + 24 InStock)', async () => {
    assert.equal(targets.length, 29);
    const oos = targets.filter((t) => t.stockStatus === 'out_of_stock');
    const ins = targets.filter((t) => t.stockStatus === 'in_stock');
    assert.equal(oos.length, 5);
    assert.equal(ins.length, 24);
  });

  it('T1-F3-03: Filter stock_status/stockStatus=out_of_stock returns exact 5 OOS targets', async () => {
    const rCamel = await adminClient.get('/api/v1/targets?stockStatus=out_of_stock');
    const rSnake = await adminClient.get('/api/v1/targets?stock_status=out_of_stock');
    assert.equal(rCamel.status, 200);
    assert.equal(rSnake.status, 200);
    assert.equal(rCamel.json.length, 5);
    assert.equal(rSnake.json.length, 5);
    const pids = new Set(rCamel.json.map((t) => t.externalPid));
    assert.deepEqual(pids, new Set(['356', '292', '291', '309', '154']));
  });

  it('T1-F3-04: Filter routeType=cn2_gia&chinaOptimized=true matches CN2 GIA China-optimized targets', async () => {
    const r = await adminClient.get('/api/v1/targets?routeType=cn2_gia&chinaOptimized=true');
    assert.equal(r.status, 200);
    assert.ok(r.json.length >= 4);
    assert.ok(r.json.some((t) => t.externalPid === '356'));
    for (const t of r.json) {
      assert.ok(t.routeTypes.includes('cn2_gia'));
      assert.equal(t.chinaOptimized, true);
    }
  });

  it('T1-F3-05: Filter groupId=<gid33>&q=LACN2 narrows to gid=33 LACN2 plans including pid=356', async () => {
    const r = await adminClient.get(`/api/v1/targets?groupId=${gid33Group.id}&q=LACN2%20X2`);
    assert.equal(r.status, 200);
    assert.equal(r.json.length, 1);
    assert.equal(r.json[0].externalPid, '356');
  });

  it('T1-F3-06: Filter ?tag=<custom_tag> after PATCH returns matching targets only', async () => {
    const tag = 'e2e-tier1-watch';
    const patch = await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { customTags: [tag] });
    assert.equal(patch.status, 200);
    const r = await adminClient.get(`/api/v1/targets?tag=${encodeURIComponent(tag)}`);
    assert.equal(r.status, 200);
    assert.equal(r.json.length, 1);
    assert.equal(r.json[0].id, pid356Target.id);
    await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { customTags: [] });
  });

  // --- F4: Target Update, URL Guard & Price Alert Config (5 tests) ---
  it('T1-F4-01: PATCH /api/v1/targets/:id persists tags, routeTypes, regionCode, chinaOptimized immediately', async () => {
    const patch = await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, {
      regionCode: 'us-west-test',
      chinaOptimized: true,
      routeTypes: ['cn2_gia', 'as9929'],
      customTags: ['epyc', 'tier1'],
    });
    assert.equal(patch.status, 200);
    assert.equal(patch.json.regionCode, 'us-west-test');
    assert.deepEqual(patch.json.routeTypes, ['cn2_gia', 'as9929']);
    assert.deepEqual(patch.json.customTags, ['epyc', 'tier1']);

    const refetch = await adminClient.get(`/api/v1/targets?q=356`);
    const found = refetch.json.find((t) => t.id === pid356Target.id);
    assert.equal(found.regionCode, 'us-west-test');
    await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, {
      regionCode: 'us-lax',
      routeTypes: ['cn2_gia'],
      customTags: [],
    });
  });

  it('T1-F4-02: PATCH sets valid https customOrderUrl override cleanly', async () => {
    const customUrl = 'https://vendor.example.test/cart?pid=356';
    const patch = await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { customOrderUrl: customUrl });
    assert.equal(patch.status, 200);
    assert.equal(patch.json.customOrderUrl, customUrl);
    await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { customOrderUrl: null });
  });

  it('T1-F4-03: PATCH configures restockAlertEnabled, priceAlertEnabled, targetPriceCents, and cooldowns (default false)', async () => {
    assert.equal(pid356Target.restockAlertEnabled, false);
    assert.equal(pid356Target.priceAlertEnabled, false);
    const patch = await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, {
      restockAlertEnabled: true,
      priceAlertEnabled: true,
      targetPriceCents: 650,
      restockCooldownSecs: 1800,
      priceCooldownSecs: 1800,
    });
    assert.equal(patch.status, 200);
    assert.equal(patch.json.restockAlertEnabled, true);
    assert.equal(patch.json.priceAlertEnabled, true);
    assert.equal(patch.json.targetPriceCents, 650);
    assert.equal(patch.json.restockCooldownSecs, 1800);
    assert.equal(patch.json.priceCooldownSecs, 1800);
    await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, {
      restockAlertEnabled: false,
      priceAlertEnabled: false,
      targetPriceCents: null,
    });
  });

  it('T1-F4-04: PATCH toggles enabled=false and reflects immediately in listing', async () => {
    const p1 = await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { enabled: false });
    assert.equal(p1.status, 200);
    assert.equal(p1.json.enabled, false);
    const p2 = await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { enabled: true });
    assert.equal(p2.status, 200);
    assert.equal(p2.json.enabled, true);
  });

  it('T1-F4-05: Pre-generated orderUrl for pid=356 while out_of_stock matches canonical CSTServer cart URL', async () => {
    assert.equal(pid356Target.stockStatus, 'out_of_stock');
    assert.equal(pid356Target.orderUrl, 'https://cstserver.com/cart.php?a=add&pid=356&mode=console');
  });

  // --- F5: Price & Stock History (5 tests) ---
  it('T1-F5-01: Baseline probe populates initial priceHistory (798 cents) and stockEvents immediately before PG flush', async () => {
    const hist = await adminClient.get(`/api/v1/targets/${pid356Target.id}/history`);
    assert.equal(hist.status, 200);
    assertCamelCaseKeys(hist.json, ['targetId', 'priceHistory', 'stockEvents'], 'history');
    if (!ctx.isLive) {
      assert.equal(hist.json.priceHistory.length, 1);
      assert.equal(hist.json.priceHistory[0].priceAmountCents, 798);
      assert.equal(hist.json.stockEvents.length, 1);
      assert.equal(hist.json.stockEvents[0].fromStatus, 'unknown');
      assert.equal(hist.json.stockEvents[0].toStatus, 'out_of_stock');
    } else {
      assert.ok(hist.json.priceHistory.length >= 1);
      assert.ok(hist.json.priceHistory.some((p) => p.priceAmountCents === 798));
      assert.ok(hist.json.stockEvents.length >= 1);
      assert.ok(hist.json.stockEvents.some((e) => e.fromStatus === 'unknown' && e.toStatus === 'out_of_stock'));
    }
  });

  it('T1-F5-02: GET /history, /events, and /price-history return merged integer cent history', async () => {
    const [h, ev, ph] = await Promise.all([
      adminClient.get(`/api/v1/targets/${pid356Target.id}/history`),
      adminClient.get(`/api/v1/targets/${pid356Target.id}/events`),
      adminClient.get(`/api/v1/targets/${pid356Target.id}/price-history`),
    ]);
    assert.equal(h.status, 200);
    assert.equal(ev.status, 200);
    assert.equal(ph.status, 200);
    assert.equal(ev.json.length, h.json.stockEvents.length);
    assert.equal(ph.json.length, h.json.priceHistory.length);
    assert.ok(Number.isInteger(ph.json[0].priceAmountCents));
  });

  it('T1-F5-03: Price drop (798 -> 599) sets previousPriceAmountCents=798, lowest=599, and isAllTimeLow=true', async () => {
    await ctx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$5.99 USD' });
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    const list = await adminClient.get('/api/v1/targets?q=LACN2%20X2');
    const t = list.json.find((x) => x.externalPid === '356');
    assert.equal(t.priceAmountCents, 599);
    assert.equal(t.previousPriceAmountCents, 798);
    if (!ctx.isLive) {
      assert.equal(t.lowestPriceAmountCents, 599);
      assert.equal(t.isAllTimeLow, true);
    } else {
      assert.ok(t.lowestPriceAmountCents <= 599);
    }
  });

  it('T1-F5-04: Price rise (599 -> 899) updates highestPriceAmountCents=899, keeps lowest=599, clears isAllTimeLow', async () => {
    await ctx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$8.99 USD' });
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    const list = await adminClient.get('/api/v1/targets?q=LACN2%20X2');
    const t = list.json.find((x) => x.externalPid === '356');
    assert.equal(t.priceAmountCents, 899);
    assert.ok(t.highestPriceAmountCents >= 899);
    if (!ctx.isLive) {
      assert.equal(t.highestPriceAmountCents, 899);
      assert.equal(t.lowestPriceAmountCents, 599);
    }
    assert.equal(t.isAllTimeLow, false);
    await ctx.mocks.cstServer.resetAllModes();
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
  });

  it('T1-F5-05: Stock transitions out_of_stock -> in_stock -> out_of_stock append reverse-chronological stockEvents', async () => {
    const beforeEv = (await adminClient.get(`/api/v1/targets/${pid356Target.id}/events`)).json.length;
    await ctx.mocks.cstServer.setMode('33', 'restock_pid_356');
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    await ctx.mocks.cstServer.setMode('33', 'oos_pid_356');
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    const afterEv = (await adminClient.get(`/api/v1/targets/${pid356Target.id}/events`)).json;
    assert.equal(afterEv.length, beforeEv + 2);
    // Reverse-chronological order (newest first)
    assert.equal(afterEv[0].fromStatus, 'in_stock');
    assert.equal(afterEv[0].toStatus, 'out_of_stock');
    assert.equal(afterEv[1].fromStatus, 'out_of_stock');
    assert.equal(afterEv[1].toStatus, 'in_stock');
    await ctx.mocks.cstServer.resetAllModes();
  });

  // --- F6: 3-Tier Promo Codes (5 tests) ---
  it('T1-F6-01: POST /api/v1/promos creates vendor-scoped promo immediately', async () => {
    const r = await adminClient.post('/api/v1/promos', {
      scopeType: 'vendor',
      vendorSlug: 'cstserver',
      code: 'VSMVENDOR10',
      discountLabel: '10% OFF',
      enabled: true,
    });
    assert.ok([200, 201].includes(r.status));
    assertCamelCaseKeys(r.json, ['id', 'scopeType', 'vendorSlug', 'code', 'discountLabel', 'enabled'], 'promo');
    createdPromoIds.push(r.json.id);
  });

  it('T1-F6-02: POST /api/v1/promos creates group-scoped and target-scoped promos', async () => {
    const rGrp = await adminClient.post('/api/v1/promos', {
      scopeType: 'group',
      groupId: gid33Group.id,
      code: 'VSMGRP15',
      discountLabel: '15% OFF LACN2',
      enabled: true,
    });
    const rTgt = await adminClient.post('/api/v1/promos', {
      scopeType: 'target',
      targetId: pid356Target.id,
      code: 'VSMTGT20',
      discountLabel: '20% OFF X2',
      enabled: true,
    });
    assert.ok([200, 201].includes(rGrp.status));
    assert.ok([200, 201].includes(rTgt.status));
    createdPromoIds.push(rGrp.json.id, rTgt.json.id);
  });

  it('T1-F6-03: TargetView aggregates active vendor + group + target promos on pid=356, vendor-only on gid=25', async () => {
    const res = await adminClient.get('/api/v1/targets');
    const t356 = res.json.find((t) => t.externalPid === '356');
    const t292 = res.json.find((t) => t.externalPid === '292');
    const codes356 = new Set(t356.activePromos.map((p) => p.code));
    const codes292 = new Set(t292.activePromos.map((p) => p.code));
    assert.ok(codes356.has('VSMVENDOR10') && codes356.has('VSMGRP15') && codes356.has('VSMTGT20'));
    assert.ok(codes292.has('VSMVENDOR10') && !codes292.has('VSMGRP15') && !codes292.has('VSMTGT20'));
  });

  it('T1-F6-04: PATCH /api/v1/promos/:id updates discountLabel and disabled promo disappears from aggregation', async () => {
    const promos = (await adminClient.get('/api/v1/promos')).json;
    const tgtPromo = promos.find((p) => p.code === 'VSMTGT20');
    const patch = await adminClient.patch(`/api/v1/promos/${tgtPromo.id}`, {
      discountLabel: '25% OFF X2',
      enabled: false,
    });
    assert.equal(patch.status, 200);
    assert.equal(patch.json.enabled, false);
    const t356 = (await adminClient.get('/api/v1/targets?q=356')).json.find((t) => t.externalPid === '356');
    assert.ok(!t356.activePromos.some((p) => p.code === 'VSMTGT20'));
  });

  it('T1-F6-05: DELETE /api/v1/promos/:id removes promo permanently', async () => {
    for (const id of createdPromoIds) {
      const del = await adminClient.delete(`/api/v1/promos/${id}`);
      assert.equal(del.status, 204);
    }
    const remaining = (await adminClient.get('/api/v1/promos')).json;
    const remainingIds = new Set(remaining.map((p) => p.id));
    for (const id of createdPromoIds) {
      assert.ok(!remainingIds.has(id), `deleted promo ${id} must not remain`);
    }
    if (!ctx.isLive) {
      assert.equal(remaining.length, 0);
    }
  });

  // --- F7: Manual Probe, Discovery, 29-Plan Parse & SHA-256 Fast Path (5 tests) ---
  it('T1-F7-01: POST /api/v1/probes/trigger sends X-Requested-With: XMLHttpRequest and Accept-Encoding: br, gzip', async () => {
    await ctx.mocks.cstServer.clearRequestLog();
    const r = await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    assert.equal(r.status, 200);
    const log = (await ctx.mocks.cstServer.getRequestLog()).filter((e) => e.gid === '33');
    assert.ok(log.length >= 1);
    assert.equal(String(log[0].headers['x-requested-with']).toLowerCase(), 'xmlhttprequest');
    assert.ok(String(log[0].headers['accept-encoding']).toLowerCase().includes('br'));
  });

  it('T1-F7-02: Parser excludes .availability child text from pid=356 plan name', async () => {
    const t356 = (await adminClient.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
    assert.equal(t356.name, 'CVM EPYC LACN2 X2');
    assert.ok(!t356.name.includes('缺货'));
  });

  it('T1-F7-03: Repeated probe on unchanged HTML hits SHA-256 fast path without duplicate history rows', async () => {
    const beforeHist = (await adminClient.get(`/api/v1/targets/${pid356Target.id}/history`)).json;
    const p = await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    assert.equal(p.status, 200);
    if (p.json.outcomes?.[0]?.kind) {
      assert.equal(p.json.outcomes[0].kind, 'unchanged');
    }
    const afterHist = (await adminClient.get(`/api/v1/targets/${pid356Target.id}/history`)).json;
    assert.equal(afterHist.priceHistory.length, beforeHist.priceHistory.length);
    assert.equal(afterHist.stockEvents.length, beforeHist.stockEvents.length);
  });

  it('T1-F7-04: POST /api/v1/discovery/trigger discovers newly added gid=99 despite dynamic csrfToken', async () => {
    const subCtx = await createTestContext();
    try {
      await subCtx.client.post('/api/v1/discovery/trigger', {});
      await subCtx.mocks.cstServer.addDiscoveredGroup({ externalGid: '99', name: 'SG BGP Direct', regionCode: 'sg-sin' });
      const d2 = await subCtx.client.post('/api/v1/discovery/trigger', {});
      assert.equal(d2.status, 200);
      const grps = (await subCtx.client.get('/api/v1/groups')).json;
      assert.ok(grps.some((g) => g.externalGid === '99'));
    } finally {
      await subCtx.mocks.cstServer.resetDiscovery();
      await subCtx.close();
    }
  });

  it('T1-F7-05: Fullwidth digits and currency (＄９．９９ / ２核 ４Ｇ) normalize to integer cents and NFKC specs', async () => {
    const res = await adminClient.get('/api/v1/targets?q=1H%20US%20KVM%20CLOUD');
    const t159 = res.json.find((t) => t.externalPid === '159');
    assert.ok(t159, 'pid=159 fullwidth fixture must exist');
    assert.equal(t159.priceAmountCents, 999);
    assert.ok(t159.specs.some((s) => s.includes('2核 4G')));
  });

  // --- F8: SMTP Settings & Test Email (5 tests) ---
  it('T1-F8-01: PUT /api/v1/settings/smtp saves encrypted config and GET masks password/username', async () => {
    const put = await adminClient.put('/api/v1/settings/smtp', {
      enabled: true,
      host: '127.0.0.1',
      port: ctx.mocks.smtpSink.plainPort,
      username: 'alert-sender@example.test',
      password: 'test-smtp-auth-code',
      from: '',
      to: ['ops@example.test'],
      allowInsecurePlain: true,
    });
    assert.equal(put.status, 200);
    const get = await adminClient.get('/api/v1/settings/smtp');
    assert.equal(get.status, 200);
    assertCamelCaseKeys(get.json, ['enabled', 'host', 'port', 'usernameHint', 'hasPassword', 'from'], 'smtp');
    assert.equal(get.json.hasPassword, true);
    assert.ok(!get.text.includes('test-smtp-auth-code'), 'plaintext SMTP password must never be returned');
  });

  it('T1-F8-02: POST /api/v1/settings/smtp/test sends multipart text/plain + text/html email to Mock SMTP Sink', async () => {
    await ctx.mocks.smtpSink.clear();
    const r = await adminClient.post('/api/v1/settings/smtp/test', {});
    assert.equal(r.status, 200);
    const msgs = await ctx.mocks.smtpSink.getMessages();
    assert.equal(msgs.length, 1);
    assert.ok(msgs[0].textBody.length > 0 && msgs[0].htmlBody.length > 0);
  });

  it('T1-F8-03: Empty SMTP_FROM falls back to SMTP_USERNAME and passes strict 163 MAIL FROM == AUTH check', async () => {
    await ctx.mocks.smtpSink.clear();
    await adminClient.put('/api/v1/settings/smtp', {
      enabled: true,
      host: '127.0.0.1',
      port: ctx.mocks.smtpSink.plainPort,
      username: 'alert-sender@example.test',
      password: 'test-smtp-auth-code',
      from: '',
      to: ['ops@example.test'],
      allowInsecurePlain: true,
    });
    const r = await adminClient.post('/api/v1/settings/smtp/test', {});
    assert.equal(r.status, 200);
    assert.equal(await ctx.mocks.smtpSink.getLastError(), null);
    const msgs = await ctx.mocks.smtpSink.getMessages();
    assert.equal(msgs[0].mailFrom, 'alert-sender@example.test');
  });

  it('T1-F8-04: SMTP port 465 with unset TLS flags resolves useTls=true/useStarttls=false and initiates implicit TLS ClientHello', async () => {
    await ctx.mocks.smtpSink.clear();
    const put465 = await adminClient.put('/api/v1/settings/smtp', {
      enabled: true,
      host: '127.0.0.1',
      port: 465,
      username: 'tls-sender@example.test',
      password: 'test-tls-auth-code',
      from: '',
      to: ['ops@example.test'],
    });
    assert.equal(put465.status, 200);
    assert.equal(put465.json.port, 465);
    assert.equal(put465.json.useTls, true, 'port 465 with unset TLS flags must resolve useTls=true');
    assert.equal(put465.json.useStarttls, false, 'port 465 with unset TLS flags must resolve useStarttls=false');

    if (!ctx.isLive) {
      // Contract mode: test directly with saved port=465 config (zero explicit useTls override)
      const r = await adminClient.post('/api/v1/settings/smtp/test', {});
      assert.equal(r.status, 200);
      const stats = await ctx.mocks.smtpSink.getTlsStats();
      assert.ok(stats.tlsClientHelloCount >= 1);
    } else {
      // Live mode: also verify ClientHello against mock tlsPort (rustls may reject untrusted self-signed cert unless test CA is installed)
      await adminClient.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.tlsPort,
        username: 'tls-sender@example.test',
        password: 'test-tls-auth-code',
        from: '',
        to: ['ops@example.test'],
        useTls: true,
      });
      const r = await adminClient.post('/api/v1/settings/smtp/test', {});
      assert.ok([200, 502].includes(r.status));
      const stats = await ctx.mocks.smtpSink.getTlsStats();
      assert.ok(stats.tlsClientHelloCount >= 1);
    }
  });

  it('T1-F8-05: Restock email includes active promo code, discount label, and "立即下单" CTA in text and HTML', async () => {
    const subCtx = await createTestContext();
    let promoId = null;
    let tgt = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, {
        restockAlertEnabled: true,
        ...(subCtx.isLive ? { restockCooldownSecs: 0 } : {}),
      });
      const pRes = await subCtx.client.post('/api/v1/promos', {
        scopeType: 'target',
        targetId: tgt.id,
        code: 'RESTOCK15',
        discountLabel: '15% OFF',
        enabled: true,
      });
      promoId = pRes.json?.id || null;
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'restock@example.test',
        password: 'test-restock-pass',
        from: '',
        to: ['admin@example.test'],
        allowInsecurePlain: true,
      });
      await subCtx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      const msgs = await waitForSmtpMessages(subCtx.mocks.smtpSink, 1);
      assert.equal(msgs.length, 1);
      assert.ok(msgs[0].textBody.includes('RESTOCK15') && msgs[0].htmlBody.includes('RESTOCK15'));
      assert.ok(msgs[0].textBody.includes('立即下单') && msgs[0].htmlBody.includes('立即下单'));
      assert.ok(msgs[0].ctaUrls.some((u) => u.includes('pid=356')));
    } finally {
      if (subCtx.isLive && tgt) {
        if (promoId) await subCtx.client.delete(`/api/v1/promos/${promoId}`);
        await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, { restockCooldownSecs: 1800 });
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  // --- F9: Real-Time SSE Stream & Audit/Alert Logs (5 tests) ---
  it('T1-F9-01: GET /api/v1/events/stream returns 200 text/event-stream with Cache-Control: no-cache', async () => {
    const sse = await adminClient.openSse('/api/v1/events/stream');
    assert.equal(sse.ok, true);
    assert.equal(sse.status, 200);
    assert.ok((sse.headers.get('content-type') || '').includes('text/event-stream'));
    assert.ok((sse.headers.get('cache-control') || '').includes('no-cache'));
    await sse.stream.close();
  });

  it('T1-F9-02: Restock probe pushes live SSE event with zero delay before PG flush', async () => {
    const subCtx = await createTestContext();
    let sse;
    let tgt = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      sse = await subCtx.client.openSse('/api/v1/events/stream');
      assert.equal(sse.ok, true);
      await subCtx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      const ev = await sse.stream.waitForEvent((e) => e.event === 'stock_changed' && e.data?.targetId === tgt.id);
      assert.equal(ev.data.payload.toStatus, 'in_stock');
    } finally {
      await sse?.stream?.close();
      if (subCtx.isLive && tgt) {
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  it('T1-F9-03: Price drop probe pushes live SSE price_changed event with updated cents', async () => {
    const subCtx = await createTestContext();
    let sse;
    let tgt = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      sse = await subCtx.client.openSse('/api/v1/events/stream');
      await subCtx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$6.50 USD' });
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      const ev = await sse.stream.waitForEvent((e) => e.event === 'price_changed' && e.data?.targetId === tgt.id);
      assert.equal(ev.data.payload.currentCents, 650);
      const tAfter = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.id === tgt.id);
      if (!subCtx.isLive) {
        assert.equal(tAfter.lowestPriceAmountCents, 650);
      } else {
        assert.ok(tAfter.lowestPriceAmountCents <= 650);
      }
    } finally {
      await sse?.stream?.close();
      if (subCtx.isLive && tgt) {
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  it('T1-F9-04: GET /api/v1/alerts returns audit log entries with camelCase fields', async () => {
    const r = await adminClient.get('/api/v1/alerts');
    assert.equal(r.status, 200);
    assert.ok(Array.isArray(r.json) && r.json.length >= 1);
    assertCamelCaseKeys(r.json[0], ['id', 'eventType', 'recipientSummary', 'status', 'createdAt'], 'alert');
  });

  it('T1-F9-05: GET /api/v1/alerts masks sensitive credentials and tokens', async () => {
    const r = await adminClient.get('/api/v1/alerts');
    assert.equal(r.status, 200);
    assert.ok(!r.text.includes('test-smtp-auth-code'));
    assert.ok(!r.text.includes('test-tls-auth-code'));
  });

  // --- F10: SPA Serving & Frontend/UI HTTP Contract (5 tests) ---
  it('T1-F10-01: GET / serves text/html SPA root with <div id="root">', async () => {
    const r = await adminClient.withoutAuth().get('/');
    assert.equal(r.status, 200);
    assert.ok((r.headers.get('content-type') || '').includes('text/html'));
    assert.ok(r.text.includes('id="root"'));
  });

  it('T1-F10-02: GET /auth/callback and GET /signin return SPA index.html (200 OK)', async () => {
    const [cb, si] = await Promise.all([
      adminClient.withoutAuth().get('/auth/callback?code=test-code&state=test-state'),
      adminClient.withoutAuth().get('/signin'),
    ]);
    assert.equal(cb.status, 200);
    assert.equal(si.status, 200);
    assert.ok(cb.text.includes('id="root"') && si.text.includes('id="root"'));
  });

  it('T1-F10-03: Unknown client path returns SPA HTML while unknown /api/v1/* returns JSON 404', async () => {
    const spa = await adminClient.withoutAuth().get('/dashboard/unknown-route');
    const api = await adminClient.get('/api/v1/nonexistent-endpoint');
    assert.equal(spa.status, 200);
    assert.ok(spa.text.includes('id="root"'));
    assert.equal(api.status, 404);
    assert.ok((api.headers.get('content-type') || '').includes('application/json'));
  });

  it('T1-F10-04: TargetView DTO exposes all camelCase fields consumed by Dashboard & HistoryDrawer', async () => {
    const r = await adminClient.get('/api/v1/targets');
    assert.equal(r.status, 200);
    assertCamelCaseKeys(
      r.json[0],
      [
        'id',
        'groupId',
        'name',
        'specs',
        'stockStatus',
        'priceAmountCents',
        'previousPriceAmountCents',
        'lowestPriceAmountCents',
        'highestPriceAmountCents',
        'isAllTimeLow',
        'orderUrl',
        'customOrderUrl',
        'storeUrl',
        'activePromos',
        'routeTypes',
        'chinaOptimized',
      ],
      'TargetView',
    );
  });

  it('T1-F10-05: Opaque-box SPA HTTP/JSON/UI-DTO contract validates PKCE config, assets, and drawer endpoints without shelling out', async () => {
    const htmlRes = await adminClient.withoutAuth().get('/');
    assert.equal(htmlRes.status, 200);
    const scriptMatch = /<script\b[^>]*\bsrc=["']([^"']+\.js(?:\?[^"']*)?)["']/i.exec(htmlRes.text);
    const cssMatch =
      /<link\b[^>]*\brel=["']stylesheet["'][^>]*\bhref=["']([^"']+\.css(?:\?[^"']*)?)["']/i.exec(htmlRes.text) ||
      /<link\b[^>]*\bhref=["']([^"']+\.css(?:\?[^"']*)?)["'][^>]*\brel=["']stylesheet["']/i.exec(htmlRes.text);
    assert.ok(scriptMatch, 'index.html must reference a bundled .js script');
    assert.ok(cssMatch, 'index.html must reference a bundled .css stylesheet');

    const [jsRes, cssRes, authCfg, targetsRes, histRes] = await Promise.all([
      adminClient.withoutAuth().get(scriptMatch[1]),
      adminClient.withoutAuth().get(cssMatch[1]),
      adminClient.withoutAuth().get('/api/v1/auth/config'),
      adminClient.get('/api/v1/targets'),
      adminClient.get(`/api/v1/targets/${pid356Target.id}/history`),
    ]);
    assert.equal(jsRes.status, 200);
    assert.equal(cssRes.status, 200);
    assert.ok((jsRes.headers.get('content-type') || '').includes('javascript'));
    assert.ok((cssRes.headers.get('content-type') || '').includes('text/css'));
    assertCamelCaseKeys(authCfg.json, ['authMode', 'issuerUrl', 'clientId', 'scopes'], 'SPA authConfig');
    assert.ok(Array.isArray(targetsRes.json) && targetsRes.json.length === 29);
    assertCamelCaseKeys(histRes.json, ['targetId', 'priceHistory', 'stockEvents'], 'SPA TargetHistoryDrawer');
    assertUuidV4(histRes.json.targetId, 'history.targetId');
  });
});
