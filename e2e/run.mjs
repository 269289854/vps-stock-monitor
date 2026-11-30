#!/usr/bin/env node
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { getMockPortsFromEnv } from './lib/contract_server.mjs';
import { createMockSuite } from './lib/mocks.mjs';

const E2E_DIR = path.dirname(fileURLToPath(import.meta.url));

const TIER_FILES = {
  '1': path.join(E2E_DIR, 'tests', 'tier1_core.test.mjs'),
  '2': path.join(E2E_DIR, 'tests', 'tier2_boundaries.test.mjs'),
  '3': path.join(E2E_DIR, 'tests', 'tier3_pairwise.test.mjs'),
  '4': path.join(E2E_DIR, 'tests', 'tier4_scenarios.test.mjs'),
};

const ALL_MJS_FILES = [
  path.join(E2E_DIR, 'run.mjs'),
  path.join(E2E_DIR, 'lib', 'x509.mjs'),
  path.join(E2E_DIR, 'lib', 'mocks.mjs'),
  path.join(E2E_DIR, 'lib', 'client.mjs'),
  path.join(E2E_DIR, 'lib', 'contract_server.mjs'),
  ...Object.values(TIER_FILES),
];

function parseArgs(argv) {
  let dryRun = false;
  let serveMocks = false;
  let tier = 'all';
  let baseUrl = process.env.VSM_BASE_URL || '';

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--dry-run') {
      dryRun = true;
    } else if (arg === '--serve-mocks') {
      serveMocks = true;
    } else if (arg === '--tier' && i + 1 < argv.length) {
      tier = argv[++i];
    } else if (arg.startsWith('--tier=')) {
      tier = arg.slice(7);
    } else if (arg === '--base-url' && i + 1 < argv.length) {
      baseUrl = argv[++i];
    } else if (arg.startsWith('--base-url=')) {
      baseUrl = arg.slice(11);
    } else if (arg === '--help' || arg === '-h') {
      console.log('Usage: node e2e/run.mjs [--dry-run] [--serve-mocks] [--tier 1|2|3|4|all] [--base-url <url>]');
      process.exit(0);
    } else {
      console.error(`Unknown argument: ${arg}`);
      process.exit(2);
    }
  }

  return { dryRun, serveMocks, tier, baseUrl };
}

function collectTestIds(filePath) {
  const src = fs.readFileSync(filePath, 'utf8');
  const ids = [];
  for (const m of src.matchAll(/\bit\(\s*['"`](T[1-4]-(?:F\d+-)?\d{2})[:\s]/g)) {
    ids.push(m[1]);
  }
  return ids;
}

function runDryCheck() {
  for (const file of ALL_MJS_FILES) {
    const res = spawnSync(process.execPath, ['--check', file], { encoding: 'utf8' });
    if (res.status !== 0) {
      console.error(`Syntax check failed: ${file}\n${res.stderr}`);
      process.exit(res.status || 1);
    }
  }

  const perTier = {};
  const uniqueIds = new Set();
  const duplicates = [];

  for (const [tierKey, file] of Object.entries(TIER_FILES)) {
    const ids = collectTestIds(file);
    perTier[`tier${tierKey}`] = ids.length;
    for (const id of ids) {
      if (uniqueIds.has(id)) {
        duplicates.push(id);
      }
      uniqueIds.add(id);
    }
  }

  if (duplicates.length > 0) {
    console.error(`Duplicate test IDs found: ${duplicates.join(', ')}`);
    process.exit(1);
  }

  const total = uniqueIds.size;
  console.log(
    JSON.stringify(
      {
        dryRun: true,
        syntaxCheckedFiles: ALL_MJS_FILES.length,
        counts: perTier,
        totalUniqueTests: total,
        minimumRequired: 115,
      },
      null,
      2,
    ),
  );

  if (total < 115) {
    console.error(`Expected >= 115 unique test IDs, found ${total}`);
    process.exit(1);
  }
}

function formatMockEnv(suite) {
  return {
    CSTSERVER_BASE_URL: suite.cstServer.baseUrl,
    CSTSERVER_H2C_URL: suite.cstServer.h2cUrl,
    OIDC_ISSUER_URL: suite.oidcProvider.issuerUrl,
    OIDC_JWKS_URL: `${suite.oidcProvider.baseUrl}/jwks.json`,
    VSM_MOCK_CST_URL: suite.cstServer.baseUrl,
    VSM_MOCK_OIDC_URL: suite.oidcProvider.baseUrl,
    VSM_MOCK_SMTP_CONTROL_URL: suite.smtpSink.controlUrl,
    VSM_MOCK_SMTP_PLAIN_PORT: String(suite.smtpSink.plainPort),
    VSM_MOCK_SMTP_TLS_PORT: String(suite.smtpSink.tlsPort),
  };
}

async function runServeMocks() {
  const ports = getMockPortsFromEnv();
  const suite = await createMockSuite({
    cst: ports.cst,
    oidc: ports.oidc,
    smtp: { ...ports.smtp, withControlServer: true },
  });
  const envVars = formatMockEnv(suite);
  console.log(JSON.stringify({ mode: 'serve-mocks', env: envVars }, null, 2));

  let stopping = false;
  const shutdown = async () => {
    if (stopping) return;
    stopping = true;
    await suite.close();
    process.exit(0);
  };
  process.on('SIGINT', () => void shutdown());
  process.on('SIGTERM', () => void shutdown());
  // Keep alive until signal
  await new Promise(() => {});
}

async function main() {
  const { dryRun, serveMocks, tier, baseUrl } = parseArgs(process.argv.slice(2));
  if (dryRun) {
    runDryCheck();
    return;
  }
  if (serveMocks) {
    await runServeMocks();
    return;
  }

  let selectedFiles;
  if (tier === 'all') {
    selectedFiles = Object.values(TIER_FILES);
  } else if (Object.hasOwn(TIER_FILES, tier)) {
    selectedFiles = [TIER_FILES[tier]];
  } else {
    console.error(`Invalid --tier '${tier}'. Expected 1, 2, 3, 4, or all.`);
    process.exit(2);
  }

  const env = { ...process.env };
  let ownedMocks = null;
  if (baseUrl) {
    env.VSM_BASE_URL = baseUrl;
    const hasExternalMockUrls =
      Boolean(env.VSM_MOCK_CST_URL) &&
      Boolean(env.VSM_MOCK_OIDC_URL) &&
      Boolean(env.VSM_MOCK_SMTP_CONTROL_URL);
    if (!hasExternalMockUrls) {
      const ports = getMockPortsFromEnv();
      ownedMocks = await createMockSuite({
        cst: ports.cst,
        oidc: ports.oidc,
        smtp: { ...ports.smtp, withControlServer: true },
      });
      Object.assign(env, formatMockEnv(ownedMocks));
    }
  }

  const modeLabel = baseUrl ? `live (${baseUrl})` : 'self-contained contract harness';
  console.log(`Running vps-stock-monitor E2E suite [tier=${tier}, mode=${modeLabel}]...`);

  try {
    const exitCode = await new Promise((resolve, reject) => {
      const child = spawn(process.execPath, ['--test', '--test-concurrency=1', ...selectedFiles], {
        stdio: 'inherit',
        env,
      });
      child.on('error', reject);
      child.on('exit', (code, signal) => {
        if (signal) resolve(1);
        else resolve(code ?? 1);
      });
    });
    process.exitCode = exitCode;
  } finally {
    if (ownedMocks) {
      await ownedMocks.close();
    }
  }
}

void main();
