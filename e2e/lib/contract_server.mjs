import crypto from 'node:crypto';
import http from 'node:http';
import net from 'node:net';
import tls from 'node:tls';

import { ApiClient, TIMING_DEFAULTS } from './client.mjs';
import { connectRemoteMockSuite, createMockSuite } from './mocks.mjs';

const VALID_ROUTE_TYPES = new Set([
  'cn2_gia',
  'cn2_gt',
  'china_premium_cn2',
  'china_premium',
  'china_optimized_vip',
  'as9929',
  'cmin2',
  'cmi',
  'bgp_direct',
  'softbank',
  'iij',
  'standard',
  'residential',
]);

const VALID_STOCK_STATUSES = new Set(['unknown', 'in_stock', 'out_of_stock']);
const VALID_PROMO_SCOPES = new Set(['vendor', 'group', 'target']);
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;
const BLOCKED_METADATA_HOSTS = new Set(['169.254.169.254', 'metadata.google.internal', '100.100.100.200']);

function nowIso() {
  return new Date().toISOString();
}

function maskSecret(val) {
  const s = String(val || '');
  if (!s) return '****';
  if (s.includes('@')) {
    const [local, domain] = s.split('@');
    const prefix = local.slice(0, Math.min(2, local.length));
    return `${prefix}****@${domain}`;
  }
  if (s.length <= 4) return '****';
  return `${s.slice(0, 2)}****${s.slice(-2)}`;
}

function encryptEnvelope(keyBuf, plaintextObj) {
  const iv = crypto.randomBytes(12);
  const cipher = crypto.createCipheriv('aes-256-gcm', keyBuf, iv);
  const pt = Buffer.from(JSON.stringify(plaintextObj), 'utf8');
  const ct = Buffer.concat([cipher.update(pt), cipher.final()]);
  const tag = cipher.getAuthTag();
  return `v1:${Buffer.concat([iv, tag, ct]).toString('base64')}`;
}

function decryptEnvelope(keyBuf, envelope) {
  if (!String(envelope || '').startsWith('v1:')) {
    throw new Error('invalid envelope version');
  }
  const raw = Buffer.from(envelope.slice(3), 'base64');
  const iv = raw.subarray(0, 12);
  const tag = raw.subarray(12, 28);
  const ct = raw.subarray(28);
  const decipher = crypto.createDecipheriv('aes-256-gcm', keyBuf, iv);
  decipher.setAuthTag(tag);
  const pt = Buffer.concat([decipher.update(ct), decipher.final()]);
  return JSON.parse(pt.toString('utf8'));
}

export function validateHttpUrl(raw) {
  const trimmed = String(raw || '').trim();
  if (!trimmed) {
    throw new Error('URL cannot be empty');
  }
  let parsed;
  try {
    parsed = new URL(trimmed);
  } catch {
    throw new Error('malformed URL');
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    throw new Error(`unsafe URL scheme '${parsed.protocol}'`);
  }
  if (!parsed.hostname) {
    throw new Error('URL must have non-empty host');
  }
  if (BLOCKED_METADATA_HOSTS.has(parsed.hostname.toLowerCase())) {
    throw new Error(`SSRF blocked host '${parsed.hostname}'`);
  }
  return parsed.toString();
}

function validateSmtpHost(hostRaw) {
  const host = String(hostRaw || '').trim();
  if (!host || /\s/.test(host)) {
    const err = new Error('invalid SMTP host');
    err.status = 400;
    err.code = 'INVALID_INPUT';
    throw err;
  }
  if (BLOCKED_METADATA_HOSTS.has(host.toLowerCase())) {
    const err = new Error(`SSRF blocked SMTP host '${host}'`);
    err.status = 422;
    err.code = 'SSRF_BLOCKED';
    throw err;
  }
  return host;
}

function parsePriceToCents(rawDisplay) {
  const normalized = String(rawDisplay || '').normalize('NFKC').trim();
  const match = /(\d+(?:,\d{3})*)(?:\.(\d{1,2}))?/.exec(normalized);
  if (!match) return { cents: null, display: normalized };
  const whole = Number.parseInt(match[1].replaceAll(',', ''), 10);
  const fracStr = (match[2] || '0').padEnd(2, '0');
  const frac = Number.parseInt(fracStr, 10);
  return {
    cents: whole * 100 + frac,
    display: normalized,
  };
}

function decodeHtmlEntities(s) {
  return String(s)
    .replaceAll('&amp;', '&')
    .replaceAll('&lt;', '<')
    .replaceAll('&gt;', '>')
    .replaceAll('&quot;', '"')
    .replaceAll('&#39;', "'");
}

function parseDiscoveredGroups(html) {
  const groups = [];
  const re = /<a\b[^>]*class="[^"]*product-group[^"]*"[^>]*onclick="getProducts\(([^)]+)\)"[^>]*>([\s\S]*?)<\/a>/gi;
  for (const m of html.matchAll(re)) {
    const gid = m[1].replace(/['"]/g, '').trim();
    const inner = m[2];
    const imgMatch = /<img[^>]*src="([^"]+)"/i.exec(inner);
    const spanMatch = /<span>([\s\S]*?)<\/span>/i.exec(inner);
    const name = decodeHtmlEntities((spanMatch ? spanMatch[1] : inner.replace(/<[^>]+>/g, '')).trim());
    let regionCode = 'global';
    let chinaOptimized = false;
    let routeTypes = ['standard'];
    const lower = name.toLowerCase();
    if (lower.includes('lax') || lower.includes('lacn2')) {
      regionCode = 'us-lax';
      chinaOptimized = true;
      routeTypes = ['cn2_gia'];
    } else if (lower.includes('hk') && lower.includes('cn2')) {
      regionCode = 'hk-hkg';
      chinaOptimized = true;
      routeTypes = ['china_premium_cn2'];
    } else if (lower.includes('hk')) {
      regionCode = 'hk-hkg';
      chinaOptimized = false;
      routeTypes = ['bgp_direct'];
    } else if (lower.includes('jp') || lower.includes('softbank')) {
      regionCode = 'jp-tyo';
      chinaOptimized = true;
      routeTypes = ['softbank', 'iij'];
    } else if (lower.includes('cmin2') || lower.includes('as9929')) {
      regionCode = 'us-lax';
      chinaOptimized = true;
      routeTypes = ['cmin2', 'as9929'];
    } else if (lower.includes('sg')) {
      regionCode = 'sg-sin';
      chinaOptimized = false;
      routeTypes = ['bgp_direct'];
    }
    groups.push({
      externalGid: gid,
      name,
      iconUrl: imgMatch ? imgMatch[1] : null,
      inferredRegion: regionCode,
      inferredChinaOptimized: chinaOptimized,
      inferredRouteTypes: routeTypes,
    });
  }
  return groups;
}

function parseGroupProducts(html, externalGid) {
  const trimmed = html.trim();
  if (!trimmed) {
    throw new Error('empty upstream response body');
  }
  const lowerStart = trimmed.slice(0, 64).toLowerCase();
  if (lowerStart.includes('<!doctype') || lowerStart.startsWith('<html')) {
    throw new Error('unexpected full HTML document returned by products endpoint');
  }

  const products = [];
  const cardRe = /<li\b[^>]*class="[^"]*server-card[^"]*"[^>]*id="([^"]+)"[^>]*>([\s\S]*?)<\/li>/gi;
  for (const m of html.matchAll(cardRe)) {
    const idAttr = m[1];
    const cardHtml = m[2];
    const pid = idAttr.replace(/^product-/, '');

    // Extract .product .cpu direct text excluding .availability child
    const cpuMatch = /<div\b[^>]*class="[^"]*\bcpu\b[^"]*"[^>]*>([\s\S]*?)<\/div>/i.exec(cardHtml);
    let rawName = cpuMatch ? cpuMatch[1] : '';
    rawName = rawName.replace(/<span\b[^>]*class="[^"]*\bavailability\b[^"]*"[^>]*>[\s\S]*?<\/span>/gi, '');
    rawName = decodeHtmlEntities(rawName.replace(/<[^>]+>/g, '')).normalize('NFKC').trim();

    const specs = [];
    const specRe = /<div\b[^>]*class="[^"]*cpu-benchmark[^"]*"[^>]*>[\s\S]*?<strong>([\s\S]*?)<\/strong>/gi;
    for (const sm of cardHtml.matchAll(specRe)) {
      specs.push(decodeHtmlEntities(sm[1]).normalize('NFKC').trim());
    }

    const priceMatch = /<div\b[^>]*class="[^"]*\bprice\b[^"]*"[^>]*>[\s\S]*?<b>([\s\S]*?)<\/b>/i.exec(cardHtml);
    const rawPrice = decodeHtmlEntities(priceMatch ? priceMatch[1] : '');
    const { cents, display } = parsePriceToCents(rawPrice);

    const cycleMatch = /<small\b[^>]*class="[^"]*cycle[^"]*"[^>]*>([\s\S]*?)<\/small>/i.exec(cardHtml);
    const billingCycle = (cycleMatch ? cycleMatch[1] : 'monthly').trim() || 'monthly';

    const btnMatch = /<a\b[^>]*class="([^"]*)"[^>]*href="([^"]*)"[^>]*>/i.exec(cardHtml);
    const btnClass = btnMatch ? btnMatch[1] : '';
    const btnHref = btnMatch ? btnMatch[2] : '#';
    const isInStock = btnClass.includes('btn-success') && btnHref.includes('cart.php?a=add');

    products.push({
      externalGid: String(externalGid),
      externalPid: pid,
      name: rawName,
      specs,
      stockStatus: isInStock ? 'in_stock' : 'out_of_stock',
      priceAmountCents: cents,
      priceCurrency: 'USD',
      billingCycle,
      priceDisplay: display,
      orderUrl: `https://cstserver.com/cart.php?a=add&pid=${encodeURIComponent(pid)}&mode=console`,
      storeUrl: 'https://cstserver.com/store.php?c=cloud',
    });
  }
  return products;
}

