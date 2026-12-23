#!/usr/bin/env node
import { spawn, spawnSync } from 'node:child_process';
import { chmodSync, createWriteStream, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const ENV_FILE = path.join(ROOT, '.env');
const BASE_COMPOSE = ['-f', 'docker-compose.yml'];
const LOCAL_COMPOSE = [...BASE_COMPOSE, '-f', 'docker-compose.local.yml'];
const PROD_COMPOSE = [...BASE_COMPOSE, '-f', 'docker-compose.production.yml'];
const PNPM_VERSION = '12.21.0';
const IS_WINDOWS = process.platform === 'win32';
process.chdir(ROOT);

function log(message = '') { process.stdout.write(`${message}\n`); }
function fail(message, code = 1) { console.error(`\n[dc] ${message}`); process.exit(code); }
function parseEnv(source) {
  const values = {};
  for (const line of source.split(/\r?\n/)) {
    const match = line.match(/^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*)\s*$/);
    if (!match) continue;
    let value = match[2].trim();
    if ((value.startsWith('"') && value.endsWith('"')) || (value.startsWith("'") && value.endsWith("'"))) value = value.slice(1, -1);
    values[match[1]] = value;
  }
  return values;
}
function envValues() {
  if (!existsSync(ENV_FILE)) return {};
  return parseEnv(readFileSync(ENV_FILE, 'utf8'));
}
function saveEnv(values) {
  const current = existsSync(ENV_FILE) ? readFileSync(ENV_FILE, 'utf8') : '';
  const lines = current.split(/\r?\n/);
  const updated = new Set();
  const output = lines.map((line) => {
    const match = line.match(/^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=/);
    if (!match || !(match[1] in values)) return line;
    updated.add(match[1]);
    return `${match[1]}=${values[match[1]]}`;
  }).filter((line, index, array) => !(index === array.length - 1 && line === ''));
  for (const [key, value] of Object.entries(values)) if (!updated.has(key)) output.push(`${key}=${value}`);
  writeFileSync(ENV_FILE, `${output.join('\n')}\n`, { mode: 0o600 });
  chmodSync(ENV_FILE, 0o600);
}
function run(command, args, options = {}) {
  const result = spawnSync(command, args, { cwd: ROOT, stdio: 'inherit', env: options.env ?? process.env, shell: options.shell ?? IS_WINDOWS });
  if (result.error) fail(`Could not run ${command}: ${result.error.message}`);
  if (result.status !== 0) process.exit(result.status ?? 1);
}
function has(command) {
  const result = spawnSync(command, ['--version'], { cwd: ROOT, stdio: 'ignore', shell: IS_WINDOWS });
  return result.status === 0;
}
function pnpmCommand() {
  // Prefer the exact pinned version when installed globally. Corepack is optional.
  const direct = spawnSync('pnpm', ['--version'], { cwd: ROOT, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], shell: IS_WINDOWS });
  if (direct.status === 0 && direct.stdout.trim() === PNPM_VERSION) return { command: 'pnpm', prefix: [] };
  if (has('corepack')) return { command: 'corepack', prefix: ['pnpm'] };
  // npm ships with Node.js. This downloads the pinned pnpm into npm's cache without
  // requiring a global install or Corepack enablement.
  if (has('npm')) return { command: 'npm', prefix: ['exec', '--yes', `--package=pnpm@${PNPM_VERSION}`, '--', 'pnpm'] };
  fail(`pnpm ${PNPM_VERSION} is unavailable. Install Node.js 22.16+ (including npm), or install pnpm ${PNPM_VERSION}. Corepack is optional.`);
}
function canRunPnpm() {
  const direct = spawnSync('pnpm', ['--version'], { cwd: ROOT, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], shell: IS_WINDOWS });
  return (direct.status === 0 && direct.stdout.trim() === PNPM_VERSION) || has('corepack') || has('npm');
}
function runPnpm(args, options = {}) {
  const pm = pnpmCommand();
  run(pm.command, [...pm.prefix, ...args], options);
}
function hasDockerCompose() {
  const result = spawnSync('docker', ['compose', 'version'], { cwd: ROOT, stdio: 'ignore', shell: false });
  return result.status === 0;
}
function ensureSetup() {
  if (!existsSync(ENV_FILE)) fail('Missing .env. Run ./dc setup first.');
  const values = envValues();
  for (const key of ['POSTGRES_PASSWORD', 'JWT_ACCESS_SECRET', 'WEBHOOK_ENCRYPTION_KEY']) {
    if (!values[key] || values[key].includes('generated-by-dc-setup')) fail(`${key} is not configured. Run ./dc setup.`);
  }
}
function ensureLockfiles() {
  const missing = [];
  if (!existsSync(path.join(ROOT, 'pnpm-lock.yaml'))) missing.push('pnpm-lock.yaml');
  if (!existsSync(path.join(ROOT, 'services/calendar-api/Cargo.lock'))) missing.push('services/calendar-api/Cargo.lock');
  if (missing.length) fail(`Missing reproducible dependency lockfile(s): ${missing.join(', ')}. Run ./dc lock and commit the generated files before building or deploying.`);
}
function dockerCompose(mode, args, env = process.env) {
  const files = mode === 'production' ? PROD_COMPOSE : mode === 'base' ? BASE_COMPOSE : LOCAL_COMPOSE;
  run('docker', ['compose', ...files, ...args], { env });
}
function composeIsRunning(mode, service) {
  const files = mode === 'production' ? PROD_COMPOSE : LOCAL_COMPOSE;
  const result = spawnSync('docker', ['compose', ...files, 'ps', '--status', 'running', '--services'], { cwd: ROOT, encoding: 'utf8', env: process.env });
  return result.status === 0 && result.stdout.split(/\r?\n/).includes(service);
}
function help() {
  log(`DefComm Calendar control

Usage: ./dc <command> [arguments]

  bootstrap          Setup secrets, generate lockfiles and install dependencies
  setup              Create .env and generate local secrets
  doctor             Check local tools, configuration and lockfiles
  lock               Generate pnpm and Cargo lockfiles (network required)
  install            Install locked JavaScript and Rust dependencies
  dev                Start local Postgres, Rust API, worker and Next.js with hot reload
  up                 Build and start the complete local Docker stack
  down               Stop the local Docker stack (keeps database volume)
  deploy:render      Trigger both Render deploy hooks from this shell environment
  deploy:vps         Build and deploy the complete stack to this VPS via Compose + Caddy
  down:prod          Stop the VPS Docker stack (keeps database volume)
  status             Show local and production Compose service status
  logs [service]     Follow local Compose logs
  logs:prod [service] Follow production Compose logs
  test               Run Rust checks/tests/Clippy and workspace type checks/builds
  build              Build SDKs, web app and Rust API in release mode
  health             Check the local API and web application
  backup             Create a compressed production database backup
  backup:local       Create a compressed local database backup
  restore <file>     Restore a backup only with CONFIRM_RESTORE=yes

First run: ./dc bootstrap && ./dc dev
Full container test: ./dc up
Render: ./dc deploy:render (after exporting both deploy-hook URLs)
VPS: set WEB_DOMAIN and API_DOMAIN in .env, then ./dc deploy:vps`);
}

