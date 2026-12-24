#!/usr/bin/env node
// Removes Patterm's own compiled workspace crates, binaries, and incremental
// artefacts from Cargo target directories before saving a dependency-only CI
// cache. Third-party dependency artefacts stay intact so Cargo only recompiles
// Patterm's own crates on restore.
import fs from 'node:fs';
import path from 'node:path';

const WORKSPACE_PREFIX = /^patterm[-_]/;
const WORKSPACE_TEST_BINS = /^(contract|mcp_proxy|acp_driver|claude_driver|claude_protocol|codex_driver|opencode_driver|hub|oauth|tokens|bridge|socket_host|stdio_shutdown|windows_job)-/;
const LEGACY_WORKSPACE_DEPS = /^(lib)?patterm_/;

const targets = process.argv.slice(2);
if (!targets.length) targets.push('target');

let removed = 0;

function rm(entryPath) {
  fs.rmSync(entryPath, { recursive: true, force: true });
  removed += 1;
}

function pruneProfile(profileDir) {
  if (!fs.existsSync(profileDir) || !fs.statSync(profileDir).isDirectory()) return;

  for (const dir of ['incremental', 'examples']) {
    const full = path.join(profileDir, dir);
    if (fs.existsSync(full)) rm(full);
  }

  // Cargo 1.100+ stores per-crate outputs under <profile>/build/<crate>/<hash>.
  const buildDir = path.join(profileDir, 'build');
  if (fs.existsSync(buildDir) && fs.statSync(buildDir).isDirectory()) {
    for (const entry of fs.readdirSync(buildDir, { withFileTypes: true })) {
      if (WORKSPACE_PREFIX.test(entry.name)) rm(path.join(buildDir, entry.name));
    }
  }

  // Legacy Cargo layout safety: remove workspace crates and integration test binaries in deps/.
  const depsDir = path.join(profileDir, 'deps');
  if (fs.existsSync(depsDir) && fs.statSync(depsDir).isDirectory()) {
    for (const entry of fs.readdirSync(depsDir, { withFileTypes: true })) {
      if (LEGACY_WORKSPACE_DEPS.test(entry.name) || WORKSPACE_TEST_BINS.test(entry.name)) {
        rm(path.join(depsDir, entry.name));
      }
    }
  }

  // Remove top-level workspace binaries and dep-info files directly in <profile>/.
  for (const entry of fs.readdirSync(profileDir, { withFileTypes: true })) {
    if (entry.isFile() && WORKSPACE_PREFIX.test(entry.name)) {
      rm(path.join(profileDir, entry.name));
    }
  }
}

for (const target of targets) {
  if (!fs.existsSync(target) || !fs.statSync(target).isDirectory()) continue;
  pruneProfile(path.join(target, 'debug'));
  pruneProfile(path.join(target, 'release'));
  // Cross-compilation targets live under target/<triple>/<profile>.
  for (const entry of fs.readdirSync(target, { withFileTypes: true })) {
    if (!entry.isDirectory() || entry.name === 'debug' || entry.name === 'release') continue;
    pruneProfile(path.join(target, entry.name, 'debug'));
    pruneProfile(path.join(target, entry.name, 'release'));
  }
}

console.log(`Pruned ${removed} workspace artefact entries from ${targets.join(', ')}.`);
