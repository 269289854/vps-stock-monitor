import assert from 'node:assert/strict';

const UUID_V4_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

export const TIMING_DEFAULTS = Object.freeze({
  restockCooldownSecs: Number(process.env.VSM_RESTOCK_COOLDOWN_SECS || 1800),
  priceCooldownSecs: Number(process.env.VSM_PRICE_COOLDOWN_SECS || 1800),
  faultAlertThreshold: Number(process.env.VSM_FAULT_THRESHOLD || 5),
  probeTimeoutMs: Number(process.env.VSM_PROBE_TIMEOUT_MS || 1200),
  writeBehindFlushSecs: Number(process.env.VSM_WRITE_BEHIND_FLUSH_SECS || 600),
  sseEventTimeoutMs: Number(process.env.VSM_SSE_TIMEOUT_MS || 4000),
  smtpWaitTimeoutMs: Number(process.env.VSM_SMTP_WAIT_TIMEOUT_MS || 3000),
});

export async function waitForSmtpMessages(smtpSink, minCount = 1, timeoutMs = TIMING_DEFAULTS.smtpWaitTimeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const msgs = await smtpSink.getMessages();
    if (msgs.length >= minCount) {
      return msgs;
    }
    await new Promise((resolve) => setTimeout(resolve, 40));
  }
  return smtpSink.getMessages();
}

export function readField(obj, camelKey, snakeKey = null) {
  if (!obj || typeof obj !== 'object') return undefined;
  if (Object.hasOwn(obj, camelKey) && obj[camelKey] !== undefined) {
    return obj[camelKey];
  }
  if (snakeKey && Object.hasOwn(obj, snakeKey) && obj[snakeKey] !== undefined) {
    return obj[snakeKey];
  }
  return undefined;
}

export function assertCamelCaseKeys(obj, requiredKeys, label = 'payload') {
  assert.ok(obj && typeof obj === 'object', `${label} must be a non-null object`);
  for (const key of requiredKeys) {
    assert.ok(
      Object.hasOwn(obj, key),
      `${label} missing canonical camelCase key '${key}' (keys: ${Object.keys(obj).join(', ')})`,
    );
  }
}

export function assertUuidV4(value, label = 'uuid') {
  assert.equal(typeof value, 'string', `${label} must be a string`);
  assert.match(value, UUID_V4_RE, `${label} must be UUIDv4, got '${value}'`);
}

export function assertRequestId(res, expectedId = null) {
  const reqId = res.headers.get('x-request-id');
  assert.ok(reqId && reqId.trim().length > 0, 'response must include x-request-id header');
  if (expectedId !== null) {
    assert.equal(reqId, expectedId, 'response x-request-id must echo caller value');
  } else {
    assertUuidV4(reqId, 'generated x-request-id');
  }
  return reqId;
}

export function assertErrorEnvelope(res, body, expectedStatus, allowedCodes = null) {
  assert.equal(res.status, expectedStatus, `expected HTTP ${expectedStatus}, got ${res.status}: ${JSON.stringify(body)}`);
  const ct = res.headers.get('content-type') || '';
  assert.ok(ct.toLowerCase().includes('application/json'), `error response must be JSON, got '${ct}'`);
  const reqId = assertRequestId(res);
  assert.ok(body && typeof body === 'object', 'error body must be JSON object');
  assert.equal(typeof body.code, 'string', 'ErrorEnvelope.code must be a string');
  assert.ok(body.code.length > 0, 'ErrorEnvelope.code must be non-empty');
  if (allowedCodes && allowedCodes.length > 0) {
    assert.ok(
      allowedCodes.includes(body.code),
      `ErrorEnvelope.code '${body.code}' not in expected ${JSON.stringify(allowedCodes)}`,
    );
  }
  assert.equal(typeof body.message, 'string', 'ErrorEnvelope.message must be a string');
  assert.ok(body.message.length > 0, 'ErrorEnvelope.message must be non-empty');
  assert.equal(body.requestId, reqId, 'ErrorEnvelope.requestId must match x-request-id header');
}

export class SseStreamHandle {
  constructor(res, controller) {
    this.res = res;
    this.status = res.status;
    this.headers = res.headers;
    this.controller = controller;
    this.reader = res.body ? res.body.getReader() : null;
    this.decoder = new TextDecoder('utf-8');
    this.buffer = '';
    this.queue = [];
    this.closed = false;
    this.#pump();
  }