async function backupDatabase(mode) {
  ensureSetup();
  if (!composeIsRunning(mode, 'db')) fail(`The ${mode} database container is not running.`);
  const values = envValues();
  const directory = path.join(ROOT, 'backups');
  mkdirSync(directory, { recursive: true, mode: 0o700 });
  const stamp = new Date().toISOString().replace(/[:.]/g, '-');
  const output = path.join(directory, `defcomm-calendar-${mode}-${stamp}.sql.gz`);
  const files = mode === 'production' ? PROD_COMPOSE : LOCAL_COMPOSE;
  const env = { ...process.env, ...values };
  const dump = spawn('docker', ['compose', ...files, 'exec', '-T', 'db', 'pg_dump', '-U', values.POSTGRES_USER || 'defcomm', '-d', values.POSTGRES_DB || 'defcomm_calendar', '--no-owner', '--no-privileges'], { cwd: ROOT, env });
  const gzip = spawn('gzip', ['-c'], { cwd: ROOT, env });
  const outputStream = createWriteStream(output, { mode: 0o600 });
  let dumpError = '';
  let gzipError = '';
  dump.stderr.on('data', chunk => { dumpError += chunk.toString(); });
  gzip.stderr.on('data', chunk => { gzipError += chunk.toString(); });
  dump.stdout.pipe(gzip.stdin);
  gzip.stdout.pipe(outputStream);
  const results = await Promise.all([
    new Promise(resolve => dump.on('close', code => resolve(code))),
    new Promise(resolve => gzip.on('close', code => resolve(code))),
    new Promise((resolve, reject) => { outputStream.on('finish', resolve); outputStream.on('error', reject); }),
  ]).catch(error => fail(`Backup failed: ${error.message}`));
  if (results[0] !== 0 || results[1] !== 0) fail(`Backup failed. ${dumpError} ${gzipError}`);
  log(`Backup created: ${path.relative(ROOT, output)}`);
}

