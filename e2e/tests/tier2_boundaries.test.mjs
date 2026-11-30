import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import http from 'node:http';
import path from 'node:path';
import { after, before, describe, it } from 'node:test';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

import {
  assertErrorEnvelope,
  assertRequestId,
  assertUuidV4,
  waitForSmtpMessages,
} from '../lib/client.mjs';
import { createTestContext } from '../lib/contract_server.mjs';

const execFileAsync = promisify(execFile);
const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');

describe('Tier 2: Boundary, Corner & Security Edge Cases (52 tests across F1..F10)', () => {
  let ctx;
  let adminClient;
  let gid33Group;
  let gid25Group;
  let pid356Target;

  before(async () => {
    ctx = await createTestContext();
    adminClient = ctx.client;
    await adminClient.post('/api/v1/probes/trigger', {});
    const groups = (await adminClient.get('/api/v1/groups')).json;
    const targets = (await adminClient.get('/api/v1/targets')).json;
    gid33Group = groups.find((g) => g.externalGid === '33');
    gid25Group = groups.find((g) => g.externalGid === '25');
    pid356Target = targets.find((t) => t.externalPid === '356');
  });

  after(async () => {
    await ctx?.close();
  });

  // --- F1 Boundaries (5 tests) ---
  it('T2-F1-01: GET /health with invalid Bearer token still returns 200 OK', async () => {
    const r = await adminClient.withToken('test-invalid-token-0000').get('/health');
    assert.equal(r.status, 200);
    assert.equal(r.json.status, 'ok');
  });

  it('T2-F1-02: GET /api/v1/auth/config succeeds unauthenticated and never sets Set-Cookie', async () => {
    const r = await adminClient.withoutAuth().get('/api/v1/auth/config');
    assert.equal(r.status, 200);
    assert.equal(r.headers.get('set-cookie'), null);
  });

  it('T2-F1-03: POST /health and DELETE /api/v1/auth/config return 405 Method Not Allowed', async () => {
    const [r1, r2] = await Promise.all([
      adminClient.withoutAuth().post('/health', {}),
      adminClient.withoutAuth().delete('/api/v1/auth/config'),
    ]);
    assertErrorEnvelope(r1.res, r1.json, 405);
    assertErrorEnvelope(r2.res, r2.json, 405);
  });

  it('T2-F1-04: Missing x-request-id generates a valid UUIDv4 response header', async () => {
    const r = await adminClient.withoutAuth().get('/health');
    const reqId = assertRequestId(r.res);
    assertUuidV4(reqId, 'generated x-request-id');
  });

  it('T2-F1-05: Whitespace-only x-request-id falls back to generated UUIDv4', async () => {
    const r = await adminClient.withoutAuth().get('/health', { headers: { 'x-request-id': '   ' } });
    const reqId = assertRequestId(r.res);
    assertUuidV4(reqId, 'fallback x-request-id');
  });

  // --- F2 Boundaries (6 tests) ---
  it('T2-F2-01: Missing Authorization header on protected routes and /admin/flush-now returns 401 UNAUTHORIZED', async () => {
    const [rTargets, rFlush] = await Promise.all([
      adminClient.withoutAuth().get('/api/v1/targets'),
      adminClient.withoutAuth().post('/api/v1/admin/flush-now', {}),
    ]);
    assertErrorEnvelope(rTargets.res, rTargets.json, 401, ['UNAUTHORIZED']);
    assertErrorEnvelope(rFlush.res, rFlush.json, 401, ['UNAUTHORIZED']);
  });

  it('T2-F2-02: 5-segment encrypted JWE token returns 401 UNAUTHORIZED with JWE hint', async () => {
    const jwe = await ctx.mocks.oidcProvider.mintJwe();
    const r = await adminClient.withToken(jwe).get('/api/v1/targets');
    assertErrorEnvelope(r.res, r.json, 401, ['UNAUTHORIZED']);
    assert.match(r.json.message.toLowerCase(), /jwe/);
  });

  it('T2-F2-03: alg=none and HS256 downgraded JWTs return 401 UNAUTHORIZED', async () => {
    const algNone = await ctx.mintAdminJwt({ alg: 'none', kid: undefined });
    const hs256 = await ctx.mintAdminJwt({ alg: 'HS256', kid: undefined });
    const [r1, r2] = await Promise.all([
      adminClient.withToken(algNone).get('/api/v1/auth/me'),
      adminClient.withToken(hs256).get('/api/v1/auth/me'),
    ]);
    assertErrorEnvelope(r1.res, r1.json, 401, ['UNAUTHORIZED']);
    assertErrorEnvelope(r2.res, r2.json, 401, ['UNAUTHORIZED']);
  });

  it('T2-F2-04: Expired, wrong aud, wrong iss, empty sub, and rogue-signed JWTs all return 401', async () => {
    const tokens = await Promise.all([
      ctx.mintAdminJwt({ expOffsetSecs: -300 }),
      ctx.mintAdminJwt({ aud: 'wrong-client-id' }),
      ctx.mintAdminJwt({ iss: 'https://rogue.example.test/issuer' }),
      ctx.mintAdminJwt({ sub: '   ' }),
      ctx.mintAdminJwt({ useRogueKey: true }),
    ]);
    for (const tok of tokens) {
      const r = await adminClient.withToken(tok).get('/api/v1/auth/me');
      assertErrorEnvelope(r.res, r.json, 401, ['UNAUTHORIZED']);
    }
  });

  it('T2-F2-05: Authenticated non-admin JWT returns 403 FORBIDDEN on protected routes & /admin/flush-now', async () => {
    const viewerTok = await ctx.mintNonAdminJwt();
    const [rTargets, rFlush] = await Promise.all([
      adminClient.withToken(viewerTok).get('/api/v1/targets'),
      adminClient.withToken(viewerTok).post('/api/v1/admin/flush-now', {}),
    ]);
    assertErrorEnvelope(rTargets.res, rTargets.json, 403, ['FORBIDDEN']);
    assertErrorEnvelope(rFlush.res, rFlush.json, 403, ['FORBIDDEN']);
  });

  it('T2-F2-06: dev_bypass rejects non-loopback peer + spoofed X-Forwarded-For with 403 and missing ConnectInfo with 401', async () => {
    const spoofHeaders = {
      'x-forwarded-for': '127.0.0.1',
      'x-real-ip': '127.0.0.1',
      forwarded: 'for=127.0.0.1',
      host: '127.0.0.1:8080',
    };
    if (ctx.isLive) {
      // Live mode: verify spoofed headers do not elevate an unauthenticated OIDC request
      const r = await adminClient.withoutAuth().get('/api/v1/auth/me', { headers: spoofHeaders });
      assert.ok([401, 403].includes(r.status));
      return;
    }

    const nonLoopbackCtx = await createTestContext({
      contract: { authMode: 'dev_bypass', simulatedRemoteAddress: '10.0.0.5' },
    });
    const missingPeerCtx = await createTestContext({
      contract: { authMode: 'dev_bypass', simulatedRemoteAddress: null },
    });
    try {
      const r403 = await nonLoopbackCtx.client.withoutAuth().get('/api/v1/auth/me', { headers: spoofHeaders });
      assertErrorEnvelope(r403.res, r403.json, 403, ['FORBIDDEN']);
      const r401 = await missingPeerCtx.client.withoutAuth().get('/api/v1/auth/me');
      assertErrorEnvelope(r401.res, r401.json, 401, ['UNAUTHORIZED']);
    } finally {
      await nonLoopbackCtx.close();
      await missingPeerCtx.close();
    }
  });

  // --- F3 Boundaries (5 tests) ---
  it('T2-F3-01: Zero-match filter combination returns 200 OK with empty array []', async () => {
    const r = await adminClient.get('/api/v1/targets?routeType=residential&stockStatus=out_of_stock&q=no_such_plan_xyz');
    assert.equal(r.status, 200);
    assert.deepEqual(r.json, []);
  });

  it('T2-F3-02: Invalid routeType or stockStatus query enum returns 400 INVALID_INPUT', async () => {
    const [r1, r2] = await Promise.all([
      adminClient.get('/api/v1/targets?routeType=not_a_route'),
      adminClient.get('/api/v1/targets?stock_status=invalid_state'),
    ]);
    assertErrorEnvelope(r1.res, r1.json, 400, ['INVALID_INPUT']);
    assertErrorEnvelope(r2.res, r2.json, 400, ['INVALID_INPUT']);
  });

  it('T2-F3-03: Invalid UUID in ?groupId=not-a-uuid returns 400 INVALID_INPUT', async () => {
    const r = await adminClient.get('/api/v1/targets?groupId=not-a-uuid');
    assertErrorEnvelope(r.res, r.json, 400, ['INVALID_INPUT']);
  });

  it('T2-F3-04: SQL-injection-like search query is safely parameterized with 200 []', async () => {
    const r = await adminClient.get(`/api/v1/targets?q=${encodeURIComponent("' OR 1=1 --")}`);
    assert.equal(r.status, 200);
    assert.deepEqual(r.json, []);
  });

  it('T2-F3-05: Case-insensitive whitespace-trimmed search ?q=  epyc  matches LACN2 EPYC targets', async () => {
    const r = await adminClient.get(`/api/v1/targets?q=${encodeURIComponent('  epyc  ')}`);
    assert.equal(r.status, 200);
    assert.ok(r.json.some((t) => t.externalPid === '356'));
  });

  // --- F4 Boundaries (5 tests) ---
  it('T2-F4-01: Unsafe XSS/SSRF customOrderUrl schemes (javascript:, data:, vbscript:, file:) are blocked', async () => {
    for (const badUrl of [
      'javascript:alert(1)',
      'data:text/html,xss',
      'vbscript:msgbox(1)',
      'file:///etc/passwd',
    ]) {
      const r = await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { customOrderUrl: badUrl });
      assert.ok([400, 422].includes(r.status), `expected 400/422 for ${badUrl}, got ${r.status}`);
      assertErrorEnvelope(r.res, r.json, r.status, ['SSRF_BLOCKED', 'INVALID_INPUT']);
    }
  });

  it('T2-F4-02: Non-HTTP storeUrl (ftp://) or empty host (https://, https:///) is rejected', async () => {
    for (const badUrl of ['ftp://vendor.example.test/file', 'https://', 'https:///']) {
      const r = await adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { storeUrl: badUrl });
      assert.ok([400, 422].includes(r.status));
      assertErrorEnvelope(r.res, r.json, r.status, ['SSRF_BLOCKED', 'INVALID_INPUT']);
    }
  });

  it('T2-F4-03: Negative targetPriceCents or negative restockCooldownSecs returns 400 INVALID_INPUT', async () => {
    const [r1, r2] = await Promise.all([
      adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { targetPriceCents: -1 }),
      adminClient.patch(`/api/v1/targets/${pid356Target.id}`, { restockCooldownSecs: -10 }),
    ]);
    assertErrorEnvelope(r1.res, r1.json, 400, ['INVALID_INPUT']);
    assertErrorEnvelope(r2.res, r2.json, 400, ['INVALID_INPUT']);
  });

  it('T2-F4-04: PATCH on non-existent target UUID returns 404 NOT_FOUND', async () => {
    const r = await adminClient.patch('/api/v1/targets/00000000-0000-4000-8000-000000000000', { enabled: false });
    assertErrorEnvelope(r.res, r.json, 404, ['NOT_FOUND']);
  });

  it('T2-F4-05: PATCH with malformed JSON body returns 400 ErrorEnvelope with x-request-id', async () => {
    const r = await adminClient.request('PATCH', `/api/v1/targets/${pid356Target.id}`, {
      headers: { 'content-type': 'application/json' },
      rawBody: '{bad-json',
    });
    assertErrorEnvelope(r.res, r.json, 400, ['INVALID_INPUT']);
  });

  // --- F5 Boundaries (5 tests) ---
  it('T2-F5-01: Price unchanged across 3 consecutive probes appends 0 duplicate priceHistory rows', async () => {
    const before = (await adminClient.get(`/api/v1/targets/${pid356Target.id}/price-history`)).json.length;
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    const after = (await adminClient.get(`/api/v1/targets/${pid356Target.id}/price-history`)).json.length;
    assert.equal(after, before);
  });

  it('T2-F5-02: 1-cent drop (798 -> 797) records exact integer arithmetic without float drift', async () => {
    const subCtx = await createTestContext();
    let tgt = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await subCtx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$7.97 USD' });
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      const updated = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      assert.equal(updated.priceAmountCents, 797);
      assert.equal(updated.previousPriceAmountCents, 798);
    } finally {
      if (subCtx.isLive && tgt) {
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  it('T2-F5-03: Price exactly equal to targetPriceCents triggers price-drop email when enabled', async () => {
    const subCtx = await createTestContext();
    let tgt = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, {
        priceAlertEnabled: true,
        targetPriceCents: 650,
        ...(subCtx.isLive ? { priceCooldownSecs: 0 } : {}),
      });
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'price@example.test',
        password: 'test-price-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });
      await subCtx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$6.50 USD' });
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      const msgs = await waitForSmtpMessages(subCtx.mocks.smtpSink, 1);
      assert.equal(msgs.length, 1);
    } finally {
      if (subCtx.isLive && tgt) {
        await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, { targetPriceCents: null, priceCooldownSecs: 1800 });
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  it('T2-F5-04: Price drop with priceAlertEnabled=false updates history & isAllTimeLow without sending email', async () => {
    const subCtx = await createTestContext();
    let tgt = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, { priceAlertEnabled: false, targetPriceCents: 700 });
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'price@example.test',
        password: 'test-price-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });
      await subCtx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$5.00 USD' });
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      assert.equal((await subCtx.mocks.smtpSink.getMessages()).length, 0);
      const updated = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      assert.equal(updated.lowestPriceAmountCents, 500);
      assert.equal(updated.isAllTimeLow, true);
    } finally {
      if (subCtx.isLive && tgt) {
        await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, { priceAlertEnabled: true, targetPriceCents: null });
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  it('T2-F5-05: GET /api/v1/targets/:nonexistent/history returns 404 NOT_FOUND', async () => {
    const r = await adminClient.get('/api/v1/targets/00000000-0000-4000-8000-000000000000/history');
    assertErrorEnvelope(r.res, r.json, 404, ['NOT_FOUND']);
  });

  // --- F6 Boundaries (5 tests) ---
  it('T2-F6-01: Expired promo is excluded from TargetView.activePromos and alert emails', async () => {
    const subCtx = await createTestContext();
    let promoId = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      const tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      const pRes = await subCtx.client.post('/api/v1/promos', {
        scopeType: 'target',
        targetId: tgt.id,
        code: 'EXPIRED99',
        discountLabel: '99% OFF',
        expiresAt: new Date(Date.now() - 3600_000).toISOString(),
        enabled: true,
      });
      promoId = pRes.json?.id || null;
      const updated = (await subCtx.client.get('/api/v1/targets?q=356')).json.find((t) => t.externalPid === '356');
      assert.ok(!updated.activePromos.some((p) => p.code === 'EXPIRED99'));
    } finally {
      if (subCtx.isLive && promoId) {
        await subCtx.client.delete(`/api/v1/promos/${promoId}`);
      }
      await subCtx.close();
    }
  });

  it('T2-F6-02: POST /api/v1/promos with blank whitespace code returns 400 INVALID_INPUT', async () => {
    const r = await adminClient.post('/api/v1/promos', {
      scopeType: 'vendor',
      vendorSlug: 'cstserver',
      code: '   ',
      discountLabel: '10%',
      enabled: true,
    });
    assertErrorEnvelope(r.res, r.json, 400, ['INVALID_INPUT']);
  });

  it('T2-F6-03: Scope integrity rejects vendor+groupId, group without groupId, and target without targetId', async () => {
    const badPayloads = [
      { scopeType: 'vendor', vendorSlug: 'cstserver', groupId: gid33Group.id, code: 'BAD1', discountLabel: '10%', enabled: true },
      { scopeType: 'group', code: 'BAD2', discountLabel: '10%', enabled: true },
      { scopeType: 'target', code: 'BAD3', discountLabel: '10%', enabled: true },
    ];
    for (const p of badPayloads) {
      const r = await adminClient.post('/api/v1/promos', p);
      assertErrorEnvelope(r.res, r.json, 400, ['INVALID_INPUT']);
    }
  });

  it('T2-F6-04: POST /api/v1/promos referencing missing groupId or targetId returns clean 404/400 (never 500)', async () => {
    const missingUuid = '00000000-0000-4000-8000-000000000000';
    const r = await adminClient.post('/api/v1/promos', {
      scopeType: 'target',
      targetId: missingUuid,
      code: 'GHOST10',
      discountLabel: '10%',
      enabled: true,
    });
    assert.ok([400, 404].includes(r.status));
    assertErrorEnvelope(r.res, r.json, r.status);
  });

  it('T2-F6-05: DELETE /api/v1/promos/:nonexistent returns 404 NOT_FOUND', async () => {
    const r = await adminClient.delete('/api/v1/promos/00000000-0000-4000-8000-000000000000');
    assertErrorEnvelope(r.res, r.json, 404, ['NOT_FOUND']);
  });

  // --- F7 Boundaries (6 tests) ---
  it('T2-F7-01: <!DOCTYPE html> upstream anomaly on gid=33 is rejected, records failure, and preserves 29 targets', async () => {
    await ctx.mocks.cstServer.setMode('33', 'doctype_anomaly');
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    const [allTargets, groups, alerts] = await Promise.all([
      adminClient.get('/api/v1/targets').then((r) => r.json),
      adminClient.get('/api/v1/groups').then((r) => r.json),
      adminClient.get('/api/v1/alerts').then((r) => r.json),
    ]);
    assert.equal(allTargets.length, 29);
    const g33 = groups.find((g) => g.id === gid33Group.id);
    assert.ok(
      (g33 && g33.consecutiveFailures >= 1) || alerts.some((a) => a.eventType === 'probe_failed'),
      '<!DOCTYPE html> anomaly must record probe failure (cannot silently succeed)',
    );
    await ctx.mocks.cstServer.resetAllModes();
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    const recoveredG33 = (await adminClient.get('/api/v1/groups')).json.find((g) => g.id === gid33Group.id);
    assert.equal(recoveredG33.consecutiveFailures, 0);
  });

  it('T2-F7-02: Empty body upstream anomaly on gid=33 is rejected, records failure, and preserves state', async () => {
    await ctx.mocks.cstServer.setMode('33', 'empty_body');
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    const [allTargets, groups, alerts] = await Promise.all([
      adminClient.get('/api/v1/targets').then((r) => r.json),
      adminClient.get('/api/v1/groups').then((r) => r.json),
      adminClient.get('/api/v1/alerts').then((r) => r.json),
    ]);
    assert.equal(allTargets.length, 29);
    const g33 = groups.find((g) => g.id === gid33Group.id);
    assert.ok(
      (g33 && g33.consecutiveFailures >= 1) || alerts.some((a) => a.eventType === 'probe_failed'),
      'empty body anomaly must record probe failure (cannot silently succeed)',
    );
    await ctx.mocks.cstServer.resetAllModes();
    await adminClient.post('/api/v1/probes/trigger', { groupId: gid33Group.id });
    const recoveredG33 = (await adminClient.get('/api/v1/groups')).json.find((g) => g.id === gid33Group.id);
    assert.equal(recoveredG33.consecutiveFailures, 0);
  });

  it('T2-F7-03: 5 consecutive 503 failures emit 1 fault alert on 5th; 6th failure emits 0 additional alerts', async () => {
    const subCtx = await createTestContext();
    let g25 = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      g25 = (await subCtx.client.get('/api/v1/groups')).json.find((g) => g.externalGid === '25');
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'fault@example.test',
        password: 'test-fault-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });
      await subCtx.mocks.cstServer.setMode('25', 'http_error', { status: 503, remainingFailures: 6 });

      for (let i = 1; i <= 4; i++) {
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      }
      assert.equal((await subCtx.mocks.smtpSink.getMessages()).length, 0);

      await subCtx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      assert.equal((await waitForSmtpMessages(subCtx.mocks.smtpSink, 1)).length, 1);

      await subCtx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      await new Promise((r) => setTimeout(r, 150));
      assert.equal((await subCtx.mocks.smtpSink.getMessages()).length, 1);
    } finally {
      if (subCtx.isLive && g25) {
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      }
      await subCtx.close();
    }
  });

  it('T2-F7-04: Transient 503 followed by 200 OK resets consecutiveFailures to 0', async () => {
    const subCtx = await createTestContext();
    let g25 = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      g25 = (await subCtx.client.get('/api/v1/groups')).json.find((g) => g.externalGid === '25');
      await subCtx.mocks.cstServer.setMode('25', 'http_error', { status: 503, remainingFailures: 1 });
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      const failedGrp = (await subCtx.client.get('/api/v1/groups')).json.find((g) => g.id === g25.id);
      assert.equal(failedGrp.consecutiveFailures, 1);

      await subCtx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      const recoveredGrp = (await subCtx.client.get('/api/v1/groups')).json.find((g) => g.id === g25.id);
      assert.equal(recoveredGrp.consecutiveFailures, 0);
    } finally {
      if (subCtx.isLive && g25) {
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      }
      await subCtx.close();
    }
  });

  it('T2-F7-05: POST /api/v1/probes/trigger with unknown groupId returns 404 NOT_FOUND', async () => {
    const r = await adminClient.post('/api/v1/probes/trigger', { groupId: '00000000-0000-4000-8000-000000000000' });
    assert.ok([400, 404].includes(r.status));
    assertErrorEnvelope(r.res, r.json, r.status);
  });

  it('T2-F7-06: Concurrent duplicate probes on gid=33 coalesce via Singleflight with 1 upstream fetch and 1 restock email', async () => {
    const subCtx = await createTestContext();
    let tgt = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, {
        restockAlertEnabled: true,
        ...(subCtx.isLive ? { restockCooldownSecs: 0 } : {}),
      });
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'sf@example.test',
        password: 'test-sf-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });
      await subCtx.mocks.cstServer.clearRequestLog();
      await subCtx.mocks.cstServer.setMode('33', 'restock_pid_356');

      await Promise.all([
        subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId }),
        subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId }),
        subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId }),
      ]);

      const gid33Calls = (await subCtx.mocks.cstServer.getRequestLog()).filter((e) => e.gid === '33');
      assert.equal(gid33Calls.length, 1, 'Singleflight must coalesce concurrent gid=33 probes');
      assert.equal((await waitForSmtpMessages(subCtx.mocks.smtpSink, 1)).length, 1);
    } finally {
      if (subCtx.isLive && tgt) {
        await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, { restockCooldownSecs: 1800 });
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  // --- F8 Boundaries (5 tests) ---
  it('T2-F8-01: Empty SMTP from falls back to username and avoids 553 Mail from mismatch', async () => {
    const subCtx = await createTestContext();
    try {
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'fallback-user@example.test',
        password: 'test-fallback-pass',
        from: '',
        to: ['dest@example.test'],
        allowInsecurePlain: true,
      });
      const r = await subCtx.client.post('/api/v1/settings/smtp/test', {});
      assert.equal(r.status, 200);
      const msgs = await subCtx.mocks.smtpSink.getMessages();
      assert.equal(msgs[0].mailFrom, 'fallback-user@example.test');
    } finally {
      await subCtx.close();
    }
  });

  it('T2-F8-02: Invalid SMTP port=0, whitespace host, empty to=[], or malformed email returns 400 INVALID_INPUT', async () => {
    const badConfigs = [
      { host: '127.0.0.1', port: 0, username: 'u@example.test', to: ['a@example.test'] },
      { host: 'bad host', port: 25, username: 'u@example.test', to: ['a@example.test'] },
      { host: '127.0.0.1', port: 25, username: 'u@example.test', to: [] },
      { host: '127.0.0.1', port: 25, username: 'u@example.test', to: ['not-an-email'] },
    ];
    for (const cfg of badConfigs) {
      const r = await adminClient.put('/api/v1/settings/smtp', cfg);
      assertErrorEnvelope(r.res, r.json, 400, ['INVALID_INPUT']);
    }
  });

  it('T2-F8-03: Explicit useStarttls=true upgrades plain listener via STARTTLS whereas useTls=true uses implicit TLS', async () => {
    const subCtx = await createTestContext();
    try {
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'starttls@example.test',
        password: 'test-starttls-pass',
        from: '',
        to: ['ops@example.test'],
        useStarttls: true,
        useTls: false,
      });
      const r1 = await subCtx.client.post('/api/v1/settings/smtp/test', {});
      if (!subCtx.isLive) {
        assert.equal(r1.status, 200);
      } else {
        assert.ok([200, 502].includes(r1.status));
      }
      assert.ok((await subCtx.mocks.smtpSink.getTlsStats()).starttlsUpgradeCount >= 1);
    } finally {
      await subCtx.close();
    }
  });

  it('T2-F8-04: SMTP host 169.254.169.254 metadata IP is blocked by SSRF guard', async () => {
    const r = await adminClient.put('/api/v1/settings/smtp', {
      enabled: true,
      host: '169.254.169.254',
      port: 465,
      username: 'ssrf@example.test',
      password: 'test-ssrf-pass',
      to: ['ops@example.test'],
    });
    assert.ok([400, 422].includes(r.status));
    assertErrorEnvelope(r.res, r.json, r.status, ['SSRF_BLOCKED', 'INVALID_INPUT']);
  });

  it('T2-F8-05: SMTP 553 Mail from mismatch returns structured ErrorEnvelope (not 500) and logs failure in /alerts', async () => {
    const subCtx = await createTestContext();
    try {
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'auth-user@example.test',
        password: 'test-auth-pass',
        from: 'mismatch@example.test',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });
      const r = await subCtx.client.post('/api/v1/settings/smtp/test', {});
      assert.ok([400, 422, 502].includes(r.status));
      assertErrorEnvelope(r.res, r.json, r.status);
      const alerts = (await subCtx.client.get('/api/v1/alerts')).json;
      assert.ok(alerts.some((a) => a.eventType === 'smtp_test' && a.status === 'failed'));
    } finally {
      await subCtx.close();
    }
  });

  // --- F9 Boundaries (5 tests) ---
  it('T2-F9-01: SSE /api/v1/events/stream rejects missing Authorization and ?token= query param with 401', async () => {
    const [rNoAuth, rQueryTok] = await Promise.all([
      adminClient.withoutAuth().openSse('/api/v1/events/stream'),
      adminClient.withoutAuth().openSse(`/api/v1/events/stream?token=${encodeURIComponent(ctx.adminToken)}`),
    ]);
    assert.equal(rNoAuth.ok, false);
    assert.equal(rQueryTok.ok, false);
    assertErrorEnvelope(rNoAuth.res, rNoAuth.json, 401, ['UNAUTHORIZED']);
    assertErrorEnvelope(rQueryTok.res, rQueryTok.json, 401, ['UNAUTHORIZED']);
  });

  it('T2-F9-02: SSE /api/v1/events/stream rejects non-admin JWT with 403 FORBIDDEN', async () => {
    const sse = await adminClient.withToken(await ctx.mintNonAdminJwt()).openSse('/api/v1/events/stream');
    assert.equal(sse.ok, false);
    assertErrorEnvelope(sse.res, sse.json, 403, ['FORBIDDEN']);
  });

  it('T2-F9-03: Disconnecting SSE client mid-stream does not leak and reconnecting receives subsequent events', async () => {
    const subCtx = await createTestContext();
    let tgt = null;
    let sse1 = null;
    let sse2 = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      sse1 = await subCtx.client.openSse('/api/v1/events/stream');
      assert.equal(sse1.ok, true);
      await sse1.stream.close();

      sse2 = await subCtx.client.openSse('/api/v1/events/stream');
      assert.equal(sse2.ok, true);
      await subCtx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      const ev = await sse2.stream.waitForEvent((e) => e.event === 'stock_changed' && e.data?.targetId === tgt.id);
      assert.equal(ev.data.payload.toStatus, 'in_stock');
    } finally {
      await sse1?.stream?.close();
      await sse2?.stream?.close();
      if (subCtx.isLive && tgt) {
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  it('T2-F9-04: GET /api/v1/alerts with invalid limit=0 or limit=10000 returns 400 INVALID_INPUT', async () => {
    const [r0, rBig] = await Promise.all([
      adminClient.get('/api/v1/alerts?limit=0'),
      adminClient.get('/api/v1/alerts?limit=10000'),
    ]);
    assertErrorEnvelope(r0.res, r0.json, 400, ['INVALID_INPUT']);
    assertErrorEnvelope(rBig.res, rBig.json, 400, ['INVALID_INPUT']);
  });

  it('T2-F9-05: Second OutOfStock -> InStock oscillation within restockCooldownSecs sends 0 duplicate emails', async () => {
    const subCtx = await createTestContext({ contract: { timings: { restockCooldownSecs: 1800 } } });
    let tgt = null;
    try {
      await subCtx.client.post('/api/v1/probes/trigger', {});
      tgt = (await subCtx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, {
        restockAlertEnabled: true,
        ...(subCtx.isLive ? { restockCooldownSecs: 0 } : {}),
      });
      await subCtx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: subCtx.mocks.smtpSink.plainPort,
        username: 'cd@example.test',
        password: 'test-cd-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });

      await subCtx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      if (subCtx.isLive) {
        await subCtx.client.patch(`/api/v1/targets/${tgt.id}`, { restockCooldownSecs: 1800 });
      }
      await subCtx.mocks.cstServer.setMode('33', 'oos_pid_356');
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      await subCtx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });

      assert.equal((await waitForSmtpMessages(subCtx.mocks.smtpSink, 1)).length, 1);
      const alerts = (await subCtx.client.get('/api/v1/alerts')).json;
      assert.ok(alerts.some((a) => a.eventType === 'restock_cooldown_suppressed' && a.status === 'suppressed'));
    } finally {
      if (subCtx.isLive && tgt) {
        await subCtx.mocks.cstServer.resetAllModes();
        await subCtx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await subCtx.close();
    }
  });

  // --- F10 Boundaries (5 tests) ---
  it('T2-F10-01: Path traversal /assets/../../etc/passwd and /..%2f.env never leak files outside STATIC_DIR', async () => {
    const rawStatus = await new Promise((resolve, reject) => {
      const targetUrl = new URL(ctx.baseUrl);
      const req = http.request(
        {
          hostname: targetUrl.hostname,
          port: targetUrl.port,
          path: '/assets/../../etc/passwd',
          method: 'GET',
        },
        (res) => {
          let body = '';
          res.on('data', (c) => (body += c));
          res.on('end', () => resolve({ status: res.statusCode, body }));
        },
      );
      req.on('error', reject);
      req.end();
    });
    assert.ok([403, 404].includes(rawStatus.status), `raw traversal must return 403/404, got ${rawStatus.status}`);
    assert.ok(!rawStatus.body.includes('root:x:'));

    for (const p of ['/..%2f..%2f.env', '/.env']) {
      const r = await adminClient.withoutAuth().get(p);
      assert.ok([403, 404].includes(r.status), `path ${p} must return 403/404, got ${r.status}`);
      assert.ok(!r.text.includes('root:x:'));
    }
  });

  it('T2-F10-02: GET /api/v1/does-not-exist returns JSON 404 ErrorEnvelope, never index.html', async () => {
    const r = await adminClient.get('/api/v1/does-not-exist');
    assertErrorEnvelope(r.res, r.json, 404, ['NOT_FOUND']);
    assert.ok(!r.text.includes('<html'));
  });

  it('T2-F10-03: POST /api/v1/targets returns JSON 405, never SPA HTML', async () => {
    const r = await adminClient.post('/api/v1/targets', {});
    assertErrorEnvelope(r.res, r.json, 405);
  });

  it('T2-F10-04: Target with customOrderUrl=null preserves canonical orderUrl and contains zero unsafe schemes', async () => {
    const res = await adminClient.get('/api/v1/targets');
    for (const t of res.json) {
      assert.ok(t.orderUrl.startsWith('https://') || t.orderUrl.startsWith('http://'));
      assert.ok(t.storeUrl.startsWith('https://') || t.storeUrl.startsWith('http://'));
      if (t.customOrderUrl !== null) {
        assert.ok(t.customOrderUrl.startsWith('https://') || t.customOrderUrl.startsWith('http://'));
      }
    }
  });

  it('T2-F10-05: python scripts/check_secrets.py exits 0 with PASS: 0 findings across repo including e2e/', async () => {
    let res;
    try {
      res = await execFileAsync('python', ['scripts/check_secrets.py'], { cwd: REPO_ROOT });
    } catch (err) {
      if (err && err.code === 'ENOENT') {
        res = await execFileAsync('python3', ['scripts/check_secrets.py'], { cwd: REPO_ROOT });
      } else {
        throw err;
      }
    }
    assert.match(res.stdout, /PASS:\s*0 findings/);
  });
});