function base64UrlToBuffer(b64u) {
  const pad = (4 - (b64u.length % 4)) % 4;
  const b64 = b64u.replaceAll('-', '+').replaceAll('_', '/') + '='.repeat(pad);
  return Buffer.from(b64, 'base64');
}

function jwkToKeyObject(jwk) {
  return crypto.createPublicKey({ key: jwk, format: 'jwk' });
}

function sendSmtpReal({ host, port, username, password, from, to, subject, textBody, htmlBody, useTls, useStarttls }) {
  return new Promise((resolve, reject) => {
    const implicitTls = useTls === true || (useTls == null && useStarttls !== true && Number(port) === 465);
    let socket = implicitTls
      ? tls.connect({ host, port: Number(port), rejectUnauthorized: false })
      : net.connect({ host, port: Number(port) });

    let buf = '';
    let step = 'greeting';
    let settled = false;

    const fail = (err) => {
      if (settled) return;
      settled = true;
      try {
        socket.destroy();
      } catch {
        // ignore
      }
      reject(err);
    };

    const done = () => {
      if (settled) return;
      settled = true;
      try {
        socket.end();
      } catch {
        // ignore
      }
      resolve();
    };

    const sendLine = (line) => socket.write(`${line}\r\n`);

    const onData = (chunk) => {
      buf += chunk.toString('utf8');
      while (true) {
        const idx = buf.indexOf('\n');
        if (idx < 0) break;
        const line = buf.slice(0, idx).replace(/\r$/, '');
        buf = buf.slice(idx + 1);
        if (!line) continue;
        // Multi-line SMTP reply (e.g. 250-...)
        if (line.length >= 4 && line[3] === '-') {
          continue;
        }
        const code = Number.parseInt(line.slice(0, 3), 10);
        if (code >= 400) {
          fail(Object.assign(new Error(line), { smtpCode: code }));
          return;
        }

        if (step === 'greeting') {
          step = 'ehlo';
          sendLine('EHLO vps-stock-monitor.example.test');
        } else if (step === 'ehlo') {
          if (!implicitTls && useStarttls === true) {
            step = 'starttls';
            sendLine('STARTTLS');
          } else if (username) {
            step = 'auth';
            const token = Buffer.from(`\0${username}\0${password || ''}`, 'utf8').toString('base64');
            sendLine(`AUTH PLAIN ${token}`);
          } else {
            step = 'mailfrom';
            sendLine(`MAIL FROM:<${from}>`);
          }
        } else if (step === 'starttls') {
          socket.removeListener('data', onData);
          const upgraded = tls.connect({ socket, rejectUnauthorized: false }, () => {
            socket = upgraded;
            buf = '';
            socket.on('data', onData);
            socket.on('error', fail);
            step = 'ehlo_after_tls';
            sendLine('EHLO vps-stock-monitor.example.test');
          });
          upgraded.on('error', fail);
          return;
        } else if (step === 'ehlo_after_tls') {
          if (username) {
            step = 'auth';
            const token = Buffer.from(`\0${username}\0${password || ''}`, 'utf8').toString('base64');
            sendLine(`AUTH PLAIN ${token}`);
          } else {
            step = 'mailfrom';
            sendLine(`MAIL FROM:<${from}>`);
          }
        } else if (step === 'auth') {
          step = 'mailfrom';
          sendLine(`MAIL FROM:<${from}>`);
        } else if (step === 'mailfrom') {
          step = 'rcpt';
          sendLine(`RCPT TO:<${to[0]}>`);
        } else if (step === 'rcpt') {
          step = 'data';
          sendLine('DATA');
        } else if (step === 'data') {
          step = 'body';
          const boundary = `vsm_${crypto.randomUUID().replaceAll('-', '')}`;
          const mime = [
            `From: <${from}>`,
            `To: ${to.map((addr) => `<${addr}>`).join(', ')}`,
            `Subject: ${subject}`,
            'MIME-Version: 1.0',
            `Content-Type: multipart/alternative; boundary="${boundary}"`,
            '',
            `--${boundary}`,
            'Content-Type: text/plain; charset=utf-8',
            '',
            textBody,
            '',
            `--${boundary}`,
            'Content-Type: text/html; charset=utf-8',
            '',
            htmlBody,
            '',
            `--${boundary}--`,
            '.',
          ].join('\r\n');
          socket.write(`${mime}\r\n`);
        } else if (step === 'body') {
          step = 'quit';
          sendLine('QUIT');
        } else if (step === 'quit') {
          done();
          return;
        }
      }
    };

    socket.on('data', onData);
    socket.on('error', fail);
    socket.setTimeout(3000, () => fail(new Error('SMTP client timeout')));
  });
}

export class ContractServer {
  constructor({
    cstServer,
    oidcProvider,
    smtpSink,
    authMode = 'oidc',
    simulatedRemoteAddress = undefined,
    clientId = 'vsm-e2e-client',
    audience = 'vsm-e2e-client',
    adminGroups = ['authentik Admins', 'admin'],
    adminEmails = ['admin-email@example.com'],
    adminSubs = ['admin-sub-1'],
    timings = {},
  } = {}) {
    this.cstServer = cstServer;
    this.oidcProvider = oidcProvider;
    this.smtpSink = smtpSink;
    this.authMode = authMode;
    this.simulatedRemoteAddress = simulatedRemoteAddress;
    this.clientId = clientId;
    this.audience = audience;
    this.adminGroups = new Set(adminGroups.map((g) => g.toLowerCase()));
    this.adminEmails = new Set(adminEmails.map((e) => e.toLowerCase()));
    this.adminSubs = new Set(adminSubs);
    this.timings = { ...TIMING_DEFAULTS, ...timings };
    this.masterKey = crypto.randomBytes(32);

    this.server = null;
    this.port = 0;

    // OIDC discovery & JWKS cache + singleflight
    this.cachedOidcMeta = null;
    this.cachedJwksByKid = new Map();
    this.jwksInFlight = null;

    // Singleflight per externalGid
    this.probeInFlight = new Map();

    // SSE subscribers
    this.sseClients = new Set();

    // State: PG persistent store + Write-Behind buffer (v1.2)
    this.pg = {
      groups: new Map(),
      targets: new Map(),
      priceHistory: [],
      stockEvents: [],
      promos: new Map(),
      smtpEncrypted: null,
      smtpMeta: null,
      auditLogs: [],
      nextSeq: 1,
      queryCount: 0,
      flushCount: 0,
      simulateFlushFailure: false,
    };

    this.writeBehind = {
      lastHashByGid: new Map(),
      groupUpdates: new Map(),
      targetSnapshots: new Map(),
      priceHistory: [],
      stockEvents: [],
    };

    this.lastFlushAt = null;
    this.lastFlushStatus = 'idle';

    this.#seedInitialCatalog();
  }