async function waitForLocalDatabase(timeoutMs = 90_000) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    const result = spawnSync('docker', ['compose', ...LOCAL_COMPOSE, 'exec', '-T', 'db', 'pg_isready'], {
      cwd: ROOT, stdio: 'ignore', env: process.env,
    });
    if (result.status === 0) {
      log('[ready] Local PostgreSQL is accepting connections.');
      return;
    }
    await new Promise(resolve => setTimeout(resolve, 1_500));
  }
  fail('Local PostgreSQL did not become ready within 90 seconds. Inspect the db container with ./dc logs db.');
}

async function waitForHttp(url, label, timeoutMs = 120_000) {
  const started = Date.now();
  let lastError = 'No response yet';
  while (Date.now() - started < timeoutMs) {
    try {
      const response = await fetch(url, { signal: AbortSignal.timeout(8_000) });
      if (response.status >= 200 && response.status < 400) {
        log(`[ready] ${label}: HTTP ${response.status}`);
        await response.body?.cancel();
        return;
      }
      lastError = `HTTP ${response.status}`;
      await response.body?.cancel();
    } catch (error) {
      lastError = error?.message ?? String(error);
    }
    await new Promise(resolve => setTimeout(resolve, 3_000));
  }
  fail(`${label} did not become ready at ${url} within ${Math.round(timeoutMs / 1000)} seconds (${lastError}). The containers may still be running; inspect ./dc logs:prod and the Caddy logs.`);
}

async function deployRender() {
  const hooks = [
    ['API', process.env.RENDER_API_DEPLOY_HOOK_URL],
    ['Web', process.env.RENDER_WEB_DEPLOY_HOOK_URL],
  ];
  if (hooks.some(([, url]) => !url || !url.startsWith('https://'))) {
    fail('Set both RENDER_API_DEPLOY_HOOK_URL and RENDER_WEB_DEPLOY_HOOK_URL to their HTTPS deploy-hook URLs in the current shell environment. Do not commit or save them in .env.');
  }
  for (const [label, url] of hooks) {
    const response = await fetch(url, { method: 'POST', signal: AbortSignal.timeout(15_000) });
    if (!response.ok) fail(`Render ${label} deploy hook returned HTTP ${response.status}.`);
    log(`Render ${label} deploy was triggered successfully.`);
  }
  log('Render builds are asynchronous. Confirm both services become healthy in the Render dashboard.');
}

