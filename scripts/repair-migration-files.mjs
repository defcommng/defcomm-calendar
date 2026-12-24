#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { readdir, readFile, unlink } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const migrationDir = path.join(root, 'packages', 'database', 'migrations');

function fail(message) {
  console.error(`[migration-repair] ${message}`);
  process.exit(1);
}

function migrationVersion(filename) {
  const match = filename.match(/^(\d+)_.*\.sql$/i);
  return match ? BigInt(match[1]).toString() : null;
}

function sha256(buffer) {
  return createHash('sha256').update(buffer).digest('hex');
}

try {
  const files = (await readdir(migrationDir, { withFileTypes: true }))
    .filter(entry => entry.isFile() && entry.name.toLowerCase().endsWith('.sql'))
    .map(entry => entry.name);

  const byVersion = new Map();
  for (const filename of files) {
    const version = migrationVersion(filename);
    if (version === null) {
      fail(`Unrecognised migration filename: ${filename}. Expected <numeric_version>_<description>.sql.`);
    }
    const group = byVersion.get(version) ?? [];
    group.push(filename);
    byVersion.set(version, group);
  }

  let removed = 0;
  for (const [version, duplicates] of byVersion) {
    if (duplicates.length < 2) continue;

    // The initial project used 001_initial.sql. The updated package renamed the
    // same SQL to 0001_initial.sql. ZIP extraction overlays files and does not
    // delete the old path, leaving two files that SQLx interprets as version 1.
    const legacy = duplicates.find(name => name.toLowerCase() === '001_initial.sql');
    const canonical = duplicates.find(name => name.toLowerCase() === '0001_initial.sql');
    if (version !== '1' || duplicates.length !== 2 || !legacy || !canonical) {
      fail(`Multiple files use migration version ${version}: ${duplicates.join(', ')}. No files were removed; resolve this duplicate manually.`);
    }

    const legacyPath = path.join(migrationDir, legacy);
    const canonicalPath = path.join(migrationDir, canonical);
    const [legacyBytes, canonicalBytes] = await Promise.all([
      readFile(legacyPath),
      readFile(canonicalPath),
    ]);
    if (sha256(legacyBytes) !== sha256(canonicalBytes)) {
      fail(`${legacy} and ${canonical} both use version 1 but have different contents. No files were removed; inspect them manually.`);
    }

    await unlink(legacyPath);
    console.log(`[migration-repair] Removed identical legacy duplicate: packages/database/migrations/${legacy}`);
    removed += 1;
  }

  const remaining = (await readdir(migrationDir, { withFileTypes: true }))
    .filter(entry => entry.isFile() && entry.name.toLowerCase().endsWith('.sql'))
    .map(entry => entry.name);
  const versions = new Map();
  for (const filename of remaining) {
    const version = migrationVersion(filename);
    if (version === null) fail(`Unrecognised migration filename remains: ${filename}`);
    versions.set(version, (versions.get(version) ?? 0) + 1);
  }
  const collisions = [...versions.entries()].filter(([, count]) => count > 1);
  if (collisions.length) fail(`Duplicate migration versions remain: ${collisions.map(([version]) => version).join(', ')}`);

  console.log(removed
    ? '[migration-repair] Migration filenames are now unique. Database contents and SQLx migration history were not modified.'
    : '[migration-repair] No duplicate migration files found. Migration filenames are already unique.');
} catch (error) {
  fail(error?.message ?? String(error));
}