  async #pump() {
    if (!this.reader) {
      this.closed = true;
      return;
    }
    try {
      while (true) {
        const { value, done } = await this.reader.read();
        if (done) break;
        this.buffer += this.decoder.decode(value, { stream: true }).replaceAll('\r\n', '\n');
        let idx;
        while ((idx = this.buffer.indexOf('\n\n')) >= 0) {
          const frame = this.buffer.slice(0, idx);
          this.buffer = this.buffer.slice(idx + 2);
          const parsed = this.#parseFrame(frame);
          if (parsed) {
            this.queue.push(parsed);
          }
        }
      }
    } catch {
      // Aborted or closed by caller
    } finally {
      this.closed = true;
    }
  }

  #parseFrame(frame) {
    if (!frame.trim()) return null;
    const lines = frame.split('\n');
    let event = 'message';
    let id = null;
    const dataLines = [];
    for (const line of lines) {
      if (line.startsWith(':')) continue; // comment/keepalive
      if (line.startsWith('event:')) {
        event = line.slice(6).trim();
      } else if (line.startsWith('id:')) {
        id = line.slice(3).trim();
      } else if (line.startsWith('data:')) {
        dataLines.push(line.slice(5).trimStart());
      }
    }
    if (dataLines.length === 0) return null;
    const rawData = dataLines.join('\n');
    let data = rawData;
    try {
      data = JSON.parse(rawData);
    } catch {
      // keep raw string
    }
    return { id, event, data, rawData };
  }

  async waitForEvent(predicate = () => true, timeoutMs = TIMING_DEFAULTS.sseEventTimeoutMs) {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      for (let i = 0; i < this.queue.length; i++) {
        const item = this.queue[i];
        if (predicate(item)) {
          this.queue.splice(i, 1);
          return item;
        }
      }
      if (this.closed) {
        break;
      }
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    throw new Error(`Timed out after ${timeoutMs}ms waiting for SSE event`);
  }

  async close() {
    this.closed = true;
    try {
      this.controller.abort();
    } catch {
      // ignore
    }
    try {
      await Promise.race([
        this.reader?.cancel(),
        new Promise((resolve) => setTimeout(resolve, 150)),
      ]);
    } catch {
      // ignore
    }
  }
}

export class ApiClient {
  constructor({ baseUrl, token = null, defaultHeaders = {} } = {}) {
    this.baseUrl = String(baseUrl).replace(/\/+$/, '');
    this.token = token;
    this.defaultHeaders = { ...defaultHeaders };
  }

  withToken(token) {
    return new ApiClient({
      baseUrl: this.baseUrl,
      token,
      defaultHeaders: this.defaultHeaders,
    });
  }

  withoutAuth() {
    return new ApiClient({
      baseUrl: this.baseUrl,
      token: null,
      defaultHeaders: this.defaultHeaders,
    });
  }

  withHeaders(headers) {
    return new ApiClient({
      baseUrl: this.baseUrl,
      token: this.token,
      defaultHeaders: { ...this.defaultHeaders, ...headers },
    });
  }

  async request(method, path, { headers = {}, body = undefined, rawBody = undefined, redirect = 'manual' } = {}) {
    const url = `${this.baseUrl}${path.startsWith('/') ? path : `/${path}`}`;
    const mergedHeaders = { ...this.defaultHeaders, ...headers };
    if (this.token && !Object.keys(mergedHeaders).some((k) => k.toLowerCase() === 'authorization')) {
      mergedHeaders.authorization = `Bearer ${this.token}`;
    }

    let payload = rawBody;
    if (body !== undefined && rawBody === undefined) {
      payload = JSON.stringify(body);
      if (!Object.keys(mergedHeaders).some((k) => k.toLowerCase() === 'content-type')) {
        mergedHeaders['content-type'] = 'application/json';
      }
    }

    const res = await fetch(url, {
      method,
      headers: mergedHeaders,
      body: payload,
      redirect,
    });

    const text = await res.text();
    let json = null;
    try {
      json = text ? JSON.parse(text) : null;
    } catch {
      json = null;
    }

    return {
      res,
      status: res.status,
      headers: res.headers,
      text,
      json,
    };
  }

  get(path, opts) {
    return this.request('GET', path, opts);
  }

  post(path, body, opts = {}) {
    return this.request('POST', path, { ...opts, body });
  }

  patch(path, body, opts = {}) {
    return this.request('PATCH', path, { ...opts, body });
  }

  put(path, body, opts = {}) {
    return this.request('PUT', path, { ...opts, body });
  }

  delete(path, opts) {
    return this.request('DELETE', path, opts);
  }

  async openSse(path = '/api/v1/events/stream', { headers = {} } = {}) {
    const url = `${this.baseUrl}${path.startsWith('/') ? path : `/${path}`}`;
    const controller = new AbortController();
    const mergedHeaders = {
      accept: 'text/event-stream',
      ...this.defaultHeaders,
      ...headers,
    };
    if (this.token && !Object.keys(mergedHeaders).some((k) => k.toLowerCase() === 'authorization')) {
      mergedHeaders.authorization = `Bearer ${this.token}`;
    }

    const res = await fetch(url, {
      method: 'GET',
      headers: mergedHeaders,
      signal: controller.signal,
    });

    if (!res.ok) {
      const text = await res.text();
      let json = null;
      try {
        json = text ? JSON.parse(text) : null;
      } catch {
        json = null;
      }
      controller.abort();
      return { ok: false, res, status: res.status, headers: res.headers, text, json, stream: null };
    }

    const stream = new SseStreamHandle(res, controller);
    return { ok: true, res, status: res.status, headers: res.headers, stream };
  }
}