async function deployVps() {
  ensureSetup();
  ensureLockfiles();
  const values = envValues();
  for (const key of ['WEB_DOMAIN', 'API_DOMAIN']) {
    if (!values[key] || values[key].includes('example.com') || !values[key].includes('.')) fail(`${key} must be set to a real DNS name in .env before deployment.`);
  }
  if (values.WEB_DOMAIN === values.API_DOMAIN) fail('WEB_DOMAIN and API_DOMAIN must be different hostnames.');
  if (!has('docker')) fail('Docker is required. Install Docker Engine and the Compose v2 plugin first.');
  const deployEnv = {
    ...process.env,
    ...values,
    APP_ENV: 'production',
    COOKIE_SECURE: 'true',
    COOKIE_SAME_SITE: 'lax',
    WEB_ORIGIN: `https://${values.WEB_DOMAIN}`,
    NEXT_PUBLIC_API_URL: `https://${values.API_DOMAIN}`,
    RUN_WEBHOOK_WORKER: 'false',
  };
  log('Validating production Compose configuration...');
  run('docker', ['compose', ...PROD_COMPOSE, 'config', '--quiet'], { env: deployEnv });
  if (composeIsRunning('production', 'db')) {
    log('Creating a pre-deployment database backup...');
    await backupDatabase('production');
  }
  log('Building and starting Calendar API, webhook worker, web app and Caddy...');
  run('docker', ['compose', ...PROD_COMPOSE, 'up', '-d', '--build', '--remove-orphans'], { env: deployEnv });
  log('Containers updated. Checking public HTTPS readiness...');
  await waitForHttp(`https://${values.API_DOMAIN}/health`, 'Calendar API');
  await waitForHttp(`https://${values.WEB_DOMAIN}/`, 'Calendar web');
  log('Deployment and HTTPS readiness checks passed.');
  log(`Web: https://${values.WEB_DOMAIN}\nAPI: https://${values.API_DOMAIN}/health`);
}

