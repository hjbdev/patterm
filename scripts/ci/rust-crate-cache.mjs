#!/usr/bin/env node
// Per-crate content-hash cache manager for Cargo target directories.
//
// `save <workspaceDir>`:
//   Prunes large leaf crates, test/binary executables, incremental data, and
//   examples from `<workspaceDir>/target`, keeps library `.rlib`/`.rmeta`
//   artefacts for upstream workspace & vendored crates, and records exact
//   SHA-256 digests of each tracked crate's inputs in
//   `<workspaceDir>/target/.patterm-crate-hashes.json`.
//
// `restore <workspaceDir>`:
//   Recomputes SHA-256 digests after git checkout. For every tracked crate
//   whose digest matches the saved cache (and whose workspace manifest/lock
//   also match), rewinds its files' mtimes to epoch 2000 so Cargo skips
//   recompiling it. For any crate whose digest changed, removes its cached
//   `build/<crate>` artefacts so Cargo rebuilds it cleanly.
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const REWIND_EPOCH = 946684800; // 2000-01-01T00:00:00Z

// Leaf crates are pruned completely on save (they change most often and produce
// the largest artefacts). Upstream workspace & vendored crates keep their
// library `.rlib`/`.rmeta` units while pruning any binary/test executables.
const LEAF_CRATES = new Set(['patterm-server', 'patterm-ui']);

const LIBRARY_EXTS = new Set(['.rlib', '.rmeta', '.d', '.so', '.dylib', '.dll', '.a', '.lib', '.pdb', '.exp', '.def']);
const WORKSPACE_PREFIX = /^patterm[-_]/;
const LEGACY_WORKSPACE_DEPS = /^(lib)?patterm_/;
const WORKSPACE_TEST_BINS = /^(contract|mcp_proxy|acp_driver|claude_driver|claude_protocol|codex_driver|opencode_driver|hub|oauth|tokens|bridge|socket_host|stdio_shutdown|windows_job)-/;

// Exact input files/directories per cached upstream crate (relative to repo root).
// Every `include_str!`/`include_bytes!` or test-fixture path read outside the
// crate directory must be listed here so edits always bust the crate's hash.
const ROOT_CRATES = {
  alacritty_terminal: ['crates/patterm-terminal/vendor/alacritty_terminal'],
  'patterm-protocol': ['crates/patterm-protocol'],
  'patterm-platform': ['crates/patterm-platform'],
  'patterm-terminal': ['crates/patterm-terminal/Cargo.toml', 'crates/patterm-terminal/src'],
  'patterm-history': ['crates/patterm-history'],
  'patterm-mcp-client': ['crates/patterm-mcp-client/Cargo.toml', 'crates/patterm-mcp-client/src'],
  'patterm-harness': ['crates/patterm-harness/Cargo.toml', 'crates/patterm-harness/src', 'tests/fixtures'],
  'patterm-mcp-shim': ['crates/patterm-mcp-shim/Cargo.toml', 'crates/patterm-mcp-shim/src'],
  'patterm-service': ['crates/patterm-service'],
  'patterm-host': ['crates/patterm-host'],
};

const UI_CRATES = {
  'patterm-protocol': ['crates/patterm-protocol'],
  'patterm-sync': ['ui/crates/patterm-sync'],
};

const [, , command, workspaceArg = '.'] = process.argv;
if (!['hash', 'save', 'restore'].includes(command)) {
  console.error('Usage: node scripts/ci/rust-crate-cache.mjs <hash|save|restore> [workspaceDir]');
  process.exit(1);
}

const workspaceDir = path.resolve(REPO_ROOT, workspaceArg);
const isUi = path.relative(REPO_ROOT, workspaceDir).replace(/\\/g, '/') === 'ui';
const targetDir = path.join(workspaceDir, 'target');
const manifestFile = path.join(targetDir, '.patterm-crate-hashes.json');
const crateInputs = isUi ? UI_CRATES : ROOT_CRATES;
const workspaceFiles = isUi
  ? ['ui/Cargo.toml', 'ui/Cargo.lock', 'Cargo.toml']
  : ['Cargo.toml', 'Cargo.lock'];

function collectFiles(relPaths) {
  const out = [];
  for (const rel of relPaths) {
    const abs = path.join(REPO_ROOT, rel);
    if (!fs.existsSync(abs)) continue;
    const stat = fs.statSync(abs);
    if (stat.isFile()) {
      out.push(abs);
    } else if (stat.isDirectory()) {
      for (const entry of fs.readdirSync(abs, { recursive: true, withFileTypes: true })) {
        if (entry.isFile()) out.push(path.join(entry.parentPath, entry.name));
      }
    }
  }
  out.sort();
  return out;
}

function hashFiles(files) {
  const hash = createHash('sha256');
  for (const file of files) {
    const rel = path.relative(REPO_ROOT, file).replace(/\\/g, '/');
    hash.update(rel);
    hash.update('\0');
    hash.update(fs.readFileSync(file));
    hash.update('\0');
  }
  return hash.digest('hex');
}

function forEachProfile(fn) {
  if (!fs.existsSync(targetDir) || !fs.statSync(targetDir).isDirectory()) return;
  for (const profile of ['debug', 'release']) fn(path.join(targetDir, profile));
  for (const entry of fs.readdirSync(targetDir, { withFileTypes: true })) {
    if (!entry.isDirectory() || entry.name === 'debug' || entry.name === 'release') continue;
    for (const profile of ['debug', 'release']) fn(path.join(targetDir, entry.name, profile));
  }
}