  #seedInitialCatalog() {
    const now = nowIso();
    for (const g of this.cstServer.groups) {
      const gidUuid = crypto.randomUUID();
      this.pg.groups.set(gidUuid, {
        id: gidUuid,
        vendorSlug: 'cstserver',
        externalGid: g.externalGid,
        name: g.name,
        iconUrl: g.iconUrl,
        regionCode: g.regionCode,
        chinaOptimized: g.chinaOptimized,
        routeTypes: [...g.routeTypes],
        enabled: true,
        pollIntervalSecs: 60,
        lastHash: null,
        lastProbedAt: null,
        lastCheckpointAt: null,
        consecutiveFailures: 0,
        lastError: null,
        createdAt: now,
        updatedAt: now,
      });

      const plans = this.cstServer.plansByGid[g.externalGid] || [];
      for (const p of plans) {
        const tid = crypto.randomUUID();
        this.pg.targets.set(tid, {
          id: tid,
          groupId: gidUuid,
          vendorSlug: 'cstserver',
          externalGid: g.externalGid,
          externalPid: p.pid,
          name: p.name,
          specs: [...p.specs],
          enabled: true,
          regionCode: g.regionCode,
          chinaOptimized: g.chinaOptimized,
          routeTypes: [...g.routeTypes],
          customTags: [],
          stockStatus: 'unknown',
          lastStockChangedAt: null,
          restockAlertEnabled: false,
          restockCooldownSecs: this.timings.restockCooldownSecs,
          lastRestockAlertAt: null,
          lastFaultAlertAt: null,
          consecutiveFailures: 0,
          priceAmountCents: null,
          priceCurrency: 'USD',
          billingCycle: p.billingCycle || 'monthly',
          priceDisplay: '',
          previousPriceAmountCents: null,
          lowestPriceAmountCents: null,
          highestPriceAmountCents: null,
          priceAlertEnabled: false,
          targetPriceCents: null,
          priceCooldownSecs: this.timings.priceCooldownSecs,
          lastPriceAlertAt: null,
          orderUrl: `https://cstserver.com/cart.php?a=add&pid=${encodeURIComponent(p.pid)}&mode=console`,
          customOrderUrl: null,
          storeUrl: 'https://cstserver.com/store.php?c=cloud',
          lastSeenAt: null,
          createdAt: now,
          updatedAt: now,
        });
      }
    }
  }

  async start() {
    this.server = http.createServer((req, res) => {
      void this.#handleHttp(req, res);
    });
    await new Promise((resolve) => this.server.listen(0, '127.0.0.1', resolve));
    this.port = this.server.address().port;
    return this;
  }

  async stop() {
    for (const client of this.sseClients) {
      try {
        client.end();
      } catch {
        // ignore
      }
    }
    this.sseClients.clear();
    this.server?.closeAllConnections?.();
    if (this.server) {
      await new Promise((resolve) => this.server.close(() => resolve()));
    }
  }

  get baseUrl() {
    return `http://127.0.0.1:${this.port}`;
  }

  getPgStats() {
    return {
      queryCount: this.pg.queryCount,
      flushCount: this.pg.flushCount,
      pendingTargetUpdates: this.writeBehind.targetSnapshots.size,
      pendingPriceHistory: this.writeBehind.priceHistory.length,
      pendingStockEvents: this.writeBehind.stockEvents.length,
      lastFlushAt: this.lastFlushAt,
      lastFlushStatus: this.lastFlushStatus,
    };
  }

  setSimulateFlushFailure(flag) {
    this.pg.simulateFlushFailure = Boolean(flag);
  }

  #getMergedGroup(groupId) {
    const base = this.pg.groups.get(groupId);
    const wb = this.writeBehind.groupUpdates.get(groupId);
    if (!base && !wb) return null;
    return base ? (wb ? { ...base, ...wb } : { ...base }) : { ...wb };
  }

  #getAllMergedGroups() {
    const ids = new Set([...this.pg.groups.keys(), ...this.writeBehind.groupUpdates.keys()]);
    return [...ids].map((id) => this.#getMergedGroup(id));
  }

  #getMergedTarget(targetId) {
    const base = this.pg.targets.get(targetId);
    const wb = this.writeBehind.targetSnapshots.get(targetId);
    if (!base && !wb) return null;
    return base ? (wb ? { ...base, ...wb } : { ...base }) : { ...wb };
  }

  #getAllMergedTargets() {
    const ids = new Set([...this.pg.targets.keys(), ...this.writeBehind.targetSnapshots.keys()]);
    return [...ids].map((id) => this.#getMergedTarget(id));
  }

  #getMergedPriceHistory(targetId) {
    const byId = new Map();
    for (const p of this.pg.priceHistory) {
      if (p.targetId === targetId) byId.set(p.id, p);
    }
    for (const p of this.writeBehind.priceHistory) {
      if (p.targetId === targetId) byId.set(p.id, p);
    }
    const combined = [...byId.values()];
    combined.sort((a, b) => {
      const ta = Date.parse(a.recordedAt || 0);
      const tb = Date.parse(b.recordedAt || 0);
      if (tb !== ta) return tb - ta;
      return b.id - a.id;
    });
    return combined;
  }

  #getMergedStockEvents(targetId) {
    const byId = new Map();
    for (const s of this.pg.stockEvents) {
      if (s.targetId === targetId) byId.set(s.id, s);
    }
    for (const s of this.writeBehind.stockEvents) {
      if (s.targetId === targetId) byId.set(s.id, s);
    }
    const combined = [...byId.values()];
    combined.sort((a, b) => {
      const ta = Date.parse(a.recordedAt || 0);
      const tb = Date.parse(b.recordedAt || 0);
      if (tb !== ta) return tb - ta;
      return b.id - a.id;
    });
    return combined;
  }

  #getActivePromosForTarget(target) {
    const now = Date.now();
    const out = [];
    for (const promo of this.pg.promos.values()) {
      if (!promo.enabled) continue;
      if (promo.expiresAt && new Date(promo.expiresAt).getTime() <= now) continue;
      const match =
        (promo.scopeType === 'vendor' && promo.vendorSlug === target.vendorSlug) ||
        (promo.scopeType === 'group' && promo.groupId === target.groupId) ||
        (promo.scopeType === 'target' && promo.targetId === target.id);
      if (match) {
        out.push({
          id: promo.id,
          scopeType: promo.scopeType,
          code: promo.code,
          discountLabel: promo.discountLabel,
          discountType: promo.discountType ?? null,
          discountValue: promo.discountValue ?? null,
          notes: promo.notes,
          expiresAt: promo.expiresAt,
        });
      }
    }
    return out;
  }

  #toTargetView(target) {
    const isAllTimeLow =
      target.priceAmountCents !== null &&
      target.lowestPriceAmountCents !== null &&
      target.priceAmountCents <= target.lowestPriceAmountCents;
    return {
      ...target,
      isAllTimeLow,
      activePromos: this.#getActivePromosForTarget(target),
    };
  }

  #broadcastSse(eventKind, { vendorSlug = 'cstserver', groupId = null, targetId = null, payload = {} } = {}) {
    const envelope = {
      kind: eventKind,
      vendorSlug,
      groupId,
      targetId,
      payload,
      occurredAt: nowIso(),
    };
    const frame = `event: ${eventKind}\ndata: ${JSON.stringify(envelope)}\n\n`;
    for (const res of this.sseClients) {
      try {
        res.write(frame);
      } catch {
        this.sseClients.delete(res);
      }
    }
  }

  #recordAudit(entry) {
    this.pg.auditLogs.unshift({
      id: crypto.randomUUID(),
      eventType: entry.eventType,
      channelType: entry.channelType || null,
      vendorSlug: entry.vendorSlug || null,
      groupId: entry.groupId || null,
      targetId: entry.targetId || null,
      actorSub: entry.actorSub || null,
      recipientSummary: entry.recipientSummary || null,
      status: entry.status,
      message: entry.message || null,
      metadata: entry.metadata || {},
      createdAt: nowIso(),
    });
  }

  async #getSmtpConfig() {
    if (!this.pg.smtpEncrypted) return null;
    return decryptEnvelope(this.masterKey, this.pg.smtpEncrypted);
  }

  #resolveSmtpDialPort(cfg) {
    if (
      Number(cfg.port) === 465 &&
      (cfg.host === '127.0.0.1' || cfg.host === 'localhost') &&
      this.smtpSink?.tlsPort
    ) {
      return this.smtpSink.tlsPort;
    }
    return cfg.port;
  }

  async #dispatchAlertEmail({ eventType, target = null, group = null, subject, reasonText }) {
    const cfg = await this.#getSmtpConfig();
    if (!cfg || !cfg.enabled || !cfg.host || !cfg.to || cfg.to.length === 0) {
      return;
    }

    const effectiveFrom = (cfg.from || '').trim() || cfg.username || 'alerts@example.test';
    const promos = target ? this.#getActivePromosForTarget(target) : [];
    const promoLines = promos.map((p) => `优惠码: ${p.code} (${p.discountLabel})`);
    const ctaUrl = target
      ? (target.customOrderUrl && target.customOrderUrl.trim() ? target.customOrderUrl : target.orderUrl)
      : 'https://cstserver.com/store.php?c=cloud';

    const textBody = [
      subject,
      reasonText,
      target ? `价格: ${target.priceDisplay} | 状态: ${target.stockStatus}` : '',
      ...promoLines,
      `立即下单: ${ctaUrl}`,
    ]
      .filter(Boolean)
      .join('\n');

    const htmlPromo = promos.length
      ? `<ul>${promos.map((p) => `<li>优惠码: <strong>${p.code}</strong> (${p.discountLabel})</li>`).join('')}</ul>`
      : '';
    const htmlBody = `<html><body>
      <h2>${subject}</h2>
      <p>${reasonText}</p>
      ${target ? `<p>当前价格: <strong>${target.priceDisplay}</strong> | 库存: ${target.stockStatus}</p>` : ''}
      ${htmlPromo}
      <p><a href="${ctaUrl}">立即下单</a></p>
    </body></html>`;

    try {
      await sendSmtpReal({
        host: cfg.host,
        port: this.#resolveSmtpDialPort(cfg),
        username: cfg.username,
        password: cfg.password,
        from: effectiveFrom,
        to: cfg.to,
        subject,
        textBody,
        htmlBody,
        useTls: cfg.useTls,
        useStarttls: cfg.useStarttls,
      });
      this.#recordAudit({
        eventType,
        channelType: 'smtp',
        vendorSlug: target?.vendorSlug || group?.vendorSlug || 'cstserver',
        groupId: group?.id || target?.groupId || null,
        targetId: target?.id || null,
        recipientSummary: cfg.to.map(maskSecret).join(', '),
        status: 'sent',
        message: subject,
        metadata: { promoCount: promos.length },
      });
    } catch (err) {
      this.#recordAudit({
        eventType,
        channelType: 'smtp',
        vendorSlug: target?.vendorSlug || group?.vendorSlug || 'cstserver',
        groupId: group?.id || target?.groupId || null,
        targetId: target?.id || null,
        recipientSummary: cfg.to.map(maskSecret).join(', '),
        status: 'failed',
        message: String(err.message || err),
        metadata: { smtpCode: err.smtpCode || null },
      });
    }
  }

  async #fetchJwks(forceRefresh = false) {
    if (!forceRefresh && this.cachedJwksByKid.size > 0) {
      return this.cachedJwksByKid;
    }
    if (this.jwksInFlight) {
      return this.jwksInFlight;
    }
    this.jwksInFlight = (async () => {
      if (!this.cachedOidcMeta) {
        const metaRes = await fetch(`${this.oidcProvider.issuerUrl}/.well-known/openid-configuration`);
        this.cachedOidcMeta = await metaRes.json();
      }
      const jwksUri = validateHttpUrl(this.cachedOidcMeta.jwks_uri);
      const jwksRes = await fetch(jwksUri);
      const jwksBody = await jwksRes.json();
      const map = new Map();
      for (const jwk of jwksBody.keys || []) {
        if (jwk.kid) {
          map.set(jwk.kid, jwkToKeyObject(jwk));
        }
      }
      this.cachedJwksByKid = map;
      return map;
    })();
    try {
      return await this.jwksInFlight;
    } finally {
      this.jwksInFlight = null;
    }
  }

  async #authenticate(req) {
    if (this.authMode === 'dev_bypass') {
      const peer =
        this.simulatedRemoteAddress !== undefined ? this.simulatedRemoteAddress : req.socket?.remoteAddress || null;
      if (!peer) {
        const err = new Error('missing TCP ConnectInfo for dev_bypass');
        err.status = 401;
        err.code = 'UNAUTHORIZED';
        throw err;
      }
      const isLoopback = peer === '127.0.0.1' || peer === '::1' || peer === '::ffff:127.0.0.1';
      if (!isLoopback) {
        const err = new Error('dev_bypass strictly restricted to TCP loopback');
        err.status = 403;
        err.code = 'FORBIDDEN';
        throw err;
      }
      return {
        oidcSub: 'dev-bypass-local-admin',
        email: 'dev-admin@example.test',
        displayName: 'Local Dev Admin',
        role: 'admin',
      };
    }

    const authHeader = String(req.headers.authorization || '');
    if (!authHeader.toLowerCase().startsWith('bearer ')) {
      const err = new Error('missing Bearer token');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }
    const token = authHeader.slice(7).trim();
    const parts = token.split('.');
    if (parts.length === 5) {
      const err = new Error('5-segment JWE encrypted tokens are not supported; configure RS256 signing without JWE encryption');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }
    if (parts.length !== 3) {
      const err = new Error('malformed JWT segment count');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    let header;
    let claims;
    try {
      header = JSON.parse(base64UrlToBuffer(parts[0]).toString('utf8'));
      claims = JSON.parse(base64UrlToBuffer(parts[1]).toString('utf8'));
    } catch {
      const err = new Error('invalid JWT encoding');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    if (header.alg !== 'RS256') {
      const err = new Error(`unsupported JWT alg '${header.alg}'; RS256 required`);
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    let jwksMap = await this.#fetchJwks(false);
    let keyObj = header.kid ? jwksMap.get(header.kid) : null;
    if (!keyObj) {
      jwksMap = await this.#fetchJwks(true);
      keyObj = header.kid ? jwksMap.get(header.kid) : null;
    }
    if (!keyObj) {
      const err = new Error('unknown signing kid');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    const verifier = crypto.createVerify('RSA-SHA256');
    verifier.update(`${parts[0]}.${parts[1]}`);
    const sigOk = verifier.verify(keyObj, base64UrlToBuffer(parts[2]));
    if (!sigOk) {
      const err = new Error('invalid JWT signature');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    const nowSec = Math.floor(Date.now() / 1000);
    if (typeof claims.exp === 'number' && claims.exp <= nowSec) {
      const err = new Error('JWT expired');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }
    if (typeof claims.nbf === 'number' && claims.nbf > nowSec + 5) {
      const err = new Error('JWT not yet valid');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    const normIss = (s) => String(s || '').replace(/\/+$/, '');
    if (normIss(claims.iss) !== normIss(this.oidcProvider.issuerUrl)) {
      const err = new Error('invalid token issuer');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    const audList = Array.isArray(claims.aud) ? claims.aud : [claims.aud];
    if (!audList.includes(this.audience)) {
      const err = new Error('invalid token audience');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    const sub = String(claims.sub || '').trim();
    if (!sub) {
      const err = new Error('empty token subject');
      err.status = 401;
      err.code = 'UNAUTHORIZED';
      throw err;
    }

    const email = claims.email ? String(claims.email) : null;
    const groups = Array.isArray(claims.groups) ? claims.groups.map((g) => String(g).toLowerCase()) : [];
    const isAdmin =
      claims.is_superuser === true ||
      groups.some((g) => this.adminGroups.has(g)) ||
      (email && this.adminEmails.has(email.toLowerCase())) ||
      this.adminSubs.has(sub);

    if (!isAdmin) {
      const err = new Error('admin role required');
      err.status = 403;
      err.code = 'FORBIDDEN';
      throw err;
    }

    return {
      oidcSub: sub,
      email,
      displayName: claims.name ? String(claims.name) : sub,
      role: 'admin',
    };
  }

  async #probeSingleGroup(groupId) {
    const group = this.#getMergedGroup(groupId);
    if (!group) {
      const err = new Error(`group '${groupId}' not found`);
      err.status = 404;
      err.code = 'NOT_FOUND';
      throw err;
    }

    const gid = group.externalGid;
    if (this.probeInFlight.has(gid)) {
      return this.probeInFlight.get(gid);
    }

    const execPromise = this.#executeProbePipeline(group.id);
    this.probeInFlight.set(gid, execPromise);
    try {
      return await execPromise;
    } finally {
      this.probeInFlight.delete(gid);
    }
  }

  async #executeProbePipeline(groupId) {
    const group = this.#getMergedGroup(groupId);
    const gid = group.externalGid;
    const now = nowIso();
    const nowMs = Date.now();

    let rawHtml = '';
    try {
      const res = await fetch(`${this.cstServer.baseUrl}/store.php?action=products`, {
        method: 'POST',
        headers: {
          'content-type': 'application/x-www-form-urlencoded',
          'x-requested-with': 'XMLHttpRequest',
          'accept-encoding': 'br, gzip',
        },
        body: `gid=${encodeURIComponent(gid)}`,
        signal: AbortSignal.timeout(this.timings.probeTimeoutMs),
      });
      if (!res.ok) {
        throw new Error(`upstream HTTP ${res.status}`);
      }
      rawHtml = await res.text();
    } catch (err) {
      return await this.#handleProbeFailure(group, String(err.message || err));
    }

    const sha256 = crypto.createHash('sha256').update(Buffer.from(rawHtml, 'utf8')).digest('hex');
    const prevHash = this.writeBehind.lastHashByGid.get(gid) ?? group.lastHash;

    if (prevHash === sha256 && group.consecutiveFailures === 0) {
      // SHA-256 fast path: zero DOM parse, update heartbeat in write-behind
      this.writeBehind.groupUpdates.set(group.id, {
        ...group,
        lastProbedAt: now,
        updatedAt: now,
      });
      return { kind: 'unchanged', groupId: group.id, externalGid: gid, sha256 };
    }

    let parsedProducts;
    try {
      parsedProducts = parseGroupProducts(rawHtml, gid);
    } catch (err) {
      return await this.#handleProbeFailure(group, String(err.message || err));
    }

    const wasFailing = group.consecutiveFailures > 0;
    this.writeBehind.lastHashByGid.set(gid, sha256);
    this.writeBehind.groupUpdates.set(group.id, {
      ...group,
      lastHash: sha256,
      lastProbedAt: now,
      consecutiveFailures: 0,
      lastError: null,
      updatedAt: now,
    });

    // Reset failure streak on all targets in group
    const groupTargets = this.#getAllMergedTargets().filter((t) => t.groupId === group.id);

    let transitions = 0;
    for (const prod of parsedProducts) {
      let existing = groupTargets.find((t) => t.externalPid === prod.externalPid);
      if (!existing) {
        const newId = crypto.randomUUID();
        existing = {
          id: newId,
          groupId: group.id,
          vendorSlug: group.vendorSlug,
          externalGid: gid,
          externalPid: prod.externalPid,
          name: prod.name,
          specs: prod.specs,
          enabled: true,
          regionCode: group.regionCode,
          chinaOptimized: group.chinaOptimized,
          routeTypes: [...group.routeTypes],
          customTags: [],
          stockStatus: 'unknown',
          lastStockChangedAt: null,
          restockAlertEnabled: false,
          restockCooldownSecs: this.timings.restockCooldownSecs,
          lastRestockAlertAt: null,
          lastFaultAlertAt: null,
          consecutiveFailures: 0,
          priceAmountCents: null,
          priceCurrency: prod.priceCurrency,
          billingCycle: prod.billingCycle,
          priceDisplay: '',
          previousPriceAmountCents: null,
          lowestPriceAmountCents: null,
          highestPriceAmountCents: null,
          priceAlertEnabled: false,
          targetPriceCents: null,
          priceCooldownSecs: this.timings.priceCooldownSecs,
          lastPriceAlertAt: null,
          orderUrl: prod.orderUrl,
          customOrderUrl: null,
          storeUrl: prod.storeUrl,
          lastSeenAt: now,
          createdAt: now,
          updatedAt: now,
        };
      }

      const nextTarget = {
        ...existing,
        name: prod.name,
        specs: prod.specs,
        consecutiveFailures: 0,
        lastSeenAt: now,
        updatedAt: now,
      };

      // Stock state machine
      if (existing.stockStatus !== prod.stockStatus) {
        const fromStatus = existing.stockStatus;
        const toStatus = prod.stockStatus;
        transitions += 1;
        nextTarget.stockStatus = toStatus;
        nextTarget.lastStockChangedAt = now;

        const evt = {
          id: this.pg.nextSeq++,
          targetId: existing.id,
          fromStatus,
          toStatus,
          reason: fromStatus === 'unknown' ? 'initial_baseline' : 'probe_observed',
          recordedAt: now,
        };
        this.writeBehind.stockEvents.push(evt);

        if (fromStatus !== 'unknown') {
          const willAlert =
            existing.restockAlertEnabled &&
            fromStatus === 'out_of_stock' &&
            toStatus === 'in_stock' &&
            (!existing.lastRestockAlertAt ||
              nowMs - new Date(existing.lastRestockAlertAt).getTime() >= existing.restockCooldownSecs * 1000);
          this.#broadcastSse('stock_changed', {
            vendorSlug: group.vendorSlug,
            groupId: group.id,
            targetId: existing.id,
            payload: {
              targetId: existing.id,
              targetName: nextTarget.name,
              fromStatus,
              toStatus,
              shouldAlert: willAlert,
              cooldownSecs: existing.restockCooldownSecs,
            },
          });
        }

        if (existing.restockAlertEnabled && fromStatus === 'out_of_stock' && toStatus === 'in_stock') {
          const lastAlertMs = existing.lastRestockAlertAt ? new Date(existing.lastRestockAlertAt).getTime() : 0;
          if (!lastAlertMs || nowMs - lastAlertMs >= existing.restockCooldownSecs * 1000) {
            nextTarget.lastRestockAlertAt = now;
            await this.#dispatchAlertEmail({
              eventType: 'restock_alert',
              target: nextTarget,
              group,
              subject: `[补货告警] ${nextTarget.name} 已补货`,
              reasonText: `${nextTarget.name} (pid=${nextTarget.externalPid}) 库存状态从 out_of_stock 变为 in_stock`,
            });
          } else {
            this.#recordAudit({
              eventType: 'restock_cooldown_suppressed',
              channelType: 'smtp',
              vendorSlug: nextTarget.vendorSlug,
              groupId: group.id,
              targetId: existing.id,
              status: 'suppressed',
              message: `Restock alert suppressed by cooldown (${existing.restockCooldownSecs}s)`,
            });
          }
        }
      }

      // Price state machine
      if (prod.priceAmountCents !== null && prod.priceAmountCents !== existing.priceAmountCents) {
        const prevCents = existing.priceAmountCents;
        nextTarget.priceAmountCents = prod.priceAmountCents;
        nextTarget.priceDisplay = prod.priceDisplay;
        nextTarget.billingCycle = prod.billingCycle;
        nextTarget.priceCurrency = prod.priceCurrency;

        if (prevCents !== null) {
          nextTarget.previousPriceAmountCents = prevCents;
        }
        nextTarget.lowestPriceAmountCents =
          existing.lowestPriceAmountCents === null
            ? prod.priceAmountCents
            : Math.min(existing.lowestPriceAmountCents, prod.priceAmountCents);
        nextTarget.highestPriceAmountCents =
          existing.highestPriceAmountCents === null
            ? prod.priceAmountCents
            : Math.max(existing.highestPriceAmountCents, prod.priceAmountCents);

        const priceEntry = {
          id: this.pg.nextSeq++,
          targetId: existing.id,
          priceAmountCents: prod.priceAmountCents,
          priceCurrency: prod.priceCurrency,
          billingCycle: prod.billingCycle,
          priceDisplay: prod.priceDisplay,
          recordedAt: now,
        };
        this.writeBehind.priceHistory.push(priceEntry);

        if (prevCents !== null) {
          const hitTarget =
            nextTarget.targetPriceCents !== null && prod.priceAmountCents <= nextTarget.targetPriceCents;
          const dropped = prod.priceAmountCents < prevCents;
          const willPriceAlert =
            nextTarget.priceAlertEnabled &&
            (dropped || hitTarget) &&
            (!existing.lastPriceAlertAt ||
              nowMs - new Date(existing.lastPriceAlertAt).getTime() >= existing.priceCooldownSecs * 1000);
          this.#broadcastSse('price_changed', {
            vendorSlug: group.vendorSlug,
            groupId: group.id,
            targetId: existing.id,
            payload: {
              targetId: existing.id,
              targetName: nextTarget.name,
              previousCents: prevCents,
              currentCents: prod.priceAmountCents,
              priceCurrency: prod.priceCurrency,
              billingCycle: prod.billingCycle,
              priceDisplay: prod.priceDisplay,
              shouldAlert: willPriceAlert,
              cooldownSecs: existing.priceCooldownSecs,
            },
          });

          if (nextTarget.priceAlertEnabled && (dropped || hitTarget)) {
            const lastPriceMs = existing.lastPriceAlertAt ? new Date(existing.lastPriceAlertAt).getTime() : 0;
            if (!lastPriceMs || nowMs - lastPriceMs >= existing.priceCooldownSecs * 1000) {
              nextTarget.lastPriceAlertAt = now;
              await this.#dispatchAlertEmail({
                eventType: 'price_drop_alert',
                target: nextTarget,
                group,
                subject: `[降价告警] ${nextTarget.name} 当前 ${nextTarget.priceDisplay}`,
                reasonText: `${nextTarget.name} 价格变动: ${existing.priceDisplay} -> ${nextTarget.priceDisplay}`,
              });
            }
          }
        }
      }

      this.writeBehind.targetSnapshots.set(existing.id, nextTarget);
    }

    if (wasFailing) {
      this.#broadcastSse('probe_recovered', {
        vendorSlug: group.vendorSlug,
        groupId: group.id,
        payload: {
          externalGid: gid,
          consecutiveFailuresBefore: group.consecutiveFailures,
        },
      });
    }

    return {
      kind: 'updated',
      groupId: group.id,
      externalGid: gid,
      parsedCount: parsedProducts.length,
      transitions,
    };
  }

  async #handleProbeFailure(group, errorMsg) {
    const now = nowIso();
    const nextFailures = group.consecutiveFailures + 1;
    const updatedGroup = {
      ...group,
      lastProbedAt: now,
      consecutiveFailures: nextFailures,
      lastError: errorMsg,
      updatedAt: now,
    };
    this.writeBehind.groupUpdates.set(group.id, updatedGroup);

    for (const t of this.#getAllMergedTargets()) {
      if (t.groupId === group.id) {
        this.writeBehind.targetSnapshots.set(t.id, {
          ...t,
          consecutiveFailures: nextFailures,
          updatedAt: now,
        });
      }
    }

    this.#broadcastSse('probe_failed', {
      vendorSlug: group.vendorSlug,
      groupId: group.id,
      payload: {
        externalGid: group.externalGid,
        groupName: group.name,
        consecutiveFailures: nextFailures,
        error: errorMsg,
        shouldAlert: nextFailures === this.timings.faultAlertThreshold,
        cooldownSecs: this.timings.restockCooldownSecs,
      },
    });

    this.#recordAudit({
      eventType: 'probe_failed',
      vendorSlug: group.vendorSlug,
      groupId: group.id,
      status: 'error',
      message: errorMsg,
      metadata: { consecutiveFailures: nextFailures },
    });

    if (nextFailures === this.timings.faultAlertThreshold) {
      await this.#dispatchAlertEmail({
        eventType: 'fault_alert',
        group: updatedGroup,
        subject: `[故障告警] 分组 ${group.name} 连续探测失败 ${nextFailures} 次`,
        reasonText: `最近一次错误: ${errorMsg}`,
      });
    }

    return {
      kind: 'failed',
      groupId: group.id,
      externalGid: group.externalGid,
      consecutiveFailures: nextFailures,
      error: errorMsg,
    };
  }

  async #runDiscovery() {
    const res = await fetch(`${this.cstServer.baseUrl}/store.php?c=cloud`, {
      signal: AbortSignal.timeout(this.timings.probeTimeoutMs),
    });
    const html = await res.text();
    const discovered = parseDiscoveredGroups(html);
    const now = nowIso();
    let createdCount = 0;

    const existingGroups = this.#getAllMergedGroups();
    for (const dg of discovered) {
      const existing = existingGroups.find((g) => g.externalGid === dg.externalGid);
      if (!existing) {
        const id = crypto.randomUUID();
        this.writeBehind.groupUpdates.set(id, {
          id,
          vendorSlug: 'cstserver',
          externalGid: dg.externalGid,
          name: dg.name,
          iconUrl: dg.iconUrl,
          regionCode: dg.inferredRegion,
          chinaOptimized: dg.inferredChinaOptimized,
          routeTypes: dg.inferredRouteTypes,
          enabled: true,
          pollIntervalSecs: 60,
          lastHash: null,
          lastProbedAt: null,
          lastCheckpointAt: null,
          consecutiveFailures: 0,
          lastError: null,
          createdAt: now,
          updatedAt: now,
        });
        createdCount += 1;
      }
    }

    this.#broadcastSse('group_synced', {
      vendorSlug: 'cstserver',
      payload: {
        discoveredGroupsCount: discovered.length,
        createdCount,
      },
    });
    return { discoveredGroupsCount: discovered.length, createdCount };
  }

  #flushWriteBehindNow() {
    // Pop batch immediately (fire-and-drop semantics per Architecture Revision v1.2)
    const poppedGroups = new Map(this.writeBehind.groupUpdates);
    const poppedTargets = new Map(this.writeBehind.targetSnapshots);
    const poppedPriceHistory = [...this.writeBehind.priceHistory];
    const poppedStockEvents = [...this.writeBehind.stockEvents];

    this.writeBehind.groupUpdates.clear();
    this.writeBehind.targetSnapshots.clear();
    this.writeBehind.priceHistory = [];
    this.writeBehind.stockEvents = [];

    if (this.pg.simulateFlushFailure) {
      this.lastFlushStatus = 'failed';
      throw Object.assign(new Error('PG flush failed; popped write-behind batch discarded (fire-and-drop)'), {
        status: 502,
        code: 'DATABASE_ERROR',
      });
    }

    this.pg.queryCount += 1;
    this.pg.flushCount += 1;

    for (const [gid, g] of poppedGroups) {
      this.pg.groups.set(gid, g);
    }
    for (const [tid, t] of poppedTargets) {
      this.pg.targets.set(tid, t);
    }
    this.pg.priceHistory.push(...poppedPriceHistory);
    this.pg.stockEvents.push(...poppedStockEvents);

    this.lastFlushAt = nowIso();
    this.lastFlushStatus = 'ok';

    return {
      status: 'ok',
      flushedGroups: poppedGroups.size,
      flushedTargets: poppedTargets.size,
      flushedPriceHistory: poppedPriceHistory.length,
      flushedStockEvents: poppedStockEvents.length,
      lastFlushAt: this.lastFlushAt,
      lastFlushStatus: this.lastFlushStatus,
    };
  }

  #sendJson(res, status, payload, reqId, extraHeaders = {}) {
    res.writeHead(status, {
      'content-type': 'application/json; charset=utf-8',
      'x-request-id': reqId,
      'cache-control': 'no-store',
      ...extraHeaders,
    });
    res.end(JSON.stringify(payload));
  }

  #sendError(res, status, code, message, reqId) {
    this.#sendJson(res, status, { code, message, requestId: reqId }, reqId);
  }

  async #readJsonBody(req) {
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const raw = Buffer.concat(chunks).toString('utf8');
    if (!raw.trim()) return {};
    try {
      return JSON.parse(raw);
    } catch {
      const err = new Error('malformed JSON request body');
      err.status = 400;
      err.code = 'INVALID_INPUT';
      throw err;
    }
  }

  async #handleHttp(req, res) {
    const incomingReqId = String(req.headers['x-request-id'] || '').trim();
    const reqId = incomingReqId && incomingReqId.length <= 128 ? incomingReqId : crypto.randomUUID();
    const rawUrl = req.url || '/';
    const url = new URL(rawUrl, 'http://127.0.0.1');
    const path = url.pathname;
    const method = req.method || 'GET';

    try {
      // 1. Path traversal guard
      const decodedPath = decodeURIComponent(rawUrl);
      if (decodedPath.includes('..') || decodedPath.includes('\0') || path === '/.env') {
        return this.#sendError(res, 404, 'NOT_FOUND', 'resource not found', reqId);
      }

      // 2. Public endpoints
      if (path === '/health') {
        if (method !== 'GET') {
          return this.#sendError(res, 405, 'INVALID_INPUT', `method ${method} not allowed`, reqId);
        }
        // Executes 0 PG queries (v1.2)
        return this.#sendJson(
          res,
          200,
          {
            status: 'ok',
            service: 'vps-stock-monitor',
            lastFlushAt: this.lastFlushAt,
            lastFlushStatus: this.lastFlushStatus,
          },
          reqId,
        );
      }

      if (path === '/api/v1/auth/config') {
        if (method !== 'GET') {
          return this.#sendError(res, 405, 'INVALID_INPUT', `method ${method} not allowed`, reqId);
        }
        return this.#sendJson(
          res,
          200,
          {
            authMode: this.authMode,
            issuerUrl: this.authMode === 'oidc' ? this.oidcProvider.issuerUrl : null,
            clientId: this.authMode === 'oidc' ? this.clientId : null,
            scopes: 'openid profile email',
          },
          reqId,
        );
      }

      // 3. Protected /api/v1/** endpoints
      if (path.startsWith('/api/v1/')) {
        const user = await this.#authenticate(req);

        if (path === '/api/v1/auth/me') {
          if (method !== 'GET') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          return this.#sendJson(
            res,
            200,
            {
              id: crypto.randomUUID(),
              oidcSub: user.oidcSub,
              email: user.email,
              displayName: user.displayName,
              role: user.role,
              createdAt: nowIso(),
              lastLoginAt: nowIso(),
            },
            reqId,
          );
        }

        if (path === '/api/v1/groups') {
          if (method !== 'GET') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          let groups = this.#getAllMergedGroups();
          const vendorSlug = url.searchParams.get('vendorSlug') ?? url.searchParams.get('vendor_slug');
          if (vendorSlug && vendorSlug.trim()) {
            groups = groups.filter((g) => g.vendorSlug === vendorSlug.trim());
          }
          const q = url.searchParams.get('q');
          if (q && q.trim()) {
            const needle = q.trim().toLowerCase();
            groups = groups.filter(
              (g) =>
                g.name.toLowerCase().includes(needle) ||
                g.externalGid.toLowerCase().includes(needle) ||
                g.regionCode.toLowerCase().includes(needle) ||
                g.vendorSlug.toLowerCase().includes(needle),
            );
          }
          const total = groups.length;
          const rawOffset = url.searchParams.get('offset');
          const rawLimit = url.searchParams.get('limit');
          if (rawOffset !== null || rawLimit !== null) {
            const start = Math.max(0, Math.min(total, Number.parseInt(rawOffset || '0', 10) || 0));
            const lim = rawLimit !== null ? Math.max(1, Math.min(200, Number.parseInt(rawLimit, 10) || 20)) : total - start;
            groups = groups.slice(start, start + lim);
          }
          return this.#sendJson(res, 200, groups, reqId, { 'x-total-count': String(total) });
        }

        if (path === '/api/v1/targets') {
          if (method !== 'GET') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          const qp = (camel, snake) => url.searchParams.get(camel) ?? url.searchParams.get(snake);
          const vendorSlug = qp('vendorSlug', 'vendor_slug');
          const groupId = qp('groupId', 'group_id');
          const regionCode = qp('regionCode', 'region_code');
          const routeType = qp('routeType', 'route_type');
          const chinaOptimizedRaw = qp('chinaOptimized', 'china_optimized');
          const stockStatus = qp('stockStatus', 'stock_status');
          const tag = url.searchParams.get('tag');
          const q = url.searchParams.get('q');
          const rawOffset = url.searchParams.get('offset');
          const rawLimit = url.searchParams.get('limit');

          if (groupId && !UUID_RE.test(groupId)) {
            return this.#sendError(res, 400, 'INVALID_INPUT', 'invalid groupId UUID', reqId);
          }
          if (routeType && !VALID_ROUTE_TYPES.has(routeType.trim().toLowerCase())) {
            return this.#sendError(res, 400, 'INVALID_INPUT', `invalid routeType '${routeType}'`, reqId);
          }
          if (stockStatus && !VALID_STOCK_STATUSES.has(stockStatus.trim().toLowerCase())) {
            return this.#sendError(res, 400, 'INVALID_INPUT', `invalid stockStatus '${stockStatus}'`, reqId);
          }

          let results = this.#getAllMergedTargets();
          if (vendorSlug) results = results.filter((t) => t.vendorSlug === vendorSlug.trim());
          if (groupId) results = results.filter((t) => t.groupId === groupId.trim());
          if (regionCode) results = results.filter((t) => t.regionCode.toLowerCase() === regionCode.trim().toLowerCase());
          if (routeType) results = results.filter((t) => t.routeTypes.includes(routeType.trim().toLowerCase()));
          if (chinaOptimizedRaw !== null) {
            const want = chinaOptimizedRaw.trim().toLowerCase() === 'true';
            results = results.filter((t) => t.chinaOptimized === want);
          }
          if (stockStatus) results = results.filter((t) => t.stockStatus === stockStatus.trim().toLowerCase());
          if (tag) results = results.filter((t) => t.customTags.includes(tag.trim()));
          if (q && q.trim()) {
            const needle = q.trim().toLowerCase();
            results = results.filter(
              (t) =>
                t.name.toLowerCase().includes(needle) ||
                t.externalPid.toLowerCase().includes(needle) ||
                t.externalGid.toLowerCase().includes(needle) ||
                t.regionCode.toLowerCase().includes(needle) ||
                t.specs.some((s) => s.toLowerCase().includes(needle)),
            );
          }

          const total = results.length;
          if (rawOffset !== null || rawLimit !== null) {
            const start = Math.max(0, Math.min(total, Number.parseInt(rawOffset || '0', 10) || 0));
            const lim = rawLimit !== null ? Math.max(1, Math.min(200, Number.parseInt(rawLimit, 10) || 20)) : total - start;
            results = results.slice(start, start + lim);
          }

          return this.#sendJson(
            res,
            200,
            results.map((t) => this.#toTargetView(t)),
            reqId,
            { 'x-total-count': String(total) },
          );
        }

        const targetMatch = /^\/api\/v1\/targets\/([^/]+)(?:\/(history|events|price-history))?$/.exec(path);
        if (targetMatch) {
          const targetId = targetMatch[1];
          const sub = targetMatch[2] || null;
          if (!UUID_RE.test(targetId)) {
            return this.#sendError(res, 400, 'INVALID_INPUT', 'invalid target UUID', reqId);
          }
          const existing = this.#getMergedTarget(targetId);
          if (!existing) {
            return this.#sendError(res, 404, 'NOT_FOUND', 'target not found', reqId);
          }

          if (!sub && method === 'PATCH') {
            const body = await this.#readJsonBody(req);
            const updated = { ...existing, updatedAt: nowIso() };
            if (body.regionCode !== undefined) updated.regionCode = String(body.regionCode).trim();
            if (body.chinaOptimized !== undefined) updated.chinaOptimized = Boolean(body.chinaOptimized);
            if (body.routeTypes !== undefined) {
              if (!Array.isArray(body.routeTypes) || body.routeTypes.some((r) => !VALID_ROUTE_TYPES.has(r))) {
                return this.#sendError(res, 400, 'INVALID_INPUT', 'invalid routeTypes', reqId);
              }
              updated.routeTypes = [...body.routeTypes];
            }
            if (body.customTags !== undefined) {
              updated.customTags = Array.isArray(body.customTags) ? body.customTags.map(String) : [];
            }
            if (body.restockAlertEnabled !== undefined) updated.restockAlertEnabled = Boolean(body.restockAlertEnabled);
            if (body.priceAlertEnabled !== undefined) updated.priceAlertEnabled = Boolean(body.priceAlertEnabled);
            if (body.targetPriceCents !== undefined) {
              if (body.targetPriceCents !== null && (!Number.isInteger(body.targetPriceCents) || body.targetPriceCents < 0)) {
                return this.#sendError(res, 400, 'INVALID_INPUT', 'targetPriceCents must be non-negative integer', reqId);
              }
              updated.targetPriceCents = body.targetPriceCents;
            }
            if (body.restockCooldownSecs !== undefined) {
              if (!Number.isInteger(body.restockCooldownSecs) || body.restockCooldownSecs < 0) {
                return this.#sendError(res, 400, 'INVALID_INPUT', 'restockCooldownSecs must be >= 0', reqId);
              }
              updated.restockCooldownSecs = body.restockCooldownSecs;
            }
            if (body.priceCooldownSecs !== undefined) {
              if (!Number.isInteger(body.priceCooldownSecs) || body.priceCooldownSecs < 0) {
                return this.#sendError(res, 400, 'INVALID_INPUT', 'priceCooldownSecs must be >= 0', reqId);
              }
              updated.priceCooldownSecs = body.priceCooldownSecs;
            }
            if (body.customOrderUrl !== undefined) {
              if (body.customOrderUrl === null || String(body.customOrderUrl).trim() === '') {
                updated.customOrderUrl = null;
              } else {
                try {
                  updated.customOrderUrl = validateHttpUrl(body.customOrderUrl);
                } catch (e) {
                  return this.#sendError(res, 422, 'SSRF_BLOCKED', e.message, reqId);
                }
              }
            }
            if (body.storeUrl !== undefined) {
              try {
                updated.storeUrl = validateHttpUrl(body.storeUrl);
              } catch (e) {
                return this.#sendError(res, 422, 'SSRF_BLOCKED', e.message, reqId);
              }
            }
            if (body.enabled !== undefined) updated.enabled = Boolean(body.enabled);

            // Persist user mutations immediately (v1.2)
            this.pg.targets.set(targetId, updated);
            this.writeBehind.targetSnapshots.delete(targetId);
            return this.#sendJson(res, 200, this.#toTargetView(updated), reqId);
          }

          if (sub === 'history' && method === 'GET') {
            return this.#sendJson(
              res,
              200,
              {
                targetId,
                priceHistory: this.#getMergedPriceHistory(targetId),
                stockEvents: this.#getMergedStockEvents(targetId),
              },
              reqId,
            );
          }
          if (sub === 'events' && method === 'GET') {
            return this.#sendJson(res, 200, this.#getMergedStockEvents(targetId), reqId);
          }
          if (sub === 'price-history' && method === 'GET') {
            return this.#sendJson(res, 200, this.#getMergedPriceHistory(targetId), reqId);
          }
          return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
        }

        if (path === '/api/v1/probes/trigger') {
          if (method !== 'POST') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          const body = await this.#readJsonBody(req);
          if (body.groupId) {
            if (!UUID_RE.test(body.groupId)) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'invalid groupId', reqId);
            }
            const outcome = await this.#probeSingleGroup(body.groupId);
            return this.#sendJson(res, 200, { outcomes: [outcome] }, reqId);
          }
          const outcomes = [];
          for (const g of this.#getAllMergedGroups()) {
            outcomes.push(await this.#probeSingleGroup(g.id));
          }
          return this.#sendJson(res, 200, { outcomes }, reqId);
        }

        if (path === '/api/v1/discovery/trigger') {
          if (method !== 'POST') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          const result = await this.#runDiscovery();
          return this.#sendJson(res, 200, result, reqId);
        }

        if (path === '/api/v1/admin/flush-now') {
          if (method !== 'POST') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          const result = this.#flushWriteBehindNow();
          return this.#sendJson(res, 200, result, reqId);
        }

        if (path === '/api/v1/promos') {
          if (method === 'GET') {
            return this.#sendJson(res, 200, [...this.pg.promos.values()], reqId);
          }
          if (method === 'POST') {
            const body = await this.#readJsonBody(req);
            const scopeType = String(body.scopeType || '');
            if (!VALID_PROMO_SCOPES.has(scopeType)) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'invalid scopeType', reqId);
            }
            const code = String(body.code || '').trim();
            if (!code) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'promo code cannot be blank', reqId);
            }
            const vendorSlug = body.vendorSlug ? String(body.vendorSlug).trim() : null;
            const groupId = body.groupId || null;
            const targetId = body.targetId || null;

            if (scopeType === 'vendor' && (!vendorSlug || groupId || targetId)) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'vendor promo requires vendorSlug and null groupId/targetId', reqId);
            }
            if (scopeType === 'group' && (!groupId || targetId)) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'group promo requires groupId and null targetId', reqId);
            }
            if (scopeType === 'target' && !targetId) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'target promo requires targetId', reqId);
            }
            if (groupId && !this.#getMergedGroup(groupId)) {
              return this.#sendError(res, 404, 'NOT_FOUND', 'referenced groupId not found', reqId);
            }
            if (targetId && !this.#getMergedTarget(targetId)) {
              return this.#sendError(res, 404, 'NOT_FOUND', 'referenced targetId not found', reqId);
            }

            const discountType = body.discountType ?? null;
            const discountValue = body.discountValue ?? null;
            if ((discountType === null) !== (discountValue === null)) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'discountType and discountValue must match', reqId);
            }
            if (discountType === 'rate' && (discountValue < 100 || discountValue > 9900)) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'invalid rate discountValue', reqId);
            }
            if (discountType === 'fixed_amount' && discountValue <= 0) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'invalid fixed_amount discountValue', reqId);
            }
            let discountLabel = String(body.discountLabel || '').trim();
            if (!discountLabel) {
              if (discountType === 'rate') {
                discountLabel = `${Number((discountValue / 1000).toFixed(3))}折`;
              } else if (discountType === 'fixed_amount') {
                discountLabel = `立减 $${(discountValue / 100).toFixed(2)}`;
              }
            }

            const now = nowIso();
            const promo = {
              id: crypto.randomUUID(),
              scopeType,
              vendorSlug,
              groupId,
              targetId,
              code,
              discountLabel,
              discountType,
              discountValue,
              notes: body.notes ?? null,
              expiresAt: body.expiresAt ?? null,
              enabled: body.enabled !== undefined ? Boolean(body.enabled) : true,
              createdAt: now,
              updatedAt: now,
            };
            this.pg.promos.set(promo.id, promo);
            return this.#sendJson(res, 201, promo, reqId);
          }
          return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
        }

        const promoMatch = /^\/api\/v1\/promos\/([^/]+)$/.exec(path);
        if (promoMatch) {
          const pid = promoMatch[1];
          const existing = this.pg.promos.get(pid);
          if (!existing) {
            return this.#sendError(res, 404, 'NOT_FOUND', 'promo not found', reqId);
          }
          if (method === 'PATCH') {
            const body = await this.#readJsonBody(req);
            const updated = { ...existing, updatedAt: nowIso() };
            if (body.code !== undefined) {
              const code = String(body.code).trim();
              if (!code) return this.#sendError(res, 400, 'INVALID_INPUT', 'promo code cannot be blank', reqId);
              updated.code = code;
            }
            if (body.discountType !== undefined) updated.discountType = body.discountType;
            if (body.discountValue !== undefined) updated.discountValue = body.discountValue;
            if (body.discountLabel !== undefined) {
              const lbl = String(body.discountLabel).trim();
              if (!lbl && updated.discountType === 'rate' && updated.discountValue != null) {
                updated.discountLabel = `${Number((updated.discountValue / 1000).toFixed(3))}折`;
              } else if (!lbl && updated.discountType === 'fixed_amount' && updated.discountValue != null) {
                updated.discountLabel = `立减 $${(updated.discountValue / 100).toFixed(2)}`;
              } else {
                updated.discountLabel = String(body.discountLabel);
              }
            }
            if (body.notes !== undefined) updated.notes = body.notes;
            if (body.expiresAt !== undefined) updated.expiresAt = body.expiresAt;
            if (body.enabled !== undefined) updated.enabled = Boolean(body.enabled);
            this.pg.promos.set(pid, updated);
            return this.#sendJson(res, 200, updated, reqId);
          }
          if (method === 'DELETE') {
            this.pg.promos.delete(pid);
            res.writeHead(204, {
              'x-request-id': reqId,
              'cache-control': 'no-store',
            });
            res.end();
            return;
          }
          return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
        }

        if (path === '/api/v1/settings/smtp') {
          if (method === 'GET') {
            const cfg = await this.#getSmtpConfig();
            if (!cfg) {
              return this.#sendJson(
                res,
                200,
                {
                  enabled: false,
                  host: '',
                  port: 465,
                  usernameHint: '',
                  hasPassword: false,
                  from: '',
                  to: [],
                  useStarttls: false,
                  useTls: true,
                  allowInsecurePlain: false,
                  updatedAt: null,
                },
                reqId,
              );
            }
            return this.#sendJson(
              res,
              200,
              {
                enabled: cfg.enabled,
                host: cfg.host,
                port: cfg.port,
                usernameHint: maskSecret(cfg.username),
                hasPassword: Boolean(cfg.password),
                from: cfg.from || '',
                to: cfg.to,
                useStarttls: cfg.useStarttls ?? false,
                useTls: cfg.useTls ?? cfg.port === 465,
                allowInsecurePlain: Boolean(cfg.allowInsecurePlain),
                updatedAt: this.pg.smtpMeta.updatedAt,
              },
              reqId,
            );
          }

          if (method === 'PUT') {
            const body = await this.#readJsonBody(req);
            const host = validateSmtpHost(body.host);
            const port = Number(body.port);
            if (!Number.isInteger(port) || port < 1 || port > 65535) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'SMTP port must be 1..65535', reqId);
            }
            if (!Array.isArray(body.to) || body.to.length === 0 || body.to.some((e) => !EMAIL_RE.test(String(e)))) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'SMTP recipients must be valid non-empty email list', reqId);
            }
            const username = String(body.username || '').trim();
            const existingCfg = await this.#getSmtpConfig();
            const password = body.password !== undefined && body.password !== null ? String(body.password) : existingCfg?.password || '';
            const useStarttls = body.useStarttls === true;
            const useTls = body.useTls !== undefined ? Boolean(body.useTls) : port === 465 && !useStarttls;
            const from = (body.from ? String(body.from).trim() : '') || username;

            const fullCfg = {
              enabled: body.enabled !== undefined ? Boolean(body.enabled) : true,
              host,
              port,
              username,
              password,
              from,
              to: body.to.map((e) => String(e).trim()),
              useStarttls,
              useTls,
              allowInsecurePlain: Boolean(body.allowInsecurePlain),
            };

            this.pg.smtpEncrypted = encryptEnvelope(this.masterKey, fullCfg);
            this.pg.smtpMeta = {
              configHint: maskSecret(username),
              updatedAt: nowIso(),
            };

            return this.#sendJson(
              res,
              200,
              {
                enabled: fullCfg.enabled,
                host: fullCfg.host,
                port: fullCfg.port,
                usernameHint: this.pg.smtpMeta.configHint,
                hasPassword: Boolean(fullCfg.password),
                from: fullCfg.from,
                to: fullCfg.to,
                useStarttls: fullCfg.useStarttls,
                useTls: fullCfg.useTls,
                allowInsecurePlain: fullCfg.allowInsecurePlain,
                updatedAt: this.pg.smtpMeta.updatedAt,
              },
              reqId,
            );
          }
          return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
        }

        if (path === '/api/v1/settings/smtp/test') {
          if (method !== 'POST') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          const body = await this.#readJsonBody(req);
          const cfg = await this.#getSmtpConfig();
          if (!cfg) {
            return this.#sendError(res, 400, 'INVALID_INPUT', 'SMTP settings not configured', reqId);
          }
          const toList = body.to ? [String(body.to)] : cfg.to;
          const fromAddr = body.overrideFromForTest !== undefined ? body.overrideFromForTest : (cfg.from || cfg.username);
          try {
            await sendSmtpReal({
              host: cfg.host,
              port: this.#resolveSmtpDialPort(cfg),
              username: cfg.username,
              password: cfg.password,
              from: fromAddr,
              to: toList,
              subject: '[vps-stock-monitor] SMTP 测试邮件',
              textBody: '这是一封测试邮件。立即下单: https://cstserver.com/store.php?c=cloud',
              htmlBody: '<p>这是一封测试邮件。</p><p><a href="https://cstserver.com/store.php?c=cloud">立即下单</a></p>',
              useTls: cfg.useTls,
              useStarttls: cfg.useStarttls,
            });
            this.#recordAudit({
              eventType: 'smtp_test',
              channelType: 'smtp',
              actorSub: user.oidcSub,
              recipientSummary: toList.map(maskSecret).join(', '),
              status: 'sent',
              message: 'SMTP test email delivered',
            });
            return this.#sendJson(res, 200, { status: 'sent', recipients: toList.map(maskSecret) }, reqId);
          } catch (err) {
            this.#recordAudit({
              eventType: 'smtp_test',
              channelType: 'smtp',
              actorSub: user.oidcSub,
              recipientSummary: toList.map(maskSecret).join(', '),
              status: 'failed',
              message: String(err.message || err),
              metadata: { smtpCode: err.smtpCode || null },
            });
            return this.#sendError(res, 502, 'UPSTREAM_ERROR', `SMTP delivery failed: ${err.message}`, reqId);
          }
        }

        if (path === '/api/v1/alerts') {
          if (method !== 'GET') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          const limitRaw = url.searchParams.get('limit');
          let limit = 50;
          if (limitRaw !== null) {
            limit = Number(limitRaw);
            if (!Number.isInteger(limit) || limit < 1 || limit > 500) {
              return this.#sendError(res, 400, 'INVALID_INPUT', 'limit must be an integer between 1 and 500', reqId);
            }
          }
          return this.#sendJson(res, 200, this.pg.auditLogs.slice(0, limit), reqId);
        }

        if (path === '/api/v1/events/stream') {
          if (method !== 'GET') return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
          res.writeHead(200, {
            'content-type': 'text/event-stream; charset=utf-8',
            'cache-control': 'no-cache',
            connection: 'keep-alive',
            'x-request-id': reqId,
          });
          res.write(`event: heartbeat\ndata: ${JSON.stringify({ kind: 'heartbeat', connectedAt: nowIso() })}\n\n`);
          this.sseClients.add(res);
          req.on('close', () => {
            this.sseClients.delete(res);
          });
          return;
        }

        return this.#sendError(res, 404, 'NOT_FOUND', `unknown API endpoint ${path}`, reqId);
      }

      // 4. Static assets & SPA fallback (never shadows /api/v1/* or /health)
      if (path === '/assets/index-vsm.js') {
        res.writeHead(200, { 'content-type': 'application/javascript; charset=utf-8', 'x-request-id': reqId });
        res.end('console.log("vps-stock-monitor SPA");');
        return;
      }
      if (path === '/assets/index-vsm.css') {
        res.writeHead(200, { 'content-type': 'text/css; charset=utf-8', 'x-request-id': reqId });
        res.end('body { margin: 0; font-family: sans-serif; }');
        return;
      }
      if (path.startsWith('/assets/')) {
        return this.#sendError(res, 404, 'NOT_FOUND', 'asset not found', reqId);
      }

      if (method === 'GET') {
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'x-request-id': reqId });
        res.end(`<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <title>VPS Stock Monitor</title>
  <link rel="stylesheet" href="/assets/index-vsm.css" />
</head>
<body>
  <div id="root"></div>
  <script type="module" src="/assets/index-vsm.js"></script>
</body>
</html>`);
        return;
      }

      return this.#sendError(res, 405, 'INVALID_INPUT', 'method not allowed', reqId);
    } catch (err) {
      const status = err.status || 500;
      const code = err.code || (status === 422 ? 'SSRF_BLOCKED' : 'INTERNAL_ERROR');
      return this.#sendError(res, status, code, err.message || 'internal error', reqId);
    }
  }
}

