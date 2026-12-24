#!/usr/bin/env node
import { spawn, spawnSync } from 'node:child_process';
import { chmodSync, createWriteStream, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { randomBytes } from 'node:crypto';
import path from 'node:path';
import { createServer } from 'node:net';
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
function encodeEnvValue(value) {
  const raw = String(value);
  // dotenv-compatible quoting is required for display names and other values
  // containing spaces or comment characters (for example MAIL_FROM_NAME).
  if (/\s|#/.test(raw)) return `"${raw.replaceAll('\\', '\\\\').replaceAll('"', '\\"')}"`;
  return raw;
}
function saveEnv(values) {
  const current = existsSync(ENV_FILE) ? readFileSync(ENV_FILE, 'utf8') : '';
  const lines = current.split(/\r?\n/);
  const updated = new Set();
  const output = lines.map((line) => {
    const match = line.match(/^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=/);
    if (!match || !(match[1] in values)) return line;
    updated.add(match[1]);
    return `${match[1]}=${encodeEnvValue(values[match[1]])}`;
  }).filter((line, index, array) => !(index === array.length - 1 && line === ''));
  for (const [key, value] of Object.entries(values)) if (!updated.has(key)) output.push(`${key}=${encodeEnvValue(value)}`);
  writeFileSync(ENV_FILE, `${output.join('\n')}\n`, { mode: 0o600 });
  chmodSync(ENV_FILE, 0o600);
}
function run(command, args, options = {}) {
  const result = spawnSync(command, args, { cwd: ROOT, stdio: 'inherit', env: options.env ?? process.env, shell: options.shell ?? (IS_WINDOWS && !path.isAbsolute(command)) });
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
  // npm ships with Node.js. Prefer this over Corepack because Windows Corepack
  // shims can point at stale pnpm cache paths even when `corepack` is present.
  if (has('npm')) return { command: 'npm', prefix: ['exec', '--yes', `--package=pnpm@${PNPM_VERSION}`, '--', 'pnpm'] };
  if (has('corepack')) return { command: 'corepack', prefix: ['pnpm'] };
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
  for (const key of ['POSTGRES_PASSWORD', 'WEBHOOK_ENCRYPTION_KEY', 'SESSION_ENCRYPTION_KEY']) {
    if (!values[key] || values[key].includes('generated-by-dc-setup')) fail(`${key} is not configured. Run ./dc setup.`);
  }
}
const CARGO_MANIFEST = 'services/calendar-api/Cargo.toml';
const CARGO_LOCK = path.join(ROOT, 'services/calendar-api/Cargo.lock');

function cargoMetadata({ locked = false } = {}) {
  const args = ['metadata', '--format-version', '1', '--manifest-path', CARGO_MANIFEST];
  if (locked) args.push('--locked');
  return spawnSync('cargo', args, {
    cwd: ROOT,
    encoding: 'utf8',
    stdio: ['ignore', 'ignore', 'pipe'],
    shell: IS_WINDOWS,
  });
}

function ensureCargoLockfileCurrent({ repair = false } = {}) {
  if (!has('cargo')) fail('Cargo is required to validate the Rust dependency lockfile. Install the pinned Rust toolchain first.');

  const current = existsSync(CARGO_LOCK) ? cargoMetadata({ locked: true }) : null;
  if (current?.status === 0) return;

  const reason = current?.stderr || 'Cargo.lock is missing.';
  const lockMismatch = !current || /cannot update the lock file|lock file .* because --locked|lockfile.*(needs?|must).*update/i.test(reason);
  if (!lockMismatch) {
    fail(`Cargo could not validate dependency resolution.
${reason.trim()}`);
  }
  if (!repair) {
    fail(`Rust dependencies changed and Cargo.lock is not synchronized. Run ./dc lock, review services/calendar-api/Cargo.lock, and commit it.
${reason.trim()}`);
  }

  log('Cargo.toml and Cargo.lock are out of sync. Refreshing the lockfile with Cargo while preserving compatible existing resolutions...');
  // `cargo metadata` without --locked lets Cargo perform the minimal required
  // lockfile update. `cargo generate-lockfile` would unnecessarily re-resolve
  // every compatible dependency to the newest available version.
  const refreshed = cargoMetadata({ locked: false });
  if (refreshed.status !== 0) {
    fail(`Could not refresh Cargo.lock. Check crates.io connectivity and try ./dc lock.
${refreshed.stderr?.trim() || 'Cargo metadata failed.'}`);
  }
  const verified = cargoMetadata({ locked: true });
  if (verified.status !== 0) {
    fail(`Cargo.lock is still out of sync after refresh. Run ./dc lock and inspect the Cargo output.
${verified.stderr?.trim() || 'Cargo metadata validation failed.'}`);
  }
  log('Cargo.lock refreshed successfully. Review and commit services/calendar-api/Cargo.lock with the manifest changes.');
}

function ensureLockfiles({ repairCargo = false } = {}) {
  if (!existsSync(path.join(ROOT, 'pnpm-lock.yaml'))) {
    fail('Missing pnpm-lock.yaml. Run ./dc lock and commit the generated workspace lockfile.');
  }
  ensureCargoLockfileCurrent({ repair: repairCargo });
}
function localDatabaseUrl(values) {
  // The local Docker database is published on 5433 by default because 5432
  // is commonly occupied/reserved on Windows. Do not reuse a stale 5432 URL
  // generated by an earlier setup run.
  const user = values.POSTGRES_USER || 'defcomm';
  const password = values.POSTGRES_PASSWORD;
  const database = values.POSTGRES_DB || 'defcomm_calendar';
  const port = values.LOCAL_DB_PORT || '5433';
  const parsedPort = Number(port);
  if (!Number.isInteger(parsedPort) || parsedPort < 1 || parsedPort > 65535) {
    fail('LOCAL_DB_PORT must be a valid TCP port between 1 and 65535.');
  }
  const url = new URL('postgres://localhost');
  url.username = user;
  url.password = password;
  url.port = String(parsedPort);
  url.pathname = `/${database}`;
  return url.toString();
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
  typecheck          Typecheck web and SDK packages in dependency order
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

async function assertPortAvailable(port, label) {
  await new Promise((resolve, reject) => {
    const server = createServer();
    server.once('error', error => {
      reject(new Error(`${label} port ${port} is unavailable (${error.code || error.message}). Stop any previous DefComm Calendar process or change the corresponding local port.`));
    });
    server.listen(port, '127.0.0.1', () => server.close(resolve));
  }).catch(error => fail(error.message));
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
  if (String(values.MAIL_ENABLED).toLowerCase() !== 'true' || !values.RESEND_API_KEY) fail('Production deployment requires MAIL_ENABLED=true and RESEND_API_KEY. Use a Resend sending-only API key restricted to your verified sender domain.');
  if (!has('docker')) fail('Docker is required. Install Docker Engine and the Compose v2 plugin first.');
  const deployEnv = {
    ...process.env,
    ...values,
    APP_ENV: 'production',
    COOKIE_SECURE: 'true',
    COOKIE_SAME_SITE: 'lax',
    WEB_ORIGIN: `https://${values.WEB_DOMAIN}`,
    CALENDAR_WEB_BASE_URL: `https://${values.WEB_DOMAIN}`,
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
      const pnpmLockMissing = !existsSync(path.join(ROOT, 'pnpm-lock.yaml'));
      if (pnpmLockMissing) run(process.execPath, [path.join(ROOT, 'scripts/dc.mjs'), 'lock']);
      else ensureCargoLockfileCurrent({ repair: true });
      run(process.execPath, [path.join(ROOT, 'scripts/dc.mjs'), 'install']);
      run(process.execPath, [path.join(ROOT, 'scripts/dc.mjs'), 'doctor']);
      return;
    }
    case 'setup': {
      if (!existsSync(path.join(ROOT, '.env.example'))) fail('.env.example is missing.');
      if (!existsSync(ENV_FILE)) writeFileSync(ENV_FILE, readFileSync(path.join(ROOT, '.env.example')), { mode: 0o600 });
      const templateValues = parseEnv(readFileSync(path.join(ROOT, '.env.example'), 'utf8'));
      const values = envValues();
      // Add newly introduced defaults to existing .env files, but never replace
      // a user-supplied value or secret while upgrading this repository.
      for (const [key, value] of Object.entries(templateValues)) {
        if (!(key in values)) values[key] = value;
      }
      const generated = {
        POSTGRES_PASSWORD: randomBytes(32).toString('hex'),
        WEBHOOK_ENCRYPTION_KEY: randomBytes(32).toString('base64'),
        SESSION_ENCRYPTION_KEY: randomBytes(32).toString('base64'),
      };
      for (const [key, value] of Object.entries(generated)) {
        if (!values[key] || values[key].includes('generated-by-dc-setup')) values[key] = value;
      }
      const user = values.POSTGRES_USER || 'defcomm';
      const db = values.POSTGRES_DB || 'defcomm_calendar';
      if (!values.DATABASE_URL || values.DATABASE_URL.includes('generated-by-dc-setup')) {
        values.DATABASE_URL = `postgres://${user}:${values.POSTGRES_PASSWORD}@localhost:${values.LOCAL_DB_PORT || '5433'}/${db}`;
      }
      saveEnv(values);
      log('Local .env created/updated with cryptographically random secrets. Existing non-placeholder secrets were preserved.');
      log('Keep .env private. The supplied archive contained a populated .env; rotate any credentials that were previously used from that archive.');
      return;
    }
    case 'doctor': {
      const cargoAvailable = has('cargo');
      const cargoLockExists = existsSync(CARGO_LOCK);
      const cargoLockCurrent = cargoAvailable && cargoLockExists && cargoMetadata({ locked: true }).status === 0;
      const checks = [
        ['Node.js 22.16+', (() => { const [major, minor] = process.versions.node.split('.').map(Number); return major > 22 || (major === 22 && minor >= 16); })()],
        ['Docker CLI', has('docker')],
        ['Docker Compose v2', hasDockerCompose()],
        ['Cargo', cargoAvailable],
        [`pnpm ${PNPM_VERSION} (direct, Corepack or npm fallback)`, canRunPnpm()],
        ['.env configured', existsSync(ENV_FILE)],
        ['pnpm lockfile', existsSync(path.join(ROOT, 'pnpm-lock.yaml'))],
        ['Cargo lockfile synchronized with Cargo.toml', cargoLockCurrent],
      ];
      let failed = false;
      for (const [label, okay] of checks) {
        log(`${okay ? 'PASS' : 'WARN'}  ${label}`);
        if (!okay && ['Node.js 22.16+'].includes(label)) failed = true;
      }
      if (!existsSync(ENV_FILE)) log('Next step: ./dc setup');
      if (!existsSync(path.join(ROOT, 'pnpm-lock.yaml')) || !cargoLockCurrent) log('Next step: ./dc lock (requires npm/crates.io registry access and Cargo). Local ./dc dev and ./dc test can also refresh a stale Cargo.lock automatically.');
      if (failed) process.exit(1);
      return;
    }
    case 'lock': {
      log('Generating pnpm lockfile...');
      runPnpm(['install', '--lockfile-only']);
      log('Generating Cargo lockfile...');
      const cargoLock = cargoMetadata({ locked: false });
      if (cargoLock.status !== 0) fail(`Cargo could not resolve dependencies. Check crates.io connectivity.\n${cargoLock.stderr?.trim() || ''}`);
      ensureCargoLockfileCurrent({ repair: false });
      log('Lockfiles generated and validated. Commit pnpm-lock.yaml and services/calendar-api/Cargo.lock.');
      return;
    }
    case 'install': {
      ensureLockfiles({ repairCargo: true });
      runPnpm(['install', '--frozen-lockfile']);
      run('cargo', ['fetch', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      return;
    }
    case 'dev': {
      ensureSetup();
      ensureLockfiles({ repairCargo: true });
      if (!has('docker') || !has('cargo')) fail('Local dev requires Docker and Cargo. Run ./dc doctor.');

      // A previous interrupted pnpm install can leave Next present without its
      // peer/runtime packages linked. Repair the workspace once before launch.
      const webDir = path.join(ROOT, 'apps', 'web');
      const nextCli = path.join(webDir, 'node_modules', 'next', 'dist', 'bin', 'next');
      const missingWebPackages = [
        ['Next.js', path.join(webDir, 'node_modules', 'next', 'package.json')],
        ['React', path.join(webDir, 'node_modules', 'react', 'package.json')],
        ['React DOM', path.join(webDir, 'node_modules', 'react-dom', 'package.json')],
      ].filter(([, packageJson]) => !existsSync(packageJson)).map(([name]) => name);
      if (missingWebPackages.length) {
        log(`Web dependencies are incomplete (${missingWebPackages.join(', ')}). Installing the locked workspace dependencies...`);
        runPnpm(['install', '--frozen-lockfile']);
      }
      if (!existsSync(nextCli)
        || !existsSync(path.join(webDir, 'node_modules', 'react', 'package.json'))
        || !existsSync(path.join(webDir, 'node_modules', 'react-dom', 'package.json'))) {
        fail('Next.js, React or React DOM is still missing after installation. Run ./dc install and inspect the pnpm output.');
      }

      const values = envValues();
      const databaseUrl = localDatabaseUrl(values);
      await assertPortAvailable(4100, 'Calendar API');
      await assertPortAvailable(3000, 'Calendar web');
      dockerCompose('local', ['up', '-d', 'db']);
      await waitForLocalDatabase();
      const common = {
        ...process.env,
        ...values,
        APP_ENV: 'development',
        API_HOST: '0.0.0.0',
        API_PORT: '4100',
        DATABASE_URL: databaseUrl,
        WEB_ORIGIN: 'http://localhost:3000',
        COOKIE_SECURE: 'false',
      };
      log(`Using local PostgreSQL at 127.0.0.1:${values.LOCAL_DB_PORT || '5433'} (container port 5432).`);

      // Compile the shared Rust binary once. Running `cargo run` separately for
      // API and worker caused competing Cargo build locks on Windows and repeated
      // compilation. The API applies migrations; the worker starts only after
      // the API health check succeeds.
      log('Building Calendar API and worker once...');
      run('cargo', ['build', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      const binaryName = process.platform === 'win32' ? 'calendar-api.exe' : 'calendar-api';
      const serverBinary = path.join(ROOT, 'services', 'calendar-api', 'target', 'debug', binaryName);
      if (!existsSync(serverBinary)) fail(`Rust executable was not created at ${serverBinary}.`);

      const processes = [];
      let stopping = false;
      const shutdown = code => {
        if (stopping) return;
        stopping = true;
        for (const child of processes) if (!child.killed) child.kill('SIGTERM');
        process.exitCode = code;
        setTimeout(() => process.exit(code), 1500).unref();
      };
      const launch = (name, cmd, cmdArgs, env, cwd = ROOT) => {
        const child = spawn(cmd, cmdArgs, {
          cwd,
          env,
          stdio: 'inherit',
          // Absolute executable paths (node.exe or calendar-api.exe) must not
          // pass through cmd.exe, which breaks paths containing Program Files.
          shell: IS_WINDOWS && !path.isAbsolute(cmd),
        });
        child.on('error', error => { console.error(`[${name}] ${error.message}`); shutdown(1); });
        child.on('exit', (code, signal) => {
          if (!stopping) shutdown(code === 0 && !signal ? 0 : (code ?? 1));
        });
        processes.push(child);
      };
      process.on('SIGINT', () => shutdown(0));
      process.on('SIGTERM', () => shutdown(0));

      launch('api', serverBinary, [], common);
      try {
        await waitForHttp('http://127.0.0.1:4100/health', 'Local Calendar API', 90_000);
      } catch (error) {
        shutdown(1);
        throw error;
      }
      launch('worker', serverBinary, ['--worker'], common);
      // Next resolves React/React DOM relative to its project working directory.
      // Starting the CLI from the monorepo root made it miss apps/web dependencies.
      launch('web', process.execPath, [nextCli, 'dev', '-p', '3000'], {
        ...common,
        NEXT_PUBLIC_API_URL: 'http://localhost:4100',
      }, webDir);
      log('Local development is running. Web: http://localhost:3000 · API: http://localhost:4100');
      await new Promise(resolve => {
        const timer = setInterval(() => {
          if (stopping) { clearInterval(timer); resolve(); }
        }, 250);
      });
      return;
    }
    case 'up': {
      ensureSetup(); ensureLockfiles({ repairCargo: true });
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
    case 'typecheck': {
      ensureLockfiles({ repairCargo: true });
      const diagnosticEnv = { ...process.env, CI: 'true' };
      log('Typechecking the web application (full compiler diagnostics enabled)...');
      runPnpm(['--filter', '@defcomm/calendar-web', 'typecheck'], { env: diagnosticEnv });
      log('Typechecking the core TypeScript SDK...');
      runPnpm(['--filter', '@defcomm/calendar-sdk', 'typecheck'], { env: diagnosticEnv });
      log('Typechecking the React SDK (its core SDK dependency is built first)...');
      runPnpm(['--filter', '@defcomm/calendar-react', 'typecheck'], { env: diagnosticEnv });
      log('All workspace TypeScript checks passed.');
      return;
    }
    case 'test': {
      ensureLockfiles({ repairCargo: true });
      run('cargo', ['check', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      run('cargo', ['clippy', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml', '--all-targets']);
      run('cargo', ['test', '--locked', '--manifest-path', 'services/calendar-api/Cargo.toml']);
      run(process.execPath, [path.join(ROOT, 'scripts/dc.mjs'), 'typecheck']);
      runPnpm(['--filter', '@defcomm/calendar-sdk', 'build']);
      runPnpm(['--filter', '@defcomm/calendar-react', 'build']);
      runPnpm(['--filter', '@defcomm/calendar-web', 'build']);
      return;
    }
    case 'build': {
      ensureLockfiles({ repairCargo: true });
      runPnpm(['--filter', '@defcomm/calendar-sdk', 'build']);
      runPnpm(['--filter', '@defcomm/calendar-react', 'build']);
      runPnpm(['--filter', '@defcomm/calendar-web', 'build']);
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
