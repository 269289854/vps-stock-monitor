# E2E Test Suite (`vps-stock-monitor`)

Opaque-box, requirement-driven 4-tier end-to-end test suite implemented in **Node.js 22 native ESM (`*.mjs`)** with zero external dependencies and zero coupling to `crates/` or `apps/web/` internals.

## Execution Modes

1. **Self-Contained Contract Harness Mode** (`VSM_BASE_URL` unset):
   - Automatically starts three live local mock origins on `127.0.0.1:0`:
     - `MockCstServerOrigin` (HTTP/1.1 + `h2c`, 7 groups / 29 plans, Brotli/Gzip, dynamic `csrfToken`, runtime fault/anomaly/restock/price-override switches)
     - `MockOidcProvider` (`.well-known/openid-configuration`, `/jwks.json`, runtime RS256 key rotation, JWE/downgrade/non-admin JWT minting)
     - `MockSmtpSink` (plain/STARTTLS + implicit-TLS port-465 ClientHello sniffer using runtime ASN.1 DER X.509 certificate, strict `553 Mail from must equal authorized user` enforcement, MIME parser)
   - Runs `ContractServer` wired to the 3 live mocks, implementing the canonical `camelCase` REST/SSE/Auth/StateMachine/3-Tier-Promo/UrlGuard/AES-256-GCM/Write-Behind v1.2 contract.

2. **Live Server Mode** (`VSM_BASE_URL` set or `--base-url <url>`):
   - Drives a live `vsm-server` instance over HTTP/SSE against shared local mock origins:
     - **Option A (`--serve-mocks`)**: Launch `node e2e/run.mjs --serve-mocks` (optionally with `VSM_MOCK_CST_PORT`, `VSM_MOCK_OIDC_PORT`, `VSM_MOCK_SMTP_PLAIN_PORT`, `VSM_MOCK_SMTP_TLS_PORT`, `VSM_MOCK_SMTP_CONTROL_PORT`) to start the 3 mock origins with HTTP control endpoints and print `CSTSERVER_BASE_URL`, `OIDC_ISSUER_URL`, `VSM_MOCK_CST_URL`, `VSM_MOCK_OIDC_URL`, `VSM_MOCK_SMTP_CONTROL_URL`, then run `VSM_BASE_URL=... VSM_MOCK_*_URL=... node e2e/run.mjs`.
     - **Option B (Runner-managed shared mocks)**: Start `vsm-server` against `VSM_MOCK_CST_PORT` / `VSM_MOCK_OIDC_PORT` / `VSM_MOCK_SMTP_*_PORT` and run `VSM_BASE_URL=... node e2e/run.mjs` (the runner automatically hosts the shared mock suite and exposes `VSM_MOCK_*_URL` to all test tiers).
   - Optional `VSM_DEV_BYPASS_URL`: enables `T1-F2-06` live loopback `dev_bypass` verification against a separate `dev_bypass` server instance.
   - Configurable timing env vars (no hardcoded 15m checkpoint assumptions):
     - `VSM_RESTOCK_COOLDOWN_SECS` (default `1800`)
     - `VSM_PRICE_COOLDOWN_SECS` (default `1800`)
     - `VSM_FAULT_THRESHOLD` (default `5`)
     - `VSM_PROBE_TIMEOUT_MS` (default `1200`)
     - `VSM_WRITE_BEHIND_FLUSH_SECS` (default `600`)
     - `VSM_SSE_TIMEOUT_MS` (default `4000`)

## Test Tiers (121 Total Tests)

- **Tier 1 (`e2e/tests/tier1_core.test.mjs`)**: 52 happy-path tests across `F1..F10`
- **Tier 2 (`e2e/tests/tier2_boundaries.test.mjs`)**: 52 boundary, corner, and security tests across `F1..F10`
- **Tier 3 (`e2e/tests/tier3_pairwise.test.mjs`)**: 12 pairwise cross-feature combination tests (`T3-01..T3-12`)
- **Tier 4 (`e2e/tests/tier4_scenarios.test.mjs`)**: 5 multi-step application scenarios (`T4-01..T4-05`)

## CLI Commands

```bash
# Dry-run syntax check + test ID inventory check (>=115, zero sockets)
node e2e/run.mjs --dry-run

# Run full suite in self-contained contract harness mode
node e2e/run.mjs

# Run a single tier (1, 2, 3, or 4)
node e2e/run.mjs --tier 1

# Run opaque-box against a live vsm-server
VSM_BASE_URL=http://127.0.0.1:8080 node e2e/run.mjs
# or:
node e2e/run.mjs --base-url http://127.0.0.1:8080

# Zero-secret security gate
python scripts/check_secrets.py
```

## Zero-Secret Rules

- Only RFC 2606 domains (`*.example.test`, `example.com`) and loopback (`127.0.0.1`) are permitted.
- Ephemeral RSA-2048 keys and self-signed X.509 certificates are generated in memory at runtime (`e2e/lib/x509.mjs`); zero `.pem`/`.key` files and zero private key PEM literals exist on disk.
- Test credentials/tokens are prefixed with `test-` or `example-`.