export function getMockPortsFromEnv() {
  return {
    cst: {
      port: Number(process.env.VSM_MOCK_CST_PORT || 0),
      h2cPort: Number(process.env.VSM_MOCK_CST_H2C_PORT || 0),
    },
    oidc: {
      port: Number(process.env.VSM_MOCK_OIDC_PORT || 0),
    },
    smtp: {
      plainPort: Number(process.env.VSM_MOCK_SMTP_PLAIN_PORT || 0),
      tlsPort: Number(process.env.VSM_MOCK_SMTP_TLS_PORT || 0),
      controlPort: Number(process.env.VSM_MOCK_SMTP_CONTROL_PORT || 0),
    },
  };
}

async function getLiveSharedMocks() {
  const cstUrl = process.env.VSM_MOCK_CST_URL ? process.env.VSM_MOCK_CST_URL.trim() : '';
  const oidcUrl = process.env.VSM_MOCK_OIDC_URL ? process.env.VSM_MOCK_OIDC_URL.trim() : '';
  const smtpControlUrl = process.env.VSM_MOCK_SMTP_CONTROL_URL ? process.env.VSM_MOCK_SMTP_CONTROL_URL.trim() : '';

  if (cstUrl && oidcUrl && smtpControlUrl) {
    const remote = await connectRemoteMockSuite({ cstUrl, oidcUrl, smtpControlUrl });
    await remote.resetAll();
    return remote;
  }

  if (!globalThis.__vsmLiveMockSuite) {
    const ports = getMockPortsFromEnv();
    const suite = await createMockSuite(ports);
    // Unref singleton listeners so standalone node --test invocations exit cleanly
    suite.cstServer.h1Server?.unref?.();
    suite.cstServer.h2Server?.unref?.();
    suite.oidcProvider.server?.unref?.();
    suite.smtpSink.plainServer?.unref?.();
    suite.smtpSink.tlsServer?.unref?.();
    suite.smtpSink.controlServer?.unref?.();
    globalThis.__vsmLiveMockSuite = suite;
  } else {
    globalThis.__vsmLiveMockSuite.resetAll();
  }
  return globalThis.__vsmLiveMockSuite;
}

