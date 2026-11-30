# VPS Stock Monitor (`vps-stock-monitor`)

A production-grade, private self-hosted **VPS stock and price monitoring platform** built with **Rust** (`Axum 0.8` + `Tokio` + `SQLx` + `Reqwest` + `Scraper` + `Lettre`), **PostgreSQL 18+**, **Redis**, and **React 19 + TypeScript + Vite + TailwindCSS**.

## Architecture

```
┌──────────────────────────────────────────────────────────────────────┐
│  React 19 SPA (apps/web)                                             │
│  • OIDC PKCE Auth & Strict Admin Guard                               │
│  • Group / Card Dual Views, Multi-Dimensional Route & Tag Filters    │
│  • Price Step-Line SVG Chart + Stock Timeline + 3-Tier Promo Codes   │
│  • fetch()-based SSE Live Updates & AES-256-GCM SMTP Settings        │
└───────────────────────────────┬──────────────────────────────────────┘
                                │ HTTPS + SSE (/api/v1/*)
                                ▼
┌──────────────────────────────────────────────────────────────────────┐
│  vsm-server (Rust Axum + Tokio Staggered Scheduler)                  │
│  • Authentik OIDC RS256 JWKS + AdminRolePolicy (401/403)             │
│  • Strict Loopback ConnectInfo<SocketAddr> dev_bypass                │
│  • Staggered Concurrency=2 Poller, 15m Checkpoint, 6h Discovery      │
└───────────────────────────────┬──────────────────────────────────────┘
                                │
                                ▼
┌──────────────────────────────────────────────────────────────────────┐
│  vsm-core (Pluggable Monitoring Engine)                              │
│  • Adapter + VendorRegistry + GroupProbePipeline (Template Method)   │
│  • Decorators: Timeout -> RetryBackoff -> CircuitBreaker -> Tracing  │
│  • SHA-256 Zero-Parse Fast Path (L1 Memory + Redis DB 5 vsm:v1:)     │
│  • StateTransitionEngine + MonitorEventBus + Lettre SMTP Notifier    │
└──────────┬───────────────────────┬───────────────────────┬───────────┘
           │                       │                       │
           ▼                       ▼                       ▼
     PostgreSQL 18+         Redis (DB 5)          Upstream Vendors & SMTP
```

## Core Capabilities

- **Low-Bandwidth Batch Polling & SHA-256 Fast Path**: Fetches vendor product groups in batches over HTTP/2 (`br`/`gzip`), computes SHA-256 on decoded UTF-8 bytes against L1 + Redis `DB 5` (`vsm:v1:` prefix with positive integer `EX` TTL), and skips DOM parsing and PostgreSQL writes when content is unchanged (checkpointing heartbeats every 15 minutes).
- **9 Architectural Design Patterns**: `Adapter`, `Factory + Registry`, `Template Method`, `Decorator` chain, pure-function `State Machine`, `Observer / EventBus`, `Strategy` (Notification & Polling), `Repository`, and `Tiered Cache + Singleflight`.
- **Integer-Cents Price & History Tracking**: Stores all monetary values in `BIGINT` cents, appends `price_history` and `stock_events` ledgers, highlights all-time lows (`史低`), and supports target-price and price-drop alerts with independent cooldowns.
- **3-Tier Promo Codes & Safe Order Links**: Supports `vendor` / `group` / `target` promo code inheritance with one-click copy, plus strict `http://` / `https://` URL validation (`url_guard`) preventing XSS/SSRF.
- **Zero-Secret Public Repo Policy**: Strictly forbids real credentials, private host IPs, personal domains, and personal emails in source or docs, enforced by `scripts/check_secrets.py`.

## Development Quick Start

1. Copy `.env.example` to `.env` (never commit `.env` or `*.secret`):
   ```bash
   cp .env.example .env
   ```
2. Run the zero-secret security gate:
   ```bash
   python scripts/check_secrets.py
   ```
3. Run Rust formatting, strict Clippy lints (`unwrap_used`/`expect_used`/`panic` denied), and tests:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
4. Run React frontend typecheck, Vitest suite, and production build:
   ```bash
   pnpm install
   pnpm --dir apps/web run typecheck
   pnpm --dir apps/web run test -- --run
   pnpm --dir apps/web run build
   ```

## License

[MIT](LICENSE)
