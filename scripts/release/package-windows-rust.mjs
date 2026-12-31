#!/usr/bin/env node
// Packages a built checkout as the Windows zip of the Rust server, its service
// and the native desktop app: the Windows counterpart of package-rust.sh. It
// packages existing artefacts only. Run on Windows, after:
//   RUNE_WEB_OUT=dist/renderer bash ui/scripts/build-web.sh
//   cargo build --release --locked -p patterm-server -p patterm-host -p patterm-mcp-shim -p patterm-service
//   cargo build --release --locked --manifest-path ui/Cargo.toml -p patterm-ui --bin patterm-ui
// Usage: node scripts/release/package-windows-rust.mjs --version VERSION --repo OWNER/NAME --out DIR [--profile release|debug] [--with-browser-engine]
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { brandWindowsExecutable } from './brand-windows.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const USAGE = 'Usage: package-windows-rust.mjs --version VERSION --repo OWNER/NAME --out DIR [--profile release|debug] [--with-browser-engine]';
// Shiki's GPL-3.0 grammars and theme must stay out of releases (see package-rust.sh).
const GPL_SHIKI = /\\?"name\\?"\s*:\s*\\?"(ada|gnuplot|nginx|racket|aurora-x)\\?"/;

const options = parseArgs(process.argv.slice(2));
const profile = options.profile ?? 'release';
if (process.platform !== 'win32') fail('package the Windows release on Windows, whose tar writes zip archives');
if (!/^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$/.test(options.version ?? '')) fail('--version must be a semantic version without a leading v');
if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(options.repo ?? '')) fail('--repo must be OWNER/NAME');
if (!options.out) fail('--out is required');
if (!['release', 'debug'].includes(profile)) fail('--profile must be release or debug');
const BINARIES = {
  'patterm-server.exe': `target/${profile}`,
  'patterm-host.exe': `target/${profile}`,
  'patterm-mcp.exe': `target/${profile}`,
  'patterm-service.exe': `target/${profile}`,
  'patterm-ui.exe': `ui/target/${profile}`
};

const renderer = path.join(ROOT, 'dist', 'renderer');
for (const file of ['index.html', 'app_bg.wasm']) {
  if (!fs.existsSync(path.join(renderer, file))) fail(`dist/renderer/${file} is missing; build the web client first`);
}
for (const entry of fs.readdirSync(renderer, { recursive: true, withFileTypes: true })) {
  const file = path.join(entry.parentPath, entry.name);
  if (!entry.isFile() && !entry.isDirectory()) fail(`the renderer contains an unsupported member: ${file}`);
  if (entry.isFile() && /\.(m?js|json)$/.test(entry.name) && GPL_SHIKI.test(fs.readFileSync(file, 'utf8'))) {
    fail(`the renderer build includes a GPL-3.0 Shiki grammar or theme: ${file}`);
  }
}
for (const [name, directory] of Object.entries(BINARIES)) requireX64(path.join(ROOT, directory, name));
const browserEngineBundle = path.join(ROOT, 'crates', 'patterm-browser-engine', 'target', 'bundle');
const browserEngineExe = path.join(browserEngineBundle, 'patterm-browser-engine.exe');
const includeBrowserEngine = fs.existsSync(browserEngineExe);
if (options.withBrowserEngine && !includeBrowserEngine) {
  fail('missing crates/patterm-browser-engine/target/bundle/patterm-browser-engine.exe; run scripts/build-browser-engine.sh first');
}
if (includeBrowserEngine) {
  requireX64(browserEngineExe);
  requireX64(path.join(browserEngineBundle, 'libcef.dll'));
}