/**
 * Unified Dual-Mode Test Context:
 * - If VSM_BASE_URL is set, drives the live server opaque-box over HTTP/SSE while reusing
 *   either external shared mocks (VSM_MOCK_*_URL / --serve-mocks) or a per-process singleton
 *   mock suite (honoring VSM_MOCK_*_PORT).
 * - Otherwise, starts the self-contained Reference Contract Server wired to 3 fresh local mocks.
 */
export async function createTestContext(options = {}) {
  const liveUrl = process.env.VSM_BASE_URL ? process.env.VSM_BASE_URL.trim() : '';
  const isLive = Boolean(liveUrl);

  const mocks = isLive ? await getLiveSharedMocks() : await createMockSuite(options.mocks);

  let contractServer = null;
  let baseUrl = liveUrl;

  if (!isLive) {
    contractServer = new ContractServer({
      cstServer: mocks.cstServer,
      oidcProvider: mocks.oidcProvider,
      smtpSink: mocks.smtpSink,
      ...options.contract,
    });
    await contractServer.start();
    baseUrl = contractServer.baseUrl;
  }

  const adminToken = await mocks.oidcProvider.mintJwt({
    sub: 'admin-sub-1',
    email: 'admin@example.test',
    groups: ['authentik Admins'],
    is_superuser: false,
  });

  const client = new ApiClient({ baseUrl, token: adminToken });

  return {
    isLive,
    baseUrl,
    mocks,
    contractServer,
    client,
    adminToken,
    async mintAdminJwt(overrides = {}) {
      return mocks.oidcProvider.mintJwt({
        sub: 'admin-sub-1',
        email: 'admin@example.test',
        groups: ['authentik Admins'],
        ...overrides,
      });
    },
    async mintNonAdminJwt(overrides = {}) {
      return mocks.oidcProvider.mintJwt({
        sub: 'viewer-sub-99',
        email: 'viewer@example.test',
        groups: ['viewer'],
        is_superuser: false,
        ...overrides,
      });
    },
    async close() {
      if (contractServer) await contractServer.stop();
      if (!isLive) {
        await mocks.close();
      }
    },
  };
}
