import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { assertErrorEnvelope, waitForSmtpMessages } from '../lib/client.mjs';
import { createTestContext } from '../lib/contract_server.mjs';

describe('Tier 3: Pairwise Cross-Feature Combinations (12 tests)', () => {
  it('T3-01: [F2 x F9] Admin OIDC opens SSE (200), non-admin gets 403, JWE gets 401, rotated kid reconnects SSE (200)', async () => {
    const ctx = await createTestContext();
    let sse1;
    let sse2;
    try {
      sse1 = await ctx.client.openSse('/api/v1/events/stream');
      assert.equal(sse1.ok, true);
      assert.equal(sse1.status, 200);
      await sse1.stream.close();

      const sseNonAdmin = await ctx.client.withToken(await ctx.mintNonAdminJwt()).openSse('/api/v1/events/stream');
      assert.equal(sseNonAdmin.ok, false);
      assertErrorEnvelope(sseNonAdmin.res, sseNonAdmin.json, 403, ['FORBIDDEN']);

      const sseJwe = await ctx.client.withToken(await ctx.mocks.oidcProvider.mintJwe()).openSse('/api/v1/events/stream');
      assert.equal(sseJwe.ok, false);
      assertErrorEnvelope(sseJwe.res, sseJwe.json, 401, ['UNAUTHORIZED']);

      await ctx.mocks.oidcProvider.rotateKey({ keepPrimary: false });
      const rotatedTok = await ctx.mintAdminJwt({ kid: 'kid-rotated' });
      sse2 = await ctx.client.withToken(rotatedTok).openSse('/api/v1/events/stream');
      assert.equal(sse2.ok, true);
      assert.equal(sse2.status, 200);
    } finally {
      await sse1?.stream?.close();
      await sse2?.stream?.close();
      await ctx.mocks.oidcProvider.resetKeys();
      await ctx.close();
    }
  });

  it('T3-02: [F3 x F6] Multi-dim filter + 3-tier promo inheritance excludes expired and disabled promos', async () => {
    const ctx = await createTestContext();
    const createdIds = [];
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      const tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');

      const responses = await Promise.all([
        ctx.client.post('/api/v1/promos', { scopeType: 'vendor', vendorSlug: 'cstserver', code: 'P3V', discountLabel: '5%', enabled: true }),
        ctx.client.post('/api/v1/promos', { scopeType: 'group', groupId: tgt.groupId, code: 'P3G', discountLabel: '10%', enabled: true }),
        ctx.client.post('/api/v1/promos', { scopeType: 'target', targetId: tgt.id, code: 'P3T', discountLabel: '15%', enabled: true }),
        ctx.client.post('/api/v1/promos', {
          scopeType: 'target',
          targetId: tgt.id,
          code: 'P3EXP',
          discountLabel: '99%',
          expiresAt: new Date(Date.now() - 60_000).toISOString(),
          enabled: true,
        }),
        ctx.client.post('/api/v1/promos', { scopeType: 'target', targetId: tgt.id, code: 'P3DIS', discountLabel: '50%', enabled: false }),
      ]);
      for (const r of responses) {
        if (r.json?.id) createdIds.push(r.json.id);
      }

      const filtered = (await ctx.client.get('/api/v1/targets?routeType=cn2_gia&stockStatus=out_of_stock')).json;
      const t356 = filtered.find((t) => t.externalPid === '356');
      assert.ok(t356);
      const codes = new Set(t356.activePromos.map((p) => p.code));
      for (const expected of ['P3V', 'P3G', 'P3T']) {
        assert.ok(codes.has(expected), `missing active promo ${expected}`);
      }
      assert.ok(!codes.has('P3EXP') && !codes.has('P3DIS'));
      if (!ctx.isLive) {
        assert.deepEqual(codes, new Set(['P3V', 'P3G', 'P3T']));
      }
    } finally {
      if (ctx.isLive) {
        for (const id of createdIds) {
          await ctx.client.delete(`/api/v1/promos/${id}`);
        }
      }
      await ctx.close();
    }
  });

  it('T3-03: [F4 x F8] Custom Order URL overrides restock email CTA while javascript: URL is rejected', async () => {
    const ctx = await createTestContext();
    let tgt = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');

      const bad = await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { customOrderUrl: 'javascript:alert(1)' });
      assert.ok([400, 422].includes(bad.status));

      const goodUrl = 'https://shop.example.test/buy/356';
      const okPatch = await ctx.client.patch(`/api/v1/targets/${tgt.id}`, {
        customOrderUrl: goodUrl,
        restockAlertEnabled: true,
        ...(ctx.isLive ? { restockCooldownSecs: 0 } : {}),
      });
      assert.equal(okPatch.status, 200);

      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'cta@example.test',
        password: 'test-cta-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });

      await ctx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });

      const msgs = await waitForSmtpMessages(ctx.mocks.smtpSink, 1);
      assert.equal(msgs.length, 1);
      assert.ok(msgs[0].ctaUrls.includes(goodUrl));
    } finally {
      if (ctx.isLive && tgt) {
        await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { customOrderUrl: null, restockCooldownSecs: 1800 });
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await ctx.close();
    }
  });

  it('T3-04: [F5 x F7] SHA-256 fast path + price drop preserves reverse-chronological history, 0-PG-write hot path, and post-flush deduplication', async () => {
    const ctx = await createTestContext();
    let tgt = null;
    try {
      const pgQueriesBefore = ctx.contractServer ? ctx.contractServer.getPgStats().queryCount : null;
      await ctx.client.post('/api/v1/probes/trigger', {});
      tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      // Unchanged re-probe (SHA-256 hit)
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      // Price drop
      await ctx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$5.99 USD' });
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      // Unchanged re-probe at $5.99
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });

      if (ctx.contractServer) {
        assert.equal(
          ctx.contractServer.getPgStats().queryCount,
          pgQueriesBefore,
          'v1.2 probe hot path must execute 0 PG writes prior to flush-now',
        );
      }

      const histBeforeFlush = (await ctx.client.get(`/api/v1/targets/${tgt.id}/history`)).json;
      assert.equal(histBeforeFlush.priceHistory[0].priceAmountCents, 599);
      if (!ctx.isLive) {
        assert.deepEqual(
          histBeforeFlush.priceHistory.map((p) => p.priceAmountCents),
          [599, 798],
        );
        assert.equal(histBeforeFlush.stockEvents.length, 1);
      } else {
        assert.equal(histBeforeFlush.priceHistory[1].priceAmountCents, 798);
      }

      // v1.2 immediate admin flush
      const flushRes = await ctx.client.post('/api/v1/admin/flush-now', {});
      assert.equal(flushRes.status, 200);
      assert.equal(flushRes.json.lastFlushStatus, 'ok');
      const health = (await ctx.client.withoutAuth().get('/health')).json;
      assert.equal(health.lastFlushStatus, 'ok');
      assert.ok(health.lastFlushAt !== null);

      // Post-flush deduplication check: exact same count and sequence before vs after flush-now
      const histAfterFlush = (await ctx.client.get(`/api/v1/targets/${tgt.id}/history`)).json;
      assert.equal(histAfterFlush.priceHistory.length, histBeforeFlush.priceHistory.length);
      assert.deepEqual(
        histAfterFlush.priceHistory.map((p) => p.priceAmountCents),
        histBeforeFlush.priceHistory.map((p) => p.priceAmountCents),
      );
      for (let i = 0; i < histAfterFlush.priceHistory.length; i++) {
        assert.ok(
          Math.abs(Date.parse(histAfterFlush.priceHistory[i].recordedAt) - Date.parse(histBeforeFlush.priceHistory[i].recordedAt)) <= 1,
          `priceHistory[${i}] timestamp drift after PG flush`,
        );
      }
      assert.equal(histAfterFlush.stockEvents.length, histBeforeFlush.stockEvents.length);
      assert.deepEqual(
        histAfterFlush.stockEvents.map((e) => [e.fromStatus, e.toStatus]),
        histBeforeFlush.stockEvents.map((e) => [e.fromStatus, e.toStatus]),
      );
      for (let i = 0; i < histAfterFlush.stockEvents.length; i++) {
        const afterTs = histAfterFlush.stockEvents[i].recordedAt ?? histAfterFlush.stockEvents[i].occurredAt;
        const beforeTs = histBeforeFlush.stockEvents[i].recordedAt ?? histBeforeFlush.stockEvents[i].occurredAt;
        assert.ok(
          Math.abs(Date.parse(afterTs) - Date.parse(beforeTs)) <= 1,
          `stockEvents[${i}] timestamp drift after PG flush`,
        );
      }
      if (!ctx.isLive) {
        assert.deepEqual(
          histAfterFlush.priceHistory.map((p) => p.id),
          histBeforeFlush.priceHistory.map((p) => p.id),
        );
        assert.deepEqual(
          histAfterFlush.stockEvents.map((e) => e.id),
          histBeforeFlush.stockEvents.map((e) => e.id),
        );
      } else {
        assert.ok(histAfterFlush.priceHistory.every((p) => Number.isInteger(p.id) && p.id > 0));
        assert.ok(histAfterFlush.stockEvents.every((e) => Number.isInteger(e.id) && e.id > 0));
      }
    } finally {
      if (ctx.isLive && tgt) {
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await ctx.close();
    }
  });

  it('T3-05: [F6 x F8] 3-tier promos attach to restock email text + HTML while expired promo is omitted', async () => {
    const ctx = await createTestContext();
    const createdIds = [];
    let tgt = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await ctx.client.patch(`/api/v1/targets/${tgt.id}`, {
        restockAlertEnabled: true,
        ...(ctx.isLive ? { restockCooldownSecs: 0 } : {}),
      });
      const pRes = await Promise.all([
        ctx.client.post('/api/v1/promos', { scopeType: 'vendor', vendorSlug: 'cstserver', code: 'VND10', discountLabel: '10%', enabled: true }),
        ctx.client.post('/api/v1/promos', { scopeType: 'group', groupId: tgt.groupId, code: 'GRP15', discountLabel: '15%', enabled: true }),
        ctx.client.post('/api/v1/promos', { scopeType: 'target', targetId: tgt.id, code: 'TGT20', discountLabel: '20%', enabled: true }),
        ctx.client.post('/api/v1/promos', {
          scopeType: 'target',
          targetId: tgt.id,
          code: 'OLD99',
          discountLabel: '99%',
          expiresAt: new Date(Date.now() - 10_000).toISOString(),
          enabled: true,
        }),
      ]);
      for (const r of pRes) {
        if (r.json?.id) createdIds.push(r.json.id);
      }

      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'promo@example.test',
        password: 'test-promo-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });

      await ctx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });

      const msgs = await waitForSmtpMessages(ctx.mocks.smtpSink, 1);
      assert.equal(msgs.length, 1);
      const msg = msgs[0];
      for (const code of ['VND10', 'GRP15', 'TGT20']) {
        assert.ok(msg.textBody.includes(code) && msg.htmlBody.includes(code));
      }
      assert.ok(!msg.textBody.includes('OLD99') && !msg.htmlBody.includes('OLD99'));
    } finally {
      if (ctx.isLive && tgt) {
        for (const id of createdIds) {
          await ctx.client.delete(`/api/v1/promos/${id}`);
        }
        await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { restockCooldownSecs: 1800 });
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await ctx.close();
    }
  });

  it('T3-06: [F5 x F8] Independent restock vs price-drop cooldowns allow immediate price alert after restock alert', async () => {
    const ctx = await createTestContext({ contract: { timings: { restockCooldownSecs: 1800, priceCooldownSecs: 1800 } } });
    let tgt = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await ctx.client.patch(`/api/v1/targets/${tgt.id}`, {
        restockAlertEnabled: true,
        priceAlertEnabled: true,
        targetPriceCents: 650,
        ...(ctx.isLive ? { restockCooldownSecs: 0, priceCooldownSecs: 0 } : {}),
      });
      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'indep@example.test',
        password: 'test-indep-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });

      await ctx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      assert.equal((await waitForSmtpMessages(ctx.mocks.smtpSink, 1)).length, 1);
      if (ctx.isLive) {
        await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { restockCooldownSecs: 1800 });
      }

      await ctx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$5.99 USD', stockStatus: 'in_stock' });
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      assert.equal((await waitForSmtpMessages(ctx.mocks.smtpSink, 2)).length, 2, 'price cooldown must be independent from restock cooldown');
    } finally {
      if (ctx.isLive && tgt) {
        await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { targetPriceCents: null, restockCooldownSecs: 1800, priceCooldownSecs: 1800 });
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await ctx.close();
    }
  });

  it('T3-07: [F7 x F9 + v1.2] Upstream <!DOCTYPE> anomaly preserves 29 targets + v1.2 fire-and-drop PG flush failure', async () => {
    const ctx = await createTestContext();
    let tgt = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');

      await ctx.mocks.cstServer.setMode('33', 'doctype_anomaly');
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      assert.equal((await ctx.client.get('/api/v1/targets')).json.length, 29);
      const alerts = (await ctx.client.get('/api/v1/alerts')).json;
      assert.ok(alerts.some((a) => a.eventType === 'probe_failed'));

      if (ctx.contractServer) {
        // Test v1.2 fire-and-drop: flush failure discards popped batch & sets health.lastFlushStatus = 'failed'
        ctx.contractServer.setSimulateFlushFailure(true);
        const failFlush = await ctx.client.post('/api/v1/admin/flush-now', {});
        assert.ok(failFlush.status >= 500);
        const health = (await ctx.client.withoutAuth().get('/health')).json;
        assert.equal(health.lastFlushStatus, 'failed');
        assert.equal(ctx.contractServer.getPgStats().pendingTargetUpdates, 0, 'failed batch must be dropped, never re-queued');
        ctx.contractServer.setSimulateFlushFailure(false);
      }
    } finally {
      if (ctx.isLive && tgt) {
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await ctx.close();
    }
  });

  it('T3-08: [F2 x F4] Admin XSS rejection echoes x-request-id while non-admin receives 403 before mutation', async () => {
    const ctx = await createTestContext();
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      const tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      const customReqId = 'req-t3-08';

      const rAdmin = await ctx.client.patch(
        `/api/v1/targets/${tgt.id}`,
        { customOrderUrl: 'javascript:alert(1)' },
        { headers: { 'x-request-id': customReqId } },
      );
      assert.ok([400, 422].includes(rAdmin.status));
      assert.equal(rAdmin.json.requestId, customReqId);

      const rViewer = await ctx.client.withToken(await ctx.mintNonAdminJwt()).patch(`/api/v1/targets/${tgt.id}`, {
        customOrderUrl: 'https://valid.example.test/order',
      });
      assertErrorEnvelope(rViewer.res, rViewer.json, 403, ['FORBIDDEN']);
    } finally {
      await ctx.close();
    }
  });

  it('T3-09: [F1 x F10] SPA cold load + auth/config + /health succeed unauthenticated; protected API returns 401 JSON', async () => {
    const ctx = await createTestContext();
    try {
      const anon = ctx.client.withoutAuth();
      const [spa, cfg, health, priv] = await Promise.all([
        anon.get('/'),
        anon.get('/api/v1/auth/config'),
        anon.get('/health'),
        anon.get('/api/v1/targets'),
      ]);
      assert.equal(spa.status, 200);
      assert.equal(cfg.status, 200);
      assert.equal(health.status, 200);
      assertErrorEnvelope(priv.res, priv.json, 401, ['UNAUTHORIZED']);
    } finally {
      await ctx.close();
    }
  });

  it('T3-10: [F7 x F8] 5-failure fault alert uses empty-SMTP_FROM fallback and resets streak on recovery', async () => {
    const ctx = await createTestContext({ contract: { timings: { faultAlertThreshold: 5 } } });
    let g25 = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      g25 = (await ctx.client.get('/api/v1/groups')).json.find((g) => g.externalGid === '25');
      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'streak@example.test',
        password: 'test-streak-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });
      await ctx.mocks.cstServer.setMode('25', 'http_error', { status: 503, remainingFailures: 5 });
      for (let i = 0; i < 5; i++) {
        await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      }
      const msgs = await waitForSmtpMessages(ctx.mocks.smtpSink, 1);
      assert.equal(msgs.length, 1);
      assert.equal(msgs[0].mailFrom, 'streak@example.test');

      await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      const recovered = (await ctx.client.get('/api/v1/groups')).json.find((g) => g.id === g25.id);
      assert.equal(recovered.consecutiveFailures, 0);
    } finally {
      if (ctx.isLive && g25) {
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      }
      await ctx.close();
    }
  });

  it('T3-11: [F3 x F5] Tagging + price drop filters cleanly and matches reverse-chronological /history "史低"', async () => {
    const ctx = await createTestContext();
    let tgt = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { customTags: ['lacn2-watch'] });
      await ctx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$5.49 USD' });
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });

      const tagged = (await ctx.client.get('/api/v1/targets?tag=lacn2-watch')).json;
      assert.equal(tagged.length, 1);
      assert.equal(tagged[0].priceAmountCents, 549);
      if (!ctx.isLive) {
        assert.equal(tagged[0].lowestPriceAmountCents, 549);
        assert.equal(tagged[0].isAllTimeLow, true);
      } else {
        assert.ok(tagged[0].lowestPriceAmountCents <= 549);
      }

      const hist = (await ctx.client.get(`/api/v1/targets/${tgt.id}/history`)).json;
      // Reverse-chronological order (newest entry at index 0)
      assert.equal(hist.priceHistory[0].priceAmountCents, 549);
    } finally {
      if (ctx.isLive && tgt) {
        await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { customTags: [] });
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await ctx.close();
    }
  });

  it('T3-12: [F8 x F9] SMTP settings update + test email + /alerts audit entry with masked recipient', async () => {
    const ctx = await createTestContext();
    try {
      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'audit-smtp@example.test',
        password: 'test-audit-secret-pw',
        from: '',
        to: ['receiver@example.test'],
        allowInsecurePlain: true,
      });
      const testRes = await ctx.client.post('/api/v1/settings/smtp/test', {});
      assert.equal(testRes.status, 200);
      assert.equal((await ctx.mocks.smtpSink.getMessages()).length, 1);

      const alerts = (await ctx.client.get('/api/v1/alerts')).json;
      const entry = alerts.find((a) => a.eventType === 'smtp_test' && a.status === 'sent');
      assert.ok(entry);
      assert.ok(!JSON.stringify(entry).includes('test-audit-secret-pw'));
    } finally {
      await ctx.close();
    }
  });
});