const name = `patterm-${options.version}-windows-x64`;
const out = path.resolve(options.out);
const stage = path.join(out, name);
const zip = path.join(out, `${name}.zip`);
for (const existing of [stage, zip, `${zip}.sha256`]) if (fs.existsSync(existing)) fail(`refusing to overwrite ${existing}`);
fs.mkdirSync(path.join(stage, 'target', 'release'), { recursive: true });
fs.mkdirSync(path.join(stage, 'scripts'));
fs.cpSync(renderer, path.join(stage, 'dist', 'renderer'), { recursive: true });
for (const [file, directory] of Object.entries(BINARIES)) fs.copyFileSync(path.join(ROOT, directory, file), path.join(stage, 'target', 'release', file));
if (includeBrowserEngine) {
  fs.cpSync(browserEngineBundle, path.join(stage, 'target', 'release', 'browser-engine'), { recursive: true });
}
// Rust links no icon or version. Explorer, the taskbar and the Start menu show them.
const app = path.join(stage, 'target', 'release', 'patterm-ui.exe');
fs.writeFileSync(app, brandWindowsExecutable(fs.readFileSync(app),
  fs.readFileSync(path.join(ROOT, 'public', 'icons', 'icon.ico')), options.version, 'patterm-ui.exe'));
for (const file of ['LICENSE', 'THIRD_PARTY_NOTICES.md']) fs.copyFileSync(path.join(ROOT, file), path.join(stage, file));

// The installed copy carries the key and installer later updates trust.
const keyFile = path.join(ROOT, 'scripts', 'release', 'minisign.pub');
const key = fs.readFileSync(keyFile, 'utf8').split(/\r?\n/)[1] ?? '';
if (!/^[A-Za-z0-9+/]{56}$/.test(key)) fail('scripts/release/minisign.pub has no minisign public key');
const installer = fs.readFileSync(path.join(ROOT, 'scripts', 'release', 'install-rust.ps1'), 'utf8')
  .replaceAll('@PATTERM_REPO@', options.repo).replaceAll('@MINISIGN_PUBLIC_KEY@', key);
fs.copyFileSync(keyFile, path.join(stage, 'scripts', 'minisign.pub'));
fs.writeFileSync(path.join(stage, 'scripts', 'install-release.ps1'), installer);

fs.writeFileSync(path.join(stage, 'BUILD'), [
  `version=${options.version}`,
  `commit=${git('rev-parse', 'HEAD')}`,
  ...(git('status', '--porcelain') ? ['dirty=true'] : []),
  `built_at=${new Date().toISOString().replace(/\.\d+Z$/, 'Z')}`,
  ''
].join('\n'));

// Windows' own bsdtar: Git's GNU tar, which may come first on PATH, can't write zips.
execFileSync(path.join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe'), ['-a', '-cf', zip, '-C', out, name], { stdio: 'inherit' });
fs.writeFileSync(`${zip}.sha256`, `${createHash('sha256').update(fs.readFileSync(zip)).digest('hex')}  ${path.basename(zip)}\n`);
fs.rmSync(stage, { recursive: true, force: true });
fs.writeFileSync(path.join(out, 'install.ps1'), installer);
console.log(zip);

// The machine field of a PE file's header.
function requireX64(file) {
  if (!fs.existsSync(file)) fail(`missing ${path.relative(ROOT, file)}; build the Rust binaries first`);
  const bytes = fs.readFileSync(file);
  const header = bytes.length > 0x40 ? bytes.readUInt32LE(0x3c) : bytes.length;
  if (header + 6 > bytes.length || bytes.toString('latin1', header, header + 4) !== 'PE\0\0' || bytes.readUInt16LE(header + 4) !== 0x8664) {
    fail(`${path.relative(ROOT, file)} is not an x64 Windows program`);
  }
}

function parseArgs(args) {
  const parsed = {};
  for (let index = 0; index < args.length; ) {
    if (args[index] === '--with-browser-engine') {
      parsed.withBrowserEngine = true;
      index += 1;
      continue;
    }
    const key = { '--version': 'version', '--repo': 'repo', '--out': 'out', '--profile': 'profile' }[args[index]];
    if (!key || args[index + 1] === undefined) fail(USAGE);
    parsed[key] = args[index + 1];
    index += 2;
  }
  return parsed;
}

function git(...args) {
  return execFileSync('git', ['-C', ROOT, ...args], { encoding: 'utf8' }).trim();
}

function fail(message) {
  console.error(`error: ${message}`);
  process.exit(1);
}
