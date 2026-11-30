import crypto from 'node:crypto';
import http from 'node:http';
import http2 from 'node:http2';
import net from 'node:net';
import { Duplex } from 'node:stream';
import tls from 'node:tls';
import zlib from 'node:zlib';

import { generateSelfSignedCert } from './x509.mjs';

const SEEDED_GROUPS = [
  {
    externalGid: '25',
    name: 'LAX CN2 GIA',
    iconUrl: '/images/lax-cn2.png',
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: ['cn2_gia'],
  },
  {
    externalGid: '19',
    name: 'HK CN2',
    iconUrl: '/images/hk-cn2.png',
    regionCode: 'hk-hkg',
    chinaOptimized: true,
    routeTypes: ['china_premium_cn2'],
  },
  {
    externalGid: '26',
    name: 'JP Softbank/IIJ',
    iconUrl: '/images/jp-sb.png',
    regionCode: 'jp-tyo',
    chinaOptimized: true,
    routeTypes: ['softbank', 'iij'],
  },
  {
    externalGid: '33',
    name: 'LACN2 EPYC',
    iconUrl: '/images/lacn2-epyc.png',
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: ['cn2_gia'],
  },
  {
    externalGid: '13',
    name: 'HK KVM Cloud',
    iconUrl: '/images/hk-kvm.png',
    regionCode: 'hk-hkg',
    chinaOptimized: false,
    routeTypes: ['bgp_direct'],
  },
  {
    externalGid: '30',
    name: 'US CMIN2/AS9929',
    iconUrl: '/images/us-cmin2.png',
    regionCode: 'us-lax',
    chinaOptimized: true,
    routeTypes: ['cmin2', 'as9929'],
  },
  {
    externalGid: '14',
    name: 'Standard Cloud',
    iconUrl: '/images/std-cloud.png',
    regionCode: 'global',
    chinaOptimized: false,
    routeTypes: ['standard'],
  },
];