function unitHasExecutable(unitDir) {
  const outDir = path.join(unitDir, 'out');
  if (!fs.existsSync(outDir) || !fs.statSync(outDir).isDirectory()) return false;
  for (const entry of fs.readdirSync(outDir, { withFileTypes: true })) {
    if (!entry.isFile()) continue;
    const ext = path.extname(entry.name);
    // Any `.exe` or extensionless file in out/ is a compiled binary or test harness.
    if (ext === '.exe' || ext === '' || !LIBRARY_EXTS.has(ext)) return true;
  }
  return false;
}

if (command === 'hash') {
  const digest = createHash('sha256');
  for (const name of Object.keys(crateInputs).sort()) {
    digest.update(name);
    digest.update('\0');
    digest.update(hashFiles(collectFiles(crateInputs[name])));
    digest.update('\0');
  }
  console.log(digest.digest('hex').slice(0, 16));
} else if (command === 'save') {
  let removed = 0;
  const rm = (p) => {
    fs.rmSync(p, { recursive: true, force: true });
    removed += 1;
  };

  forEachProfile((profileDir) => {
    if (!fs.existsSync(profileDir) || !fs.statSync(profileDir).isDirectory()) return;

    for (const dir of ['incremental', 'examples']) {
      const full = path.join(profileDir, dir);
      if (fs.existsSync(full)) rm(full);
    }

    const buildDir = path.join(profileDir, 'build');
    if (fs.existsSync(buildDir) && fs.statSync(buildDir).isDirectory()) {
      for (const entry of fs.readdirSync(buildDir, { withFileTypes: true })) {
        if (!entry.isDirectory()) continue;
        const crateDir = path.join(buildDir, entry.name);
        if (LEAF_CRATES.has(entry.name)) {
          rm(crateDir);
          continue;
        }
        if (entry.name in crateInputs) {
          // Keep library rlib/rmeta units; remove binary/test units (both out/ and fingerprint/).
          for (const unit of fs.readdirSync(crateDir, { withFileTypes: true })) {
            if (!unit.isDirectory()) continue;
            const unitDir = path.join(crateDir, unit.name);
            if (unitHasExecutable(unitDir)) rm(unitDir);
          }
        }
      }
    }

    // Legacy Cargo layout safety: remove leaf/test binaries in deps/.
    const depsDir = path.join(profileDir, 'deps');
    if (fs.existsSync(depsDir) && fs.statSync(depsDir).isDirectory()) {
      for (const entry of fs.readdirSync(depsDir, { withFileTypes: true })) {
        if (LEGACY_WORKSPACE_DEPS.test(entry.name) || WORKSPACE_TEST_BINS.test(entry.name)) {
          rm(path.join(depsDir, entry.name));
        }
      }
    }

    // Remove top-level compiled binaries in <profile>/.
    for (const entry of fs.readdirSync(profileDir, { withFileTypes: true })) {
      if (entry.isFile() && WORKSPACE_PREFIX.test(entry.name)) rm(path.join(profileDir, entry.name));
    }
  });

  if (fs.existsSync(targetDir)) {
    const crates = {};
    for (const [name, relPaths] of Object.entries(crateInputs)) {
      crates[name] = hashFiles(collectFiles(relPaths));
    }
    const payload = {
      version: 1,
      workspace: hashFiles(collectFiles(workspaceFiles)),
      crates,
    };
    fs.writeFileSync(manifestFile, JSON.stringify(payload, null, 2) + '\n');
  }
  console.log(`Pruned ${removed} artefact entries and recorded ${Object.keys(crateInputs).length} crate hashes in ${path.relative(REPO_ROOT, targetDir) || 'target'}.`);
} else {
  if (!fs.existsSync(manifestFile)) {
    console.log(`No crate hash manifest at ${path.relative(REPO_ROOT, manifestFile)}; skipping mtime restoration.`);
    process.exit(0);
  }
  const saved = JSON.parse(fs.readFileSync(manifestFile, 'utf8'));
  const wsFiles = collectFiles(workspaceFiles);
  const wsMatch = saved.workspace === hashFiles(wsFiles);
  if (!wsMatch) {
    console.log('Workspace manifest/lockfile changed; keeping checkout mtimes for all local crates.');
    process.exit(0);
  }
  for (const file of wsFiles) fs.utimesSync(file, REWIND_EPOCH, REWIND_EPOCH);

  const matched = [];
  const changed = [];
  for (const [name, relPaths] of Object.entries(crateInputs)) {
    const files = collectFiles(relPaths);
    if (saved.crates?.[name] && saved.crates[name] === hashFiles(files)) {
      for (const file of files) fs.utimesSync(file, REWIND_EPOCH, REWIND_EPOCH);
      matched.push(name);
    } else {
      changed.push(name);
      forEachProfile((profileDir) => {
        const crateDir = path.join(profileDir, 'build', name);
        if (fs.existsSync(crateDir)) fs.rmSync(crateDir, { recursive: true, force: true });
      });
    }
  }
  console.log(`Restored mtimes for ${matched.length} unchanged crates (${matched.join(', ') || 'none'}); rebuilding ${changed.length} changed crates (${changed.join(', ') || 'none'}).`);
}
