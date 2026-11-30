import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { assertErrorEnvelope, waitForSmtpMessages } from '../lib/client.mjs';
import { createTestContext } from '../lib/contract_server.mjs';

describe('Tier 4: Real-World Multi-Step Application Scenarios (5 scenarios)', () => {
  it('T4-01: Cold-start catalog sync & 29-plan baseline (0 false alerts + immediate v1.2 write-behind visibility + flush-now deduplication)', async () => {
    const ctx = await createTestContext();
    try {
      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'coldstart@example.test',
        password: 'test-coldstart-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });

      const pgQueriesBefore = ctx.contractServer ? ctx.contractServer.getPgStats().queryCount : null;
      const disc = await ctx.client.post('/api/v1/discovery/trigger', {});
      assert.equal(disc.status, 200);
      const probe = await ctx.client.post('/api/v1/probes/trigger', {});
      assert.equal(probe.status, 200);

      if (ctx.contractServer) {
        assert.equal(
          ctx.contractServer.getPgStats().queryCount,
          pgQueriesBefore,
          'cold-start discovery + probe hot path must execute 0 PG writes before flush-now',
        );
      }

      // Immediately visible before any PG flush (v1.2 write-behind merge)
      const groups = (await ctx.client.get('/api/v1/groups')).json;
      const targets = (await ctx.client.get('/api/v1/targets')).json;
      const oos = (await ctx.client.get('/api/v1/targets?stock_status=out_of_stock')).json;
      if (!ctx.isLive) {
        assert.equal(groups.length, 7);
        assert.equal(targets.length, 29);
      } else {
        assert.ok(groups.length >= 7);
        const gids = new Set(groups.map((g) => g.externalGid));
        for (const expectedGid of ['25', '19', '26', '33', '13', '30', '14']) {
          assert.ok(gids.has(expectedGid), `missing seeded group gid=${expectedGid}`);
        }
        assert.ok(targets.length >= 29);
      }
      assert.equal(oos.length, 5);
      assert.deepEqual(new Set(oos.map((t) => t.externalPid)), new Set(['356', '292', '291', '309', '154']));

      const t356 = oos.find((t) => t.externalPid === '356');
      assert.equal(t356.name, 'CVM EPYC LACN2 X2');
      assert.equal(t356.priceAmountCents, 798);

      const hist = (await ctx.client.get(`/api/v1/targets/${t356.id}/history`)).json;
      if (!ctx.isLive) {
        assert.equal(hist.priceHistory.length, 1);
        assert.equal(hist.stockEvents.length, 1);
      } else {
        assert.ok(hist.priceHistory.length >= 1);
        assert.ok(hist.priceHistory.some((p) => p.priceAmountCents === 798));
        assert.ok(hist.stockEvents.length >= 1);
        assert.ok(hist.stockEvents.some((e) => e.fromStatus === 'unknown' && e.toStatus === 'out_of_stock'));
      }
      assert.equal((await ctx.mocks.smtpSink.getMessages()).length, 0, 'cold start must emit 0 alert emails');

      // Explicit v1.2 admin flush-now persists and updates /health metadata without duplicating history
      const flush = await ctx.client.post('/api/v1/admin/flush-now', {});
      assert.equal(flush.status, 200);
      const health = (await ctx.client.withoutAuth().get('/health')).json;
      assert.equal(health.lastFlushStatus, 'ok');
      assert.ok(health.lastFlushAt);

      const histAfter = (await ctx.client.get(`/api/v1/targets/${t356.id}/history`)).json;
      assert.equal(histAfter.priceHistory.length, hist.priceHistory.length);
      assert.deepEqual(
        histAfter.priceHistory.map((p) => p.priceAmountCents),
        hist.priceHistory.map((p) => p.priceAmountCents),
      );
      for (let i = 0; i < histAfter.priceHistory.length; i++) {
        assert.ok(
          Math.abs(Date.parse(histAfter.priceHistory[i].recordedAt) - Date.parse(hist.priceHistory[i].recordedAt)) <= 1,
          `priceHistory[${i}] timestamp drift after PG flush`,
        );
      }
      assert.equal(histAfter.stockEvents.length, hist.stockEvents.length);
      assert.deepEqual(
        histAfter.stockEvents.map((e) => [e.fromStatus, e.toStatus]),
        hist.stockEvents.map((e) => [e.fromStatus, e.toStatus]),
      );
      for (let i = 0; i < histAfter.stockEvents.length; i++) {
        const afterTs = histAfter.stockEvents[i].recordedAt ?? histAfter.stockEvents[i].occurredAt;
        const beforeTs = hist.stockEvents[i].recordedAt ?? hist.stockEvents[i].occurredAt;
        assert.ok(
          Math.abs(Date.parse(afterTs) - Date.parse(beforeTs)) <= 1,
          `stockEvents[${i}] timestamp drift after PG flush`,
        );
      }
      if (!ctx.isLive) {
        assert.deepEqual(
          histAfter.priceHistory.map((p) => p.id),
          hist.priceHistory.map((p) => p.id),
        );
        assert.deepEqual(
          histAfter.stockEvents.map((e) => e.id),
          hist.stockEvents.map((e) => e.id),
        );
      } else {
        assert.ok(histAfter.priceHistory.every((p) => Number.isInteger(p.id) && p.id > 0));
        assert.ok(histAfter.stockEvents.every((e) => Number.isInteger(e.id) && e.id > 0));
      }
    } finally {
      await ctx.close();
    }
  });

  it('T4-02: CVM EPYC LACN2 X2 (pid=356, $7.98) restock -> 3-tier promo email ("立即下单") + SSE + cooldown suppression', async () => {
    const ctx = await createTestContext();
    let sse;
    const createdIds = [];
    let tgt = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await ctx.client.patch(`/api/v1/targets/${tgt.id}`, {
        restockAlertEnabled: true,
        ...(ctx.isLive ? { restockCooldownSecs: 0 } : {}),
      });

      const promoRes = await Promise.all([
        ctx.client.post('/api/v1/promos', {
          scopeType: 'vendor',
          vendorSlug: 'cstserver',
          code: 'CSTALL5',
          discountLabel: '5% OFF',
          enabled: true,
        }),
        ctx.client.post('/api/v1/promos', {
          scopeType: 'group',
          groupId: tgt.groupId,
          code: 'LACN2GRP10',
          discountLabel: '10% OFF',
          enabled: true,
        }),
        ctx.client.post('/api/v1/promos', {
          scopeType: 'target',
          targetId: tgt.id,
          code: 'LACN2SAVE10',
          discountLabel: '$1 OFF',
          enabled: true,
        }),
      ]);
      for (const r of promoRes) {
        if (r.json?.id) createdIds.push(r.json.id);
      }

      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'notifier@example.test',
        password: 'test-notifier-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });

      sse = await ctx.client.openSse('/api/v1/events/stream');
      assert.equal(sse.ok, true);

      await ctx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });

      const ev = await sse.stream.waitForEvent((e) => e.event === 'stock_changed' && e.data?.targetId === tgt.id);
      assert.equal(ev.data.payload.toStatus, 'in_stock');

      const msgs = await waitForSmtpMessages(ctx.mocks.smtpSink, 1);
      assert.equal(msgs.length, 1);
      assert.equal(msgs[0].mailFrom, 'notifier@example.test');
      assert.ok(msgs[0].rcptTo.includes('ops@example.test'));
      for (const code of ['CSTALL5', 'LACN2GRP10', 'LACN2SAVE10']) {
        assert.ok(msgs[0].textBody.includes(code) && msgs[0].htmlBody.includes(code));
      }
      assert.ok(msgs[0].ctaUrls.includes('https://cstserver.com/cart.php?a=add&pid=356&mode=console'));

      // Reverse-chronological order (newest event at index 0)
      const events = (await ctx.client.get(`/api/v1/targets/${tgt.id}/events`)).json;
      assert.equal(events[0].fromStatus, 'out_of_stock');
      assert.equal(events[0].toStatus, 'in_stock');

      // Re-oscillate within cooldown window -> must suppress duplicate email
      if (ctx.isLive) {
        await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { restockCooldownSecs: 1800 });
      }
      await ctx.mocks.cstServer.setMode('33', 'oos_pid_356');
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      await ctx.mocks.cstServer.setMode('33', 'restock_pid_356');
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      await new Promise((r) => setTimeout(r, 150));
      assert.equal((await ctx.mocks.smtpSink.getMessages()).length, 1);
    } finally {
      await sse?.stream?.close();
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

  it('T4-03: Target price drop ($7.98 -> $5.99), "史低" flag, email alert, and rise ($8.99) clearing "史低"', async () => {
    const ctx = await createTestContext();
    let tgt = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      tgt = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      await ctx.client.patch(`/api/v1/targets/${tgt.id}`, {
        priceAlertEnabled: true,
        targetPriceCents: 650,
        ...(ctx.isLive ? { priceCooldownSecs: 0 } : {}),
      });
      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'pricewatch@example.test',
        password: 'test-pricewatch-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });

      await ctx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$5.99 USD' });
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });

      const dropped = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      assert.equal(dropped.priceAmountCents, 599);
      assert.equal(dropped.previousPriceAmountCents, 798);
      if (!ctx.isLive) {
        assert.equal(dropped.lowestPriceAmountCents, 599);
        assert.equal(dropped.isAllTimeLow, true);
      } else {
        assert.ok(dropped.lowestPriceAmountCents <= 599);
        assert.equal(dropped.isAllTimeLow, 599 <= dropped.lowestPriceAmountCents);
      }

      const msgs = await waitForSmtpMessages(ctx.mocks.smtpSink, 1);
      assert.equal(msgs.length, 1);
      assert.ok(msgs[0].textBody.includes('$5.99'));

      // Reverse-chronological order (newest entry first)
      const ph = (await ctx.client.get(`/api/v1/targets/${tgt.id}/price-history`)).json;
      assert.equal(ph[0].priceAmountCents, 599);
      assert.equal(ph[1].priceAmountCents, 798);
      if (!ctx.isLive) {
        assert.deepEqual(ph.map((x) => x.priceAmountCents), [599, 798]);
      }

      await ctx.mocks.cstServer.setMode('33', 'price_override', { pid: '356', priceDisplay: '$8.99 USD' });
      await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      const risen = (await ctx.client.get('/api/v1/targets?q=LACN2%20X2')).json.find((t) => t.externalPid === '356');
      assert.ok(risen.highestPriceAmountCents >= 899);
      if (!ctx.isLive) {
        assert.equal(risen.highestPriceAmountCents, 899);
        assert.equal(risen.lowestPriceAmountCents, 599);
      }
      assert.equal(risen.isAllTimeLow, false);
      assert.equal((await ctx.mocks.smtpSink.getMessages()).length, 1, 'price rise must not emit price-drop email');
    } finally {
      if (ctx.isLive && tgt) {
        await ctx.client.patch(`/api/v1/targets/${tgt.id}`, { targetPriceCents: null, priceCooldownSecs: 1800 });
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: tgt.groupId });
      }
      await ctx.close();
    }
  });

  it('T4-04: Consecutive 5-failure fault alert, 6th suppression, recovery reset, and new 5-failure alert', async () => {
    const ctx = await createTestContext({ contract: { timings: { faultAlertThreshold: 5 } } });
    let g25 = null;
    try {
      await ctx.client.post('/api/v1/probes/trigger', {});
      g25 = (await ctx.client.get('/api/v1/groups')).json.find((g) => g.externalGid === '25');
      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'faults@example.test',
        password: 'test-faults-pass',
        from: '',
        to: ['ops@example.test'],
        allowInsecurePlain: true,
      });

      await ctx.mocks.cstServer.setMode('25', 'http_error', { status: 503, remainingFailures: 6 });
      for (let i = 1; i <= 4; i++) {
        await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
        const cur = (await ctx.client.get('/api/v1/groups')).json.find((g) => g.id === g25.id);
        assert.equal(cur.consecutiveFailures, i);
        assert.equal((await ctx.mocks.smtpSink.getMessages()).length, 0);
      }

      await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      assert.equal((await waitForSmtpMessages(ctx.mocks.smtpSink, 1)).length, 1);

      await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      await new Promise((r) => setTimeout(r, 150));
      assert.equal((await ctx.mocks.smtpSink.getMessages()).length, 1);

      // Recover
      await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      const recovered = (await ctx.client.get('/api/v1/groups')).json.find((g) => g.id === g25.id);
      assert.equal(recovered.consecutiveFailures, 0);

      // Inject 5 more failures -> 2nd fault alert
      await ctx.mocks.cstServer.setMode('25', 'http_error', { status: 503, remainingFailures: 5 });
      for (let i = 0; i < 5; i++) {
        await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      }
      assert.equal((await waitForSmtpMessages(ctx.mocks.smtpSink, 2)).length, 2);
    } finally {
      if (ctx.isLive && g25) {
        await ctx.mocks.cstServer.resetAllModes();
        await ctx.client.post('/api/v1/probes/trigger', { groupId: g25.id });
      }
      await ctx.close();
    }
  });

  it('T4-05: Strict Admin OIDC + encrypted SMTP config (empty from + TLS) + test mail + audit trail isolation', async () => {
    const ctx = await createTestContext();
    try {
      const r401 = await ctx.client.withoutAuth().get('/api/v1/settings/smtp');
      assertErrorEnvelope(r401.res, r401.json, 401, ['UNAUTHORIZED']);

      const viewer = ctx.client.withToken(await ctx.mintNonAdminJwt());
      const [r403Smtp, r403Alerts] = await Promise.all([
        viewer.put('/api/v1/settings/smtp', { host: '127.0.0.1', port: 25, username: 'x@example.test', to: ['y@example.test'] }),
        viewer.get('/api/v1/alerts'),
      ]);
      assertErrorEnvelope(r403Smtp.res, r403Smtp.json, 403, ['FORBIDDEN']);
      assertErrorEnvelope(r403Alerts.res, r403Alerts.json, 403, ['FORBIDDEN']);

      // Implicit TLS test (port 465 unset TLS flags -> useTls=true, useStarttls=false)
      const put465 = await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: 465,
        username: 'admin-smtp@example.test',
        password: 'test-auth-code-16c',
        from: '',
        to: ['dest@example.test'],
      });
      assert.equal(put465.status, 200);
      assert.equal(put465.json.useTls, true);
      assert.equal(put465.json.useStarttls, false);

      if (!ctx.isLive) {
        const tlsTest = await ctx.client.post('/api/v1/settings/smtp/test', {});
        assert.equal(tlsTest.status, 200);
        assert.ok((await ctx.mocks.smtpSink.getTlsStats()).tlsClientHelloCount >= 1);
      } else {
        await ctx.client.put('/api/v1/settings/smtp', {
          enabled: true,
          host: '127.0.0.1',
          port: ctx.mocks.smtpSink.tlsPort,
          username: 'admin-smtp@example.test',
          password: 'test-auth-code-16c',
          from: '',
          to: ['dest@example.test'],
          useTls: true,
        });
        const tlsTest = await ctx.client.post('/api/v1/settings/smtp/test', {});
        assert.ok([200, 502].includes(tlsTest.status));
        assert.ok((await ctx.mocks.smtpSink.getTlsStats()).tlsClientHelloCount >= 1);
      }

      // Plain test verifying empty from fallback + masked GET + audit log
      await ctx.mocks.smtpSink.clear();
      await ctx.client.put('/api/v1/settings/smtp', {
        enabled: true,
        host: '127.0.0.1',
        port: ctx.mocks.smtpSink.plainPort,
        username: 'admin-smtp@example.test',
        password: 'test-auth-code-16c',
        from: '',
        to: ['dest@example.test'],
        allowInsecurePlain: true,
      });

      const getCfg = await ctx.client.get('/api/v1/settings/smtp');
      assert.equal(getCfg.status, 200);
      assert.ok(!getCfg.text.includes('test-auth-code-16c'));

      const plainTest = await ctx.client.post('/api/v1/settings/smtp/test', {});
      assert.equal(plainTest.status, 200);
      const plainMsgs = await ctx.mocks.smtpSink.getMessages();
      assert.equal(plainMsgs[0].mailFrom, 'admin-smtp@example.test');

      const alerts = (await ctx.client.get('/api/v1/alerts')).json;
      assert.ok(alerts.some((a) => a.eventType === 'smtp_test' && a.status === 'sent'));
      assert.ok(!JSON.stringify(alerts).includes('test-auth-code-16c'));
    } finally {
      await ctx.close();
    }
  });
});