// 29 plans total: 5 OutOfStock (356, 292, 291, 309, 154) + 24 InStock (aligned with seed.rs)
const BASELINE_PLANS_BY_GID = {
  '33': [
    {
      pid: '356',
      name: 'CVM EPYC LACN2 X2',
      availabilityChild: '缺货',
      specs: ['2 Cpu', '2GB DDR4 RAM', '50GB SSD', '1024GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$7.98 USD',
      billingCycle: 'monthly',
      stockStatus: 'out_of_stock',
    },
    {
      pid: '357',
      name: 'CVM EPYC LACN2 X4',
      specs: ['2 Cpu', '4GB DDR4 RAM', '70GB SSD', '1536GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$15.96 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '358',
      name: 'CVM EPYC LACN2 X8',
      specs: ['4 Cpu', '8GB DDR4 RAM', '90GB SSD', '2048GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$29.98 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
  ],
  '25': [
    {
      pid: '292',
      name: 'CVM EX LAX1',
      availabilityChild: 'Out of Stock',
      specs: ['1 Cpu', '1GB DDR4 RAM', '30GB SSD', '500GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$12.90 USD',
      billingCycle: 'monthly',
      stockStatus: 'out_of_stock',
    },
    {
      pid: '276',
      name: 'CVM EX LAX2',
      specs: ['2 Cpu', '2GB DDR4 RAM', '50GB SSD', '1024GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$24.90 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '277',
      name: 'CVM EX LAX4',
      specs: ['2 Cpu', '4GB DDR4 RAM', '70GB SSD', '1536GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$48.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '278',
      name: 'CVM EX LAX8',
      specs: ['4 Cpu', '8GB DDR4 RAM', '90GB SSD', '2048GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$88.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
  ],
  '19': [
    {
      pid: '223',
      name: 'CVM EX HKX2',
      specs: ['2 Cpu', '2GB DDR4 RAM', '50GB SSD', '1024GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$28.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '291',
      name: 'CVM EX HKX1',
      availabilityChild: '缺货',
      specs: ['1 Cpu', '1GB DDR4 RAM', '30GB SSD', '500GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$14.50 USD',
      billingCycle: 'monthly',
      stockStatus: 'out_of_stock',
    },
    {
      pid: '224',
      name: 'CVM EX HKX4',
      specs: ['2 Cpu', '4GB DDR4 RAM', '70GB SSD', '2048GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$52.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '225',
      name: 'CVM EX HKX8',
      specs: ['4 Cpu', '8GB DDR4 RAM', '90GB SSD', '3072GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$96.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
  ],
  '26': [
    {
      pid: '309',
      name: 'CVM EX JPX1',
      availabilityChild: '缺货',
      specs: ['1 Cpu', '1GB DDR4 RAM', '30GB SSD', '500GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$11.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'out_of_stock',
    },
    {
      pid: '310',
      name: 'CVM EX JPX2',
      specs: ['2 Cpu', '2GB DDR4 RAM', '50GB SSD', '1024GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$21.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '311',
      name: 'CVM EX JPX4',
      specs: ['2 Cpu', '4GB DDR4 RAM', '70GB SSD', '2048GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$41.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '312',
      name: 'CVM EX JPX8',
      specs: ['4 Cpu', '8GB DDR4 RAM', '90GB SSD', '3072GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$79.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
  ],
  '13': [
    {
      pid: '154',
      name: '1H HK KVM CLOUD',
      availabilityChild: '缺货',
      specs: ['1 Cpu', '1GB DDR4 RAM', '40G+10GB SSD', '5M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$5.50 USD',
      billingCycle: 'monthly',
      stockStatus: 'out_of_stock',
    },
    {
      pid: '155',
      name: '2H HK KVM CLOUD',
      specs: ['2 Cpu', '2GB DDR4 RAM', '40G+20GB SSD', '10M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$9.50 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '156',
      name: '4H HK KVM CLOUD',
      specs: ['4 Cpu', '4GB DDR4 RAM', '40G+40GB SSD', '15M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$18.50 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '157',
      name: '6H HK KVM CLOUD',
      specs: ['6 Cpu', '6GB DDR4 RAM', '40G+60GB SSD', '20M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$27.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '158',
      name: '8H HK KVM CLOUD',
      specs: ['8 Cpu', '8GB DDR4 RAM', '40G+80GB SSD', '25M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$35.00 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
  ],
  '30': [
    {
      pid: '336',
      name: 'CVM EX DEX1',
      specs: ['1 Cpu', '1GB DDR4 RAM', '30GB SSD', '500GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$8.99 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '337',
      name: 'CVM EX DEX2',
      specs: ['2 Cpu', '2GB DDR4 RAM', '50GB SSD', '1024GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$16.99 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '338',
      name: 'CVM EX DEX4',
      specs: ['2 Cpu', '4GB DDR4 RAM', '70GB SSD', '1536GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$32.99 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '339',
      name: 'CVM EX DEX8',
      specs: ['4 Cpu', '8GB DDR4 RAM', '90GB SSD', '2048GB Traffic', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$64.99 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
  ],
  '14': [
    {
      pid: '159',
      name: '1H US KVM CLOUD',
      specs: ['２核 ４Ｇ', '40G+10GB SSD', '10M / Unlimited'],
      priceDisplay: '＄９．９９ USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '160',
      name: '2H US KVM CLOUD',
      specs: ['2 Cpu', '2GB DDR4 RAM', '40G+20GB SSD', '20M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$14.99 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '161',
      name: '4H US KVM CLOUD',
      specs: ['4 Cpu', '4GB DDR4 RAM', '40G+40GB SSD', '30M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$19.99 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '162',
      name: '6H US KVM CLOUD',
      specs: ['6 Cpu', '6GB DDR4 RAM', '40G+60GB SSD', '40M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$29.99 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
    {
      pid: '163',
      name: '8H US KVM CLOUD',
      specs: ['8 Cpu', '8GB DDR4 RAM', '40G+80GB SSD', '50M / Unlimited', '1 IPs', '10Gbps DDoS Protection'],
      priceDisplay: '$39.99 USD',
      billingCycle: 'monthly',
      stockStatus: 'in_stock',
    },
  ],
};

function escapeHtml(s) {
  return String(s)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function renderProductsFragment(plans) {
  const cards = plans.map((plan) => {
    const availHtml = plan.availabilityChild
      ? `<span class="availability">${escapeHtml(plan.availabilityChild)}</span>`
      : '';
    const specsHtml = plan.specs
      .map(
        (sp) =>
          `<div class="element-container"><div class="cpu-benchmark element"><strong>${escapeHtml(sp)}</strong></div></div>`,
      )
      .join('');
    const btnHtml =
      plan.stockStatus === 'out_of_stock'
        ? '<a class="btn btn-disabled" href="#">Out of Stock</a>'
        : `<a class="btn btn-success" href="cart.php?a=add&pid=${encodeURIComponent(plan.pid)}">Order Now</a>`;

    return `<li class="server-card" id="product-${escapeHtml(plan.pid)}" data-pid="${escapeHtml(plan.pid)}">
  <div class="product">
    <div class="cpu">${escapeHtml(plan.name)}${availHtml}</div>
  </div>
  <div class="specs">${specsHtml}</div>
  <div class="price-container">
    <div class="price"><span><b>${escapeHtml(plan.priceDisplay)}</b></span><small class="cycle">${escapeHtml(plan.billingCycle || 'monthly')}</small></div>
    ${btnHtml}
  </div>
</li>`;
  });

  return `<ul class="server-list">\n${cards.join('\n')}\n</ul>`;
}

export class MockCstServerOrigin {
  constructor({ strictHeaders = true, port = 0, h2cPort = 0 } = {}) {
    this.strictHeaders = strictHeaders;
    this.listenPort = Number(port) || 0;
    this.listenH2cPort = Number(h2cPort) || 0;
    this.groups = structuredClone(SEEDED_GROUPS);
    this.plansByGid = structuredClone(BASELINE_PLANS_BY_GID);
    this.modes = new Map();
    this.requestLog = [];
    this.h1Server = null;
    this.h2Server = null;
    this.port = 0;
    this.h2cPort = 0;
  }

  async start() {
    const handler = (req, res) => {
      void this.#handleRequest(req, res);
    };
    this.h1Server = http.createServer(handler);
    this.h2Server = http2.createServer(handler);

    await Promise.all([
      new Promise((resolve) => this.h1Server.listen(this.listenPort, '127.0.0.1', resolve)),
      new Promise((resolve) => this.h2Server.listen(this.listenH2cPort, '127.0.0.1', resolve)),
    ]);

    this.port = this.h1Server.address().port;
    this.h2cPort = this.h2Server.address().port;
    return this;
  }

  get baseUrl() {
    return `http://127.0.0.1:${this.port}`;
  }

  get h2cUrl() {
    return `http://127.0.0.1:${this.h2cPort}`;
  }

  async stop() {
    this.h1Server?.closeAllConnections?.();
    this.h2Server?.closeAllConnections?.();
    await Promise.all([
      this.h1Server ? new Promise((resolve) => this.h1Server.close(() => resolve())) : Promise.resolve(),
      this.h2Server ? new Promise((resolve) => this.h2Server.close(() => resolve())) : Promise.resolve(),
    ]);
  }

  addDiscoveredGroup(group, plans = []) {
    const gid = String(group.externalGid);
    if (!this.groups.some((g) => g.externalGid === gid)) {
      this.groups.push({
        externalGid: gid,
        name: group.name || `Group ${gid}`,
        iconUrl: group.iconUrl || `/images/group-${gid}.png`,
        regionCode: group.regionCode || 'sg-sin',
        chinaOptimized: Boolean(group.chinaOptimized),
        routeTypes: group.routeTypes || ['bgp_direct'],
      });
    }
    this.plansByGid[gid] =
      plans.length > 0
        ? plans
        : [
            {
              pid: `${gid}0`,
              name: `${group.name || `Group ${gid}`} S1`,
              specs: ['2 vCPU', '2 GB RAM', '40 GB NVMe'],
              priceDisplay: '$6.99 USD',
              billingCycle: 'monthly',
              stockStatus: 'in_stock',
            },
          ];
  }

  resetDiscovery() {
    this.groups = structuredClone(SEEDED_GROUPS);
    this.plansByGid = structuredClone(BASELINE_PLANS_BY_GID);
  }

  setMode(gid, mode, opts = {}) {
    this.modes.set(String(gid), { mode, opts: { ...opts } });
  }

  resetAllModes() {
    this.modes.clear();
  }

  clearRequestLog() {
    this.requestLog = [];
  }

  getRequestLog() {
    return this.requestLog;
  }

  async #handleRequest(req, res) {
    const url = new URL(req.url || '/', 'http://127.0.0.1');
    const chunks = [];
    for await (const chunk of req) {
      chunks.push(chunk);
    }
    const rawBody = Buffer.concat(chunks).toString('utf8');

    if (url.pathname.startsWith('/__control/')) {
      const jsonBody = rawBody.trim() ? JSON.parse(rawBody) : {};
      const sendJson = (status, payload) => {
        res.writeHead(status, { 'content-type': 'application/json' });
        res.end(JSON.stringify(payload));
      };
      if (req.method === 'POST' && url.pathname === '/__control/mode') {
        this.setMode(jsonBody.gid, jsonBody.mode, jsonBody.opts || {});
        return sendJson(200, { ok: true });
      }
      if (req.method === 'POST' && url.pathname === '/__control/reset-modes') {
        this.resetAllModes();
        return sendJson(200, { ok: true });
      }
      if (req.method === 'POST' && url.pathname === '/__control/add-group') {
        this.addDiscoveredGroup(jsonBody.group, jsonBody.plans || []);
        return sendJson(200, { ok: true });
      }
      if (req.method === 'POST' && url.pathname === '/__control/reset-discovery') {
        this.resetDiscovery();
        return sendJson(200, { ok: true });
      }
      if (req.method === 'GET' && url.pathname === '/__control/request-log') {
        return sendJson(200, { requestLog: this.getRequestLog() });
      }
      if (req.method === 'POST' && url.pathname === '/__control/clear-request-log') {
        this.clearRequestLog();
        return sendJson(200, { ok: true });
      }
      return sendJson(404, { error: 'unknown control endpoint' });
    }

    if (req.method === 'GET' && url.pathname === '/store.php' && url.searchParams.get('c') === 'cloud') {
      this.requestLog.push({
        method: req.method,
        path: `${url.pathname}${url.search}`,
        headers: { ...req.headers },
        body: rawBody,
        gid: null,
        httpVersion: req.httpVersion,
        timestamp: Date.now(),
      });

      const anchors = this.groups
        .map(
          (g) =>
            `<a class="product-group" href="javascript:void(0)" onclick="getProducts(${escapeHtml(g.externalGid)})"><div class="left"><img src="${escapeHtml(g.iconUrl)}" alt="${escapeHtml(g.name)}"></div><div class="right"><span>${escapeHtml(g.name)}</span></div></a>`,
        )
        .join('\n');

      const html = `<!DOCTYPE html>
<html>
<head><title>CSTServer Cloud Store</title></head>
<body>
<script>var csrfToken = "${crypto.randomUUID()}";</script>
<!-- ts=${process.hrtime.bigint()} -->
<div class="product-groups">
${anchors}
</div>
</body>
</html>`;

      res.writeHead(200, {
        'content-type': 'text/html; charset=utf-8',
        'cache-control': 'no-store',
      });
      res.end(html);
      return;
    }

    if (req.method === 'POST' && url.pathname === '/store.php' && url.searchParams.get('action') === 'products') {
      const form = new URLSearchParams(rawBody);
      const gid = form.get('gid') || '';
      const xrw = req.headers['x-requested-with'];
      const acceptEncoding = String(req.headers['accept-encoding'] || '').toLowerCase();

      this.requestLog.push({
        method: req.method,
        path: `${url.pathname}${url.search}`,
        headers: { ...req.headers },
        body: rawBody,
        gid,
        httpVersion: req.httpVersion,
        timestamp: Date.now(),
      });

      if (this.strictHeaders) {
        if (!gid) {
          res.writeHead(400, { 'content-type': 'text/plain; charset=utf-8' });
          res.end('missing gid');
          return;
        }
        if (String(xrw || '').toLowerCase() !== 'xmlhttprequest') {
          res.writeHead(400, { 'content-type': 'text/plain; charset=utf-8' });
          res.end('missing X-Requested-With: XMLHttpRequest');
          return;
        }
        if (!acceptEncoding.includes('br') && !acceptEncoding.includes('gzip')) {
          res.writeHead(400, { 'content-type': 'text/plain; charset=utf-8' });
          res.end('missing Accept-Encoding: br, gzip');
          return;
        }
      }

      const modeEntry = this.modes.get(gid) || { mode: 'baseline', opts: {} };
      const { mode, opts } = modeEntry;

      if (mode === 'slow_response') {
        const delayMs = Number(opts.delayMs ?? 5000);
        await new Promise((resolve) => setTimeout(resolve, delayMs));
      }

      if (mode === 'http_error') {
        const status = Number(opts.status ?? 503);
        if (typeof opts.remainingFailures === 'number') {
          if (opts.remainingFailures > 0) {
            opts.remainingFailures -= 1;
            if (opts.remainingFailures === 0) {
              this.modes.set(gid, { mode: 'baseline', opts: {} });
            }
            res.writeHead(status, { 'content-type': 'text/plain; charset=utf-8' });
            res.end(`upstream error ${status}`);
            return;
          }
        } else {
          res.writeHead(status, { 'content-type': 'text/plain; charset=utf-8' });
          res.end(`upstream error ${status}`);
          return;
        }
      }

      let bodyText = '';
      if (mode === 'doctype_anomaly') {
        bodyText = '<!DOCTYPE html><html><head><title>Login</title></head><body>Session expired</body></html>';
      } else if (mode === 'empty_body') {
        bodyText = '';
      } else {
        const basePlans = structuredClone(this.plansByGid[gid] || []);
        for (const plan of basePlans) {
          if (mode === 'restock_pid_356' && plan.pid === '356') {
            plan.stockStatus = 'in_stock';
            delete plan.availabilityChild;
          } else if (mode === 'oos_pid_356' && plan.pid === '356') {
            plan.stockStatus = 'out_of_stock';
            plan.availabilityChild = '缺货';
          } else if (mode === 'price_override') {
            const override = opts.overrides?.[plan.pid] || (opts.pid === plan.pid ? opts : null);
            if (override) {
              if (override.priceDisplay !== undefined) plan.priceDisplay = override.priceDisplay;
              if (override.stockStatus !== undefined) {
                plan.stockStatus = override.stockStatus;
                if (override.stockStatus === 'in_stock' && override.availabilityChild === undefined) {
                  delete plan.availabilityChild;
                } else if (override.stockStatus === 'out_of_stock' && override.availabilityChild === undefined) {
                  plan.availabilityChild = '缺货';
                }
              }
              if (override.availabilityChild !== undefined) {
                plan.availabilityChild = override.availabilityChild;
              }
              if (override.specs !== undefined) plan.specs = override.specs;
            }
          }
        }
        bodyText = renderProductsFragment(basePlans);
      }

      const rawUtf8 = Buffer.from(bodyText, 'utf8');
      if (acceptEncoding.includes('br')) {
        const compressed = zlib.brotliCompressSync(rawUtf8);
        res.writeHead(200, {
          'content-type': 'text/html; charset=utf-8',
          'content-encoding': 'br',
          vary: 'Accept-Encoding',
        });
        res.end(compressed);
        return;
      }
      if (acceptEncoding.includes('gzip')) {
        const compressed = zlib.gzipSync(rawUtf8);
        res.writeHead(200, {
          'content-type': 'text/html; charset=utf-8',
          'content-encoding': 'gzip',
          vary: 'Accept-Encoding',
        });
        res.end(compressed);
        return;
      }

      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      res.end(rawUtf8);
      return;
    }

    res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('not found');
  }
}

function base64UrlEncode(input) {
  const buf = Buffer.isBuffer(input) ? input : Buffer.from(input, 'utf8');
  return buf.toString('base64').replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');
}

export class MockOidcProvider {
  constructor({ port = 0 } = {}) {
    this.listenPort = Number(port) || 0;
    this.primaryKey = this.#makeKey('kid-primary');
    this.rotatedKey = this.#makeKey('kid-rotated');
    this.rogueKey = this.#makeKey('kid-rogue');
    this.activeKeys = [this.primaryKey];
    this.jwksFetchCount = 0;
    this.discoveryFetchCount = 0;
    this.server = null;
    this.port = 0;
  }

  #makeKey(kid) {
    const { publicKey, privateKey } = crypto.generateKeyPairSync('rsa', { modulusLength: 2048 });
    const jwk = publicKey.export({ format: 'jwk' });
    return {
      kid,
      publicKey,
      privateKey,
      jwk: {
        ...jwk,
        use: 'sig',
        alg: 'RS256',
        kid,
      },
    };
  }

  async start() {
    this.server = http.createServer(async (req, res) => {
      const url = new URL(req.url || '/', 'http://127.0.0.1');
      if (url.pathname.startsWith('/__control/')) {
        const chunks = [];
        for await (const c of req) chunks.push(c);
        const raw = Buffer.concat(chunks).toString('utf8');
        const body = raw.trim() ? JSON.parse(raw) : {};
        const sendJson = (status, payload) => {
          res.writeHead(status, { 'content-type': 'application/json' });
          res.end(JSON.stringify(payload));
        };
        if (req.method === 'POST' && url.pathname === '/__control/mint') {
          return sendJson(200, { token: this.mintJwt(body) });
        }
        if (req.method === 'GET' && url.pathname === '/__control/mint-jwe') {
          return sendJson(200, { token: this.mintJwe() });
        }
        if (req.method === 'POST' && url.pathname === '/__control/rotate-key') {
          this.rotateKey(body);
          return sendJson(200, { ok: true });
        }
        if (req.method === 'POST' && url.pathname === '/__control/reset-keys') {
          this.resetKeys();
          return sendJson(200, { ok: true });
        }
        if (req.method === 'POST' && url.pathname === '/__control/reset-counters') {
          this.resetCounters();
          return sendJson(200, { ok: true });
        }
        if (req.method === 'GET' && url.pathname === '/__control/stats') {
          return sendJson(200, this.getStats());
        }
        return sendJson(404, { error: 'unknown control endpoint' });
      }

      if (
        req.method === 'GET' &&
        (url.pathname === '/.well-known/openid-configuration' ||
          url.pathname === '/issuer/.well-known/openid-configuration')
      ) {
        this.discoveryFetchCount += 1;
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(
          JSON.stringify({
            issuer: this.issuerUrl,
            authorization_endpoint: `${this.baseUrl}/issuer/authorize`,
            token_endpoint: `${this.baseUrl}/issuer/token`,
            jwks_uri: `${this.baseUrl}/jwks.json`,
          }),
        );
        return;
      }

      if (req.method === 'GET' && url.pathname === '/jwks.json') {
        this.jwksFetchCount += 1;
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ keys: this.activeKeys.map((k) => k.jwk) }));
        return;
      }

      res.writeHead(404, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ error: 'not_found' }));
    });

    await new Promise((resolve) => this.server.listen(this.listenPort, '127.0.0.1', resolve));
    this.port = this.server.address().port;
    return this;
  }

  async stop() {
    this.server?.closeAllConnections?.();
    if (this.server) {
      await new Promise((resolve) => this.server.close(() => resolve()));
    }
  }

  get baseUrl() {
    return `http://127.0.0.1:${this.port}`;
  }

  get issuerUrl() {
    return `${this.baseUrl}/issuer`;
  }

  getStats() {
    return {
      jwksFetchCount: this.jwksFetchCount,
      discoveryFetchCount: this.discoveryFetchCount,
      issuerUrl: this.issuerUrl,
    };
  }

  rotateKey({ keepPrimary = false } = {}) {
    this.activeKeys = keepPrimary ? [this.primaryKey, this.rotatedKey] : [this.rotatedKey];
  }

  resetKeys() {
    this.activeKeys = [this.primaryKey];
  }

  resetCounters() {
    this.jwksFetchCount = 0;
    this.discoveryFetchCount = 0;
  }

  mintJwt({
    sub = 'admin-sub-1',
    email = 'admin@example.test',
    name = 'Test Admin',
    groups = ['authentik Admins'],
    is_superuser = false,
    aud = 'vsm-e2e-client',
    iss = this.issuerUrl,
    expOffsetSecs = 300,
    nbfOffsetSecs = -10,
    alg = 'RS256',
    kid = 'kid-primary',
    useRogueKey = false,
  } = {}) {
    const now = Math.floor(Date.now() / 1000);
    const header = { typ: 'JWT', alg };
    if (kid) header.kid = kid;

    const payload = {
      iss,
      sub,
      aud,
      iat: now,
      nbf: now + nbfOffsetSecs,
      exp: now + expOffsetSecs,
      email,
      name,
      groups,
      is_superuser,
    };

    const signingInput = `${base64UrlEncode(JSON.stringify(header))}.${base64UrlEncode(JSON.stringify(payload))}`;

    if (alg === 'none') {
      return `${signingInput}.`;
    }
    if (alg === 'HS256') {
      const mac = crypto.createHmac('sha256', 'test-hs256-secret-key').update(signingInput).digest();
      return `${signingInput}.${base64UrlEncode(mac)}`;
    }

    let keyEntry = this.primaryKey;
    if (useRogueKey) {
      keyEntry = this.rogueKey;
    } else if (kid === 'kid-rotated') {
      keyEntry = this.rotatedKey;
    }

    const signer = crypto.createSign('RSA-SHA256');
    signer.update(signingInput);
    const sig = signer.sign(keyEntry.privateKey);
    return `${signingInput}.${base64UrlEncode(sig)}`;
  }

  mintJwe() {
    const header = base64UrlEncode(JSON.stringify({ alg: 'RSA-OAEP-256', enc: 'A256GCM' }));
    return `${header}.ZmFrZV9rZXk.ZmFrZV9pdg.ZmFrZV9jdA.ZmFrZV90YWc`;
  }
}

function extractAngleAddress(raw) {
  const match = /<([^>]*)>/.exec(raw);
  return (match ? match[1] : raw).trim().toLowerCase();
}

function decodeQuotedPrintable(input) {
  const unfolded = String(input || '').replace(/=\n/g, '');
  const bytes = [];
  for (let i = 0; i < unfolded.length; i++) {
    if (unfolded[i] === '=' && i + 2 < unfolded.length && /^[0-9A-Fa-f]{2}$/.test(unfolded.slice(i + 1, i + 3))) {
      bytes.push(Number.parseInt(unfolded.slice(i + 1, i + 3), 16));
      i += 2;
    } else {
      bytes.push(unfolded.charCodeAt(i) & 0xff);
    }
  }
  return Buffer.from(bytes).toString('utf8');
}

function decodeMimePartBody(rawHeadersLower, rawBody) {
  const cteMatch = /content-transfer-encoding:\s*([^\s;]+)/i.exec(rawHeadersLower);
  const cte = cteMatch ? cteMatch[1].toLowerCase() : '';
  if (cte === 'base64') {
    return Buffer.from(rawBody.replace(/\s+/g, ''), 'base64').toString('utf8');
  }
  if (cte === 'quoted-printable') {
    return decodeQuotedPrintable(rawBody);
  }
  return rawBody;
}

function decodeHtmlEntitiesMinimal(s) {
  return String(s)
    .replaceAll('&amp;', '&')
    .replaceAll('&lt;', '<')
    .replaceAll('&gt;', '>')
    .replaceAll('&quot;', '"')
    .replaceAll('&#39;', "'");
}

function decodeMimeEmail(rawData) {
  const normalized = rawData.replaceAll('\r\n', '\n');
  const headerSplit = normalized.indexOf('\n\n');
  const rawHeaders = headerSplit >= 0 ? normalized.slice(0, headerSplit) : normalized;
  const rawBody = headerSplit >= 0 ? normalized.slice(headerSplit + 2) : '';

  const unfoldedHeaders = rawHeaders.replace(/\n[ \t]+/g, ' ');
  const headers = {};
  for (const line of unfoldedHeaders.split('\n')) {
    const idx = line.indexOf(':');
    if (idx > 0) {
      headers[line.slice(0, idx).trim().toLowerCase()] = line.slice(idx + 1).trim();
    }
  }

  const contentType = headers['content-type'] || '';
  const boundaryMatch = /boundary="?([^";\s]+)"?/i.exec(contentType);
  let textBody = '';
  let htmlBody = '';

  if (boundaryMatch) {
    const boundary = boundaryMatch[1];
    const parts = rawBody.split(`--${boundary}`);
    for (const part of parts) {
      const trimmed = part.trim();
      if (!trimmed || trimmed === '--') continue;
      const pSplit = part.indexOf('\n\n');
      if (pSplit < 0) continue;
      const pHeaders = part.slice(0, pSplit).toLowerCase();
      const pBodyRaw = part.slice(pSplit + 2).replace(/\n$/, '');
      const pBody = decodeMimePartBody(pHeaders, pBodyRaw);
      if (pHeaders.includes('text/plain')) {
        textBody = pBody;
      } else if (pHeaders.includes('text/html')) {
        htmlBody = pBody;
      }
    }
  } else if (contentType.toLowerCase().includes('text/html')) {
    htmlBody = decodeMimePartBody(rawHeaders.toLowerCase(), rawBody);
  } else {
    textBody = decodeMimePartBody(rawHeaders.toLowerCase(), rawBody);
  }

  const combined = `${textBody}\n${htmlBody}`;
  const ctaUrls = [];
  for (const match of htmlBody.matchAll(/href=["']([^"']+)["'][^>]*>[^<]*立即下单/gi)) {
    ctaUrls.push(decodeHtmlEntitiesMinimal(match[1]));
  }
  for (const match of textBody.matchAll(/立即下单[^\n]*?(https?:\/\/[^\s]+)/gi)) {
    ctaUrls.push(match[1]);
  }

  const promoCodes = [];
  for (const match of combined.matchAll(/(?:优惠码|Promo(?:\s*Code)?)[:：\s]+([A-Z0-9_-]{4,})/gi)) {
    promoCodes.push(match[1]);
  }

  return {
    headers,
    subject: headers.subject || '',
    from: headers.from || '',
    to: headers.to || '',
    textBody,
    htmlBody,
    ctaUrls: [...new Set(ctaUrls)],
    promoCodes: [...new Set(promoCodes)],
    raw: normalized,
  };
}

export class MockSmtpSink {
  constructor({
    strictMailFromMatchAuth = true,
    plainPort = 0,
    tlsPort = 0,
    controlPort = 0,
    withControlServer = false,
  } = {}) {
    this.strictMailFromMatchAuth = strictMailFromMatchAuth;
    this.listenPlainPort = Number(plainPort) || 0;
    this.listenTlsPort = Number(tlsPort) || 0;
    this.listenControlPort = Number(controlPort) || 0;
    this.withControlServer = Boolean(withControlServer) || this.listenControlPort > 0;
    this.certBundle = generateSelfSignedCert({ commonName: '127.0.0.1' });
    this.plainServer = null;
    this.tlsServer = null;
    this.controlServer = null;
    this.activeSockets = new Set();
    this.plainPort = 0;
    this.tlsPort = 0;
    this.controlPort = 0;
    this.messages = [];
    this.errors = [];
    this.tlsClientHelloCount = 0;
    this.plaintextBeforeTlsCount = 0;
    this.starttlsUpgradeCount = 0;
  }

  get controlUrl() {
    return this.controlPort ? `http://127.0.0.1:${this.controlPort}` : null;
  }

  async start() {
    this.plainServer = net.createServer((socket) => {
      this.#attachSmtpSession(socket, { implicitTls: false, usedTls: false });
    });

    this.tlsServer = net.createServer((socket) => {
      this.activeSockets.add(socket);
      socket.once('close', () => this.activeSockets.delete(socket));
      socket.once('data', (firstChunk) => {
        if (firstChunk.length >= 2 && firstChunk[0] === 0x16 && firstChunk[1] === 0x03) {
          this.tlsClientHelloCount += 1;
          let pushedInitial = false;
          const bridge = new Duplex({
            read() {
              if (!pushedInitial) {
                pushedInitial = true;
                this.push(firstChunk);
              }
            },
            write(chunk, enc, cb) {
              socket.write(chunk, enc, cb);
            },
            final(cb) {
              socket.end(cb);
            },
          });
          socket.on('data', (d) => bridge.push(d));
          socket.on('end', () => bridge.push(null));
          socket.on('error', (e) => bridge.destroy(e));

          const tlsSocket = new tls.TLSSocket(bridge, {
            isServer: true,
            key: this.certBundle.keyPem,
            cert: this.certBundle.certPem,
            requestCert: false,
            rejectUnauthorized: false,
          });
          tlsSocket.on('error', () => {});
          this.#attachSmtpSession(tlsSocket, { implicitTls: true, usedTls: true, waitForSecure: true });
        } else {
          this.plaintextBeforeTlsCount += 1;
          this.errors.push({
            code: 500,
            message: '500 TLS required on implicit TLS port',
            at: new Date().toISOString(),
          });
          socket.end('500 TLS required\r\n');
        }
      });
    });

    const listeners = [
      new Promise((resolve) => this.plainServer.listen(this.listenPlainPort, '127.0.0.1', resolve)),
      new Promise((resolve) => this.tlsServer.listen(this.listenTlsPort, '127.0.0.1', resolve)),
    ];

    if (this.withControlServer) {
      this.controlServer = http.createServer((req, res) => {
        const url = new URL(req.url || '/', 'http://127.0.0.1');
        const sendJson = (status, payload) => {
          res.writeHead(status, { 'content-type': 'application/json' });
          res.end(JSON.stringify(payload));
        };
        if (req.method === 'GET' && url.pathname === '/__control/info') {
          return sendJson(200, { plainPort: this.plainPort, tlsPort: this.tlsPort });
        }
        if (req.method === 'GET' && url.pathname === '/__control/messages') {
          return sendJson(200, { messages: this.getMessages() });
        }
        if (req.method === 'GET' && url.pathname === '/__control/errors') {
          return sendJson(200, { errors: this.getErrors() });
        }
        if (req.method === 'GET' && url.pathname === '/__control/last-error') {
          return sendJson(200, { error: this.getLastError() });
        }
        if (req.method === 'GET' && url.pathname === '/__control/tls-stats') {
          return sendJson(200, this.getTlsStats());
        }
        if (req.method === 'POST' && url.pathname === '/__control/clear') {
          this.clear();
          return sendJson(200, { ok: true });
        }
        return sendJson(404, { error: 'unknown control endpoint' });
      });
      listeners.push(
        new Promise((resolve) => this.controlServer.listen(this.listenControlPort, '127.0.0.1', resolve)),
      );
    }

    await Promise.all(listeners);

    this.plainPort = this.plainServer.address().port;
    this.tlsPort = this.tlsServer.address().port;
    if (this.controlServer) {
      this.controlPort = this.controlServer.address().port;
    }
    return this;
  }

  async stop() {
    for (const sock of this.activeSockets) {
      try {
        sock.destroy();
      } catch {
        // ignore
      }
    }
    this.activeSockets.clear();
    this.controlServer?.closeAllConnections?.();
    await Promise.all([
      this.plainServer ? new Promise((resolve) => this.plainServer.close(() => resolve())) : Promise.resolve(),
      this.tlsServer ? new Promise((resolve) => this.tlsServer.close(() => resolve())) : Promise.resolve(),
      this.controlServer ? new Promise((resolve) => this.controlServer.close(() => resolve())) : Promise.resolve(),
    ]);
  }

  clear() {
    this.messages = [];
    this.errors = [];
    this.tlsClientHelloCount = 0;
    this.plaintextBeforeTlsCount = 0;
    this.starttlsUpgradeCount = 0;
  }

  getMessages() {
    return this.messages;
  }

  getErrors() {
    return this.errors;
  }

  getLastError() {
    return this.errors.length > 0 ? this.errors[this.errors.length - 1] : null;
  }

  getTlsStats() {
    return {
      tlsClientHelloCount: this.tlsClientHelloCount,
      plaintextBeforeTlsCount: this.plaintextBeforeTlsCount,
      starttlsUpgradeCount: this.starttlsUpgradeCount,
    };
  }

  #attachSmtpSession(rawSocket, { implicitTls, usedTls, waitForSecure = false }) {
    let activeSocket = rawSocket;
    this.activeSockets.add(rawSocket);
    rawSocket.once('close', () => this.activeSockets.delete(rawSocket));
    let isTls = usedTls;
    let buffer = '';
    let inData = false;
    let dataLines = [];
    let authUser = null;
    let waitingAuthLoginStep = 0;
    let mailFrom = null;
    let rcptTo = [];

    const writeLine = (line) => {
      if (!activeSocket.destroyed) {
        activeSocket.write(`${line}\r\n`);
      }
    };

    const bindHandlers = (sock) => {
      sock.on('error', () => {});
      sock.on('data', (chunk) => {
        buffer += chunk.toString('utf8');
        while (true) {
          const nlIdx = buffer.indexOf('\n');
          if (nlIdx < 0) break;
          const line = buffer.slice(0, nlIdx).replace(/\r$/, '');
          buffer = buffer.slice(nlIdx + 1);

          if (inData) {
            if (line === '.') {
              inData = false;
              const rawMsg = dataLines.join('\r\n');
              dataLines = [];
              const parsed = decodeMimeEmail(rawMsg);
              this.messages.push({
                ...parsed,
                mailFrom,
                rcptTo: [...rcptTo],
                authUser,
                implicitTls,
                usedTls: isTls,
                receivedAt: new Date().toISOString(),
              });
              writeLine('250 2.0.0 OK queued');
            } else {
              dataLines.push(line.startsWith('..') ? line.slice(1) : line);
            }
            continue;
          }

          if (waitingAuthLoginStep === 1) {
            authUser = Buffer.from(line.trim(), 'base64').toString('utf8').toLowerCase();
            waitingAuthLoginStep = 2;
            writeLine('334 UGFzc3dvcmQ6');
            continue;
          }
          if (waitingAuthLoginStep === 2) {
            waitingAuthLoginStep = 0;
            writeLine('235 2.7.0 Authentication successful');
            continue;
          }

          const upper = line.toUpperCase();
          if (upper.startsWith('EHLO')) {
            const caps = ['250-mock-smtp.example.test', '250-AUTH PLAIN LOGIN'];
            if (!isTls) caps.push('250-STARTTLS');
            caps.push('250 OK');
            for (const cap of caps) writeLine(cap);
          } else if (upper.startsWith('HELO')) {
            writeLine('250 mock-smtp.example.test');
          } else if (upper === 'STARTTLS') {
            if (isTls) {
              writeLine('503 Already in TLS');
              continue;
            }
            writeLine('220 2.0.0 Ready to start TLS');
            this.starttlsUpgradeCount += 1;
            sock.removeAllListeners('data');
            const upgraded = new tls.TLSSocket(sock, {
              isServer: true,
              key: this.certBundle.keyPem,
              cert: this.certBundle.certPem,
              requestCert: false,
              rejectUnauthorized: false,
            });
            activeSocket = upgraded;
            isTls = true;
            buffer = '';
            bindHandlers(upgraded);
            break;
          } else if (upper.startsWith('AUTH PLAIN')) {
            const b64 = line.slice(10).trim();
            if (b64) {
              const decoded = Buffer.from(b64, 'base64').toString('utf8').split('\0');
              authUser = (decoded[1] || decoded[0] || '').trim().toLowerCase();
            }
            writeLine('235 2.7.0 Authentication successful');
          } else if (upper === 'AUTH LOGIN') {
            waitingAuthLoginStep = 1;
            writeLine('334 VXNlcm5hbWU6');
          } else if (upper.startsWith('MAIL FROM:')) {
            const addr = extractAngleAddress(line.slice(10));
            if (this.strictMailFromMatchAuth && authUser && addr !== authUser) {
              const err = {
                code: 553,
                message: '553 Mail from must equal authorized user',
                mailFrom: addr,
                authUser,
                at: new Date().toISOString(),
              };
              this.errors.push(err);
              writeLine('553 Mail from must equal authorized user');
              continue;
            }
            mailFrom = addr;
            writeLine('250 2.1.0 OK');
          } else if (upper.startsWith('RCPT TO:')) {
            rcptTo.push(extractAngleAddress(line.slice(8)));
            writeLine('250 2.1.5 OK');
          } else if (upper === 'DATA') {
            inData = true;
            dataLines = [];
            writeLine('354 End data with <CR><LF>.<CR><LF>');
          } else if (upper === 'RSET') {
            mailFrom = null;
            rcptTo = [];
            writeLine('250 OK');
          } else if (upper === 'NOOP') {
            writeLine('250 OK');
          } else if (upper === 'QUIT') {
            writeLine('221 Bye');
            activeSocket.end();
          } else {
            writeLine('502 Command not implemented');
          }
        }
      });
    };

    bindHandlers(activeSocket);
    if (waitForSecure) {
      activeSocket.once('secure', () => writeLine('220 mock-smtp.example.test ESMTP ready'));
    } else {
      writeLine('220 mock-smtp.example.test ESMTP ready');
    }
  }
}

async function ctrlJson(baseUrl, method, path, body = undefined) {
  const url = `${String(baseUrl).replace(/\/+$/, '')}${path}`;
  const res = await fetch(url, {
    method,
    headers: body !== undefined ? { 'content-type': 'application/json' } : undefined,
    body: body !== undefined ? JSON.stringify(body) : undefined,
  });
  if (!res.ok) {
    throw new Error(`Mock control ${method} ${url} failed with HTTP ${res.status}`);
  }
  return res.json();
}

export class RemoteMockCstClient {
  constructor(baseUrl) {
    this.baseUrl = String(baseUrl).replace(/\/+$/, '');
    this.groups = structuredClone(SEEDED_GROUPS);
    this.plansByGid = structuredClone(BASELINE_PLANS_BY_GID);
  }
  async setMode(gid, mode, opts = {}) {
    await ctrlJson(this.baseUrl, 'POST', '/__control/mode', { gid, mode, opts });
  }
  async resetAllModes() {
    await ctrlJson(this.baseUrl, 'POST', '/__control/reset-modes', {});
  }
  async addDiscoveredGroup(group, plans = []) {
    await ctrlJson(this.baseUrl, 'POST', '/__control/add-group', { group, plans });
  }
  async resetDiscovery() {
    await ctrlJson(this.baseUrl, 'POST', '/__control/reset-discovery', {});
  }
  async clearRequestLog() {
    await ctrlJson(this.baseUrl, 'POST', '/__control/clear-request-log', {});
  }
  async getRequestLog() {
    const data = await ctrlJson(this.baseUrl, 'GET', '/__control/request-log');
    return data.requestLog || [];
  }
}

export class RemoteMockOidcClient {
  constructor(baseUrl) {
    this.baseUrl = String(baseUrl).replace(/\/+$/, '');
    this.issuerUrl = `${this.baseUrl}/issuer`;
  }
  async mintJwt(overrides = {}) {
    const data = await ctrlJson(this.baseUrl, 'POST', '/__control/mint', overrides);
    return data.token;
  }
  async mintJwe() {
    const data = await ctrlJson(this.baseUrl, 'GET', '/__control/mint-jwe');
    return data.token;
  }
  async rotateKey(opts = {}) {
    await ctrlJson(this.baseUrl, 'POST', '/__control/rotate-key', opts);
  }
  async resetKeys() {
    await ctrlJson(this.baseUrl, 'POST', '/__control/reset-keys', {});
  }
  async resetCounters() {
    await ctrlJson(this.baseUrl, 'POST', '/__control/reset-counters', {});
  }
  async getStats() {
    return ctrlJson(this.baseUrl, 'GET', '/__control/stats');
  }
}

export class RemoteMockSmtpClient {
  constructor(controlUrl) {
    this.controlUrl = String(controlUrl).replace(/\/+$/, '');
    this.plainPort = 0;
    this.tlsPort = 0;
  }
  async init() {
    const info = await ctrlJson(this.controlUrl, 'GET', '/__control/info');
    this.plainPort = info.plainPort;
    this.tlsPort = info.tlsPort;
    return this;
  }
  async clear() {
    await ctrlJson(this.controlUrl, 'POST', '/__control/clear', {});
  }
  async getMessages() {
    const data = await ctrlJson(this.controlUrl, 'GET', '/__control/messages');
    return data.messages || [];
  }
  async getErrors() {
    const data = await ctrlJson(this.controlUrl, 'GET', '/__control/errors');
    return data.errors || [];
  }
  async getLastError() {
    const data = await ctrlJson(this.controlUrl, 'GET', '/__control/last-error');
    return data.error ?? null;
  }
  async getTlsStats() {
    return ctrlJson(this.controlUrl, 'GET', '/__control/tls-stats');
  }
}

export async function connectRemoteMockSuite({ cstUrl, oidcUrl, smtpControlUrl }) {
  const cstServer = new RemoteMockCstClient(cstUrl);
  const oidcProvider = new RemoteMockOidcClient(oidcUrl);
  const smtpSink = await new RemoteMockSmtpClient(smtpControlUrl).init();

  return {
    isRemote: true,
    cstServer,
    oidcProvider,
    smtpSink,
    async resetAll() {
      await Promise.all([
        cstServer.resetAllModes(),
        cstServer.resetDiscovery(),
        cstServer.clearRequestLog(),
        oidcProvider.resetKeys(),
        oidcProvider.resetCounters(),
        smtpSink.clear(),
      ]);
    },
    async close() {
      // Remote shared mocks are owned by the external runner / --serve-mocks process.
    },
  };
}

export async function createMockSuite(options = {}) {
  const cstServer = new MockCstServerOrigin(options.cst);
  const oidcProvider = new MockOidcProvider(options.oidc);
  const smtpSink = new MockSmtpSink(options.smtp);

  await Promise.all([cstServer.start(), oidcProvider.start(), smtpSink.start()]);

  return {
    isRemote: false,
    cstServer,
    oidcProvider,
    smtpSink,
    resetAll() {
      cstServer.resetAllModes();
      cstServer.resetDiscovery();
      cstServer.clearRequestLog();
      oidcProvider.resetKeys();
      oidcProvider.resetCounters();
      smtpSink.clear();
    },
    async close() {
      await Promise.all([cstServer.stop(), oidcProvider.stop(), smtpSink.stop()]);
    },
  };
}