async function main() {
  const [command = 'help', ...args] = process.argv.slice(2);
  switch (command) {
    case 'help': case '--help': case '-h': help(); return;
    case 'bootstrap': {
      // Re-enter setup so placeholder values are replaced while existing secrets are preserved.
      run(process.execPath, [path.join(ROOT, 'scripts/dc.mjs'), 'setup']);
      if (!existsSync(path.join(ROOT, 'pnpm-lock.yaml')) || !existsSync(path.join(ROOT, 'services/calendar-api/Cargo.lock'))) {
        run(process.execPath, [path.join(ROOT, 'scripts/dc.mjs'), 'lock']);
      }
      run(process.execPath, [path.join(ROOT, 'scripts/dc.mjs'), 'install']);
      run(process.execPath, [path.join(ROOT, 'scripts/dc.mjs'), 'doctor']);
      return;
    }
    case 'setup': {
      if (!existsSync(path.join(ROOT, '.env.example'))) fail('.env.example is missing.');
      if (!existsSync(ENV_FILE)) writeFileSync(ENV_FILE, readFileSync(path.join(ROOT, '.env.example')), { mode: 0o600 });
      const values = envValues();
      const generated = {
        POSTGRES_PASSWORD: randomBytes(32).toString('hex'),
        JWT_ACCESS_SECRET: randomBytes(32).toString('hex'),
        WEBHOOK_ENCRYPTION_KEY: randomBytes(32).toString('base64'),
      };
      for (const [key, value] of Object.entries(generated)) {
        if (!values[key] || values[key].includes('generated-by-dc-setup')) values[key] = value;
      }
      const user = values.POSTGRES_USER || 'defcomm';
      const db = values.POSTGRES_DB || 'defcomm_calendar';
      if (!values.DATABASE_URL || values.DATABASE_URL.includes('generated-by-dc-setup')) {
        values.DATABASE_URL = `postgres://${user}:${values.POSTGRES_PASSWORD}@localhost:5432/${db}`;
      }
      saveEnv(values);
      log('Local .env created/updated with cryptographically random secrets. Existing non-placeholder secrets were preserved.');
      log('Keep .env private. The supplied archive contained a populated .env; rotate any credentials that were previously used from that archive.');
      return;
    }
    case 'doctor': {
      const checks = [
        ['Node.js 22.16+', (() => { const [major, minor] = process.versions.node.split('.').map(Number); return major > 22 || (major === 22 && minor >= 16); })()],
        ['Docker CLI', has('docker')],
        ['Docker Compose v2', hasDockerCompose()],
        ['Cargo', has('cargo')],
        [`pnpm ${PNPM_VERSION} (direct, Corepack or npm fallback)`, canRunPnpm()],
        ['.env configured', existsSync(ENV_FILE)],
        ['pnpm lockfile', existsSync(path.join(ROOT, 'pnpm-lock.yaml'))],
        ['Cargo lockfile', existsSync(path.join(ROOT, 'services/calendar-api/Cargo.lock'))],
      ];
      let failed = false;
      for (const [label, okay] of checks) {
        log(`${okay ? 'PASS' : 'WARN'}  ${label}`);
        if (!okay && ['Node.js 22.16+'].includes(label)) failed = true;
      }
      if (!existsSync(ENV_FILE)) log('Next step: ./dc setup');
      if (!existsSync(path.join(ROOT, 'pnpm-lock.yaml')) || !existsSync(path.join(ROOT, 'services/calendar-api/Cargo.lock'))) log('Next step: ./dc lock (requires npm/crates.io registry access and Cargo).');
      if (failed) process.exit(1);
      return;
    }
    case 'lock': {
      log('Generating pnpm lockfile...');
      runPnpm(['install', '--lockfile-only']);
      log('Generating Cargo lockfile...');
      run('cargo', ['generate-lockfile', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      log('Lockfiles generated. Commit pnpm-lock.yaml and services/calendar-api/Cargo.lock.');
      return;
    }
    case 'install': {
      ensureLockfiles();
      runPnpm(['install', '--frozen-lockfile']);
      run('cargo', ['fetch', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      return;
    }
    case 'dev': {
      ensureSetup();
      ensureLockfiles();
      if (!has('docker') || !has('cargo') || !canRunPnpm()) fail('Local dev requires Docker, Cargo and pnpm (Corepack is optional). Run ./dc doctor.');
      dockerCompose('local', ['up', '-d', 'db']);
      await waitForLocalDatabase();
      const values = envValues();
      const common = { ...process.env, ...values, APP_ENV: 'development', API_HOST: '0.0.0.0', API_PORT: '4100', DATABASE_URL: values.DATABASE_URL, WEB_ORIGIN: 'http://localhost:3000', COOKIE_SECURE: 'false' };
      const processes = [];
      const launch = (name, cmd, cmdArgs, env) => {
        const child = spawn(cmd, cmdArgs, { cwd: ROOT, env, stdio: 'inherit', shell: IS_WINDOWS });
        child.on('error', error => { console.error(`[${name}] ${error.message}`); shutdown(1); });
        child.on('exit', (code, signal) => { if (!stopping) shutdown(code === 0 && !signal ? 0 : (code ?? 1)); });
        processes.push(child);
      };
      let stopping = false;
      const shutdown = code => {
        if (stopping) return;
        stopping = true;
        for (const child of processes) if (!child.killed) child.kill('SIGTERM');
        process.exitCode = code;
        setTimeout(() => process.exit(code), 1500).unref();
      };
      process.on('SIGINT', () => shutdown(0));
      process.on('SIGTERM', () => shutdown(0));
      launch('api', 'cargo', ['run', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml'], common);
      await waitForHttp('http://127.0.0.1:4100/health', 'Local Calendar API', 90_000);
      launch('worker', 'cargo', ['run', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml', '--', '--worker'], common);
      const pm = pnpmCommand();
      launch('web', pm.command, [...pm.prefix, '--filter', '@defcomm/calendar-web', 'dev'], { ...common, NEXT_PUBLIC_API_URL: 'http://localhost:4100' });
      log('Local development is running. Web: http://localhost:3000 · API: http://localhost:4100');
      await new Promise(resolve => { const timer = setInterval(() => { if (stopping) { clearInterval(timer); resolve(); } }, 250); });
      return;
    }
    case 'up': {
      ensureSetup(); ensureLockfiles();
      dockerCompose('local', ['up', '-d', '--build']);
      log('Local Docker stack started. Web: http://localhost:3000 · API: http://localhost:4100');
      return;
    }
    case 'down': dockerCompose('local', ['down']); return;
    case 'down:prod': dockerCompose('production', ['down']); return;
    case 'status': {
      log('--- Local stack ---');
      dockerCompose('local', ['ps']);
      log('--- Production stack (if deployed on this host) ---');
      dockerCompose('production', ['ps']);
      return;
    }
    case 'logs': dockerCompose('local', ['logs', '-f', '--tail=100', ...args]); return;
    case 'logs:prod': dockerCompose('production', ['logs', '-f', '--tail=100', ...args]); return;
    case 'test': {
      ensureLockfiles();
      run('cargo', ['check', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      run('cargo', ['clippy', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml', '--all-targets']);
      run('cargo', ['test', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      runPnpm(['-r', '--if-present', 'typecheck']);
      runPnpm(['-r', '--if-present', 'build']);
      return;
    }
    case 'build': {
      ensureLockfiles();
      runPnpm(['-r', '--if-present', 'build']);
      run('cargo', ['build', '--locked', '--release', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      return;
    }
    case 'health': {
      for (const [label, url] of [['API', 'http://127.0.0.1:4100/health'], ['Web', 'http://127.0.0.1:3000']]) {
        try {
          const response = await fetch(url, { signal: AbortSignal.timeout(5000) });
          log(`${response.ok ? 'PASS' : 'FAIL'}  ${label}: ${url} (${response.status})`);
          if (!response.ok) process.exitCode = 1;
        } catch (error) { log(`FAIL  ${label}: ${error.message}`); process.exitCode = 1; }
      }
      return;
    }
    case 'backup': await backupDatabase('production'); return;
    case 'backup:local': await backupDatabase('local'); return;
    case 'restore': {
      const filename = args[0];
      if (!filename || !existsSync(path.resolve(filename))) fail('Usage: CONFIRM_RESTORE=yes ./dc restore <backup.sql.gz>');
      if (process.env.CONFIRM_RESTORE !== 'yes') fail('Restore is destructive. Re-run with CONFIRM_RESTORE=yes after taking a current backup.');
      ensureSetup();
      const values = envValues();
      const gunzip = spawn('gzip', ['-dc', path.resolve(filename)], { cwd: ROOT });
      const psql = spawn('docker', ['compose', ...PROD_COMPOSE, 'exec', '-T', 'db', 'psql', '-v', 'ON_ERROR_STOP=1', '-U', values.POSTGRES_USER || 'defcomm', '-d', values.POSTGRES_DB || 'defcomm_calendar'], { cwd: ROOT, env: { ...process.env, ...values }, stdio: ['pipe', 'inherit', 'inherit'] });
      gunzip.stdout.pipe(psql.stdin);
      const [g, p] = await Promise.all([new Promise(resolve => gunzip.on('close', resolve)), new Promise(resolve => psql.on('close', resolve))]);
      if (g !== 0 || p !== 0) fail('Database restore failed. Check the PostgreSQL output.');
      log('Database restore completed.');
      return;
    }
    case 'deploy:render': await deployRender(); return;
    case 'deploy:vps': await deployVps(); return;
    default: help(); fail(`Unknown command: ${command}`, 2);
  }
}

main().catch(error => fail(error?.stack ?? String(error)));
