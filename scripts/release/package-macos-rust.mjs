#!/usr/bin/env node
// Packages a built checkout as the macOS zip of the Rust server, its service
// and the native desktop app: the macOS counterpart of package-rust.sh. It
// packages existing artefacts only. Run on a Mac of the target architecture,
// after:
//   RUNE_WEB_OUT=dist/renderer bash ui/scripts/build-web.sh
//   cargo build --release --locked -p patterm-server -p patterm-host -p patterm-mcp-shim -p patterm-service -p patterm-sandbox
//   cargo build --release --locked --manifest-path ui/Cargo.toml -p patterm-ui --bin patterm-ui
// Usage: node scripts/release/package-macos-rust.mjs --version VERSION --repo OWNER/NAME --out DIR [--profile release|debug] [--with-browser-engine]
// The app and programs are ad-hoc signed, not notarized.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const USAGE = 'Usage: package-macos-rust.mjs --version VERSION --repo OWNER/NAME --out DIR [--profile release|debug] [--with-browser-engine]';
const ARCH = process.arch;
// Shiki's GPL-3.0 grammars and theme must stay out of releases (see package-rust.sh).
const GPL_SHIKI = /\\?"name\\?"\s*:\s*\\?"(ada|gnuplot|nginx|racket|aurora-x)\\?"/;
const BINARIES = ['patterm-server', 'patterm-host', 'patterm-mcp', 'patterm-service', 'patterm-sandbox-mcp'];

const options = parseArgs(process.argv.slice(2));
const profile = options.profile ?? 'release';
if (process.platform !== 'darwin' || ARCH !== 'arm64') fail('package the macOS release on an Apple silicon Mac');
if (!/^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$/.test(options.version ?? '')) fail('--version must be a semantic version without a leading v');
if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(options.repo ?? '')) fail('--repo must be OWNER/NAME');
if (!options.out) fail('--out is required');
if (!['release', 'debug'].includes(profile)) fail('--profile must be release or debug');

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
const programs = Object.fromEntries(BINARIES.map((name) => [name, path.join(ROOT, 'target', profile, name)]));
const desktop = path.join(ROOT, 'ui', 'target', profile, 'patterm-ui');
for (const file of [...Object.values(programs), desktop]) {
  if (!fs.existsSync(file)) fail(`missing ${path.relative(ROOT, file)}; build the Rust binaries first`);
  // Exits with an error for another architecture.
  run('lipo', file, '-verify_arch', ARCH);
}
const browserEngineBundle = path.join(ROOT, 'crates', 'patterm-browser-engine', 'target', 'bundle');
const browserEngineExe = path.join(browserEngineBundle, 'Contents', 'MacOS', 'patterm-browser-engine');
const browserEngineHelper = path.join(
  browserEngineBundle,
  'Contents',
  'Frameworks',
  'patterm-browser-engine Helper.app',
  'Contents',
  'MacOS',
  'patterm-browser-engine Helper'
);
const browserEngineFramework = path.join(
  browserEngineBundle,
  'Contents',
  'Frameworks',
  'Chromium Embedded Framework.framework'
);
const includeBrowserEngine = fs.existsSync(browserEngineExe);
if (options.withBrowserEngine && !includeBrowserEngine) {
  fail('missing crates/patterm-browser-engine/target/bundle/Contents/MacOS/patterm-browser-engine; run scripts/build-browser-engine.sh first');
}
if (includeBrowserEngine) {
  if (!fs.existsSync(browserEngineFramework)) fail('missing Chromium Embedded Framework.framework in browser-engine bundle');
  for (const file of [browserEngineExe, browserEngineHelper]) {
    if (!fs.existsSync(file)) fail(`missing ${path.relative(ROOT, file)}; rebuild the browser engine bundle`);
    run('lipo', file, '-verify_arch', ARCH);
  }
}

const name = `patterm-${options.version}-macos-${ARCH}`;
const out = path.resolve(options.out);
const stage = path.join(out, name);
const zip = path.join(out, `${name}.zip`);
for (const existing of [stage, zip, `${zip}.sha256`]) if (fs.existsSync(existing)) fail(`refusing to overwrite ${existing}`);
// Every build is laid out as target/release, where the programs expect to be.
fs.mkdirSync(path.join(stage, 'target', 'release'), { recursive: true });
fs.mkdirSync(path.join(stage, 'scripts'));
fs.cpSync(renderer, path.join(stage, 'dist', 'renderer'), { recursive: true });
for (const [file, source] of Object.entries(programs)) install(source, path.join(stage, 'target', 'release', file), 0o755);
for (const file of ['LICENSE', 'THIRD_PARTY_NOTICES.md']) install(path.join(ROOT, file), path.join(stage, file), 0o644);
bundle(path.join(stage, 'Patterm.app'));

// The installed copy carries the key and installer later updates trust.
const keyFile = path.join(ROOT, 'scripts', 'release', 'minisign.pub');
const key = fs.readFileSync(keyFile, 'utf8').split(/\r?\n/)[1] ?? '';
if (!/^[A-Za-z0-9+/]{56}$/.test(key)) fail('scripts/release/minisign.pub has no minisign public key');
const installer = fs.readFileSync(path.join(ROOT, 'scripts', 'release', 'install-rust-macos.sh'), 'utf8')
  .replaceAll('@PATTERM_REPO@', options.repo).replaceAll('@MINISIGN_PUBLIC_KEY@', key);
fs.copyFileSync(keyFile, path.join(stage, 'scripts', 'minisign.pub'));
fs.writeFileSync(path.join(stage, 'scripts', 'install-release.sh'), installer, { mode: 0o755 });

fs.writeFileSync(path.join(stage, 'BUILD'), [
  `version=${options.version}`,
  `commit=${git('rev-parse', 'HEAD')}`,
  ...(git('status', '--porcelain') ? ['dirty=true'] : []),
  `built_at=${new Date().toISOString().replace(/\.\d+Z$/, 'Z')}`,
  ''
].join('\n'));

run('ditto', '-c', '-k', '--norsrc', '--keepParent', stage, zip);
fs.writeFileSync(`${zip}.sha256`, `${createHash('sha256').update(fs.readFileSync(zip)).digest('hex')}  ${path.basename(zip)}\n`);
fs.rmSync(stage, { recursive: true, force: true });
fs.writeFileSync(path.join(out, 'install-macos.sh'), installer, { mode: 0o755 });
console.log(zip);

// Spotlight, the Dock and the app's windows need a bundle with a name and icon.
function bundle(app) {
  const contents = path.join(app, 'Contents');
  const resources = path.join(contents, 'Resources');
  fs.mkdirSync(path.join(contents, 'MacOS'), { recursive: true });
  install(desktop, path.join(contents, 'MacOS', 'patterm-ui'), 0o755);
  const iconset = path.join(resources, 'patterm.iconset');
  fs.mkdirSync(iconset, { recursive: true });
  for (const size of [16, 32, 128, 256, 512]) {
    for (const scale of [1, 2]) {
      run('sips', '-z', String(size * scale), String(size * scale), path.join(ROOT, 'public', 'icons', 'icon-512.png'),
        '--out', path.join(iconset, `icon_${size}x${size}${scale === 2 ? '@2x' : ''}.png`));
    }
  }
  run('iconutil', '-c', 'icns', iconset, '-o', path.join(resources, 'patterm.icns'));
  fs.rmSync(iconset, { recursive: true });
  const number = options.version.split('-')[0];
  const plist = path.join(contents, 'Info.plist');
  fs.writeFileSync(plist, JSON.stringify({
    CFBundleDisplayName: 'Patterm', CFBundleName: 'Patterm', CFBundleExecutable: 'patterm-ui', CFBundleIconFile: 'patterm',
    CFBundleIdentifier: 'cloud.bayliss.patterm', CFBundlePackageType: 'APPL', CFBundleShortVersionString: number,
    CFBundleVersion: number, NSHighResolutionCapable: true
  }));
  run('plutil', '-convert', 'xml1', plist);
  if (includeBrowserEngine) {
    // Nested helper `.app` bundles live under `Contents/Helpers/` so Apple's
    // `codesign --verify --deep --strict` seals every framework and helper cleanly.
    const helperApp = path.join(contents, 'Helpers', 'patterm-browser-engine.app');
    fs.mkdirSync(path.dirname(helperApp), { recursive: true });
    run('cp', '-a', browserEngineBundle, helperApp);
    const cefFramework = path.join(helperApp, 'Contents', 'Frameworks', 'Chromium Embedded Framework.framework');
    const cefLibraries = path.join(cefFramework, 'Libraries');
    if (fs.existsSync(cefLibraries)) {
      for (const entry of fs.readdirSync(cefLibraries)) {
        if (entry.endsWith('.dylib')) {
          run('codesign', '--force', '--sign', '-', path.join(cefLibraries, entry));
        }
      }
    }
    run('codesign', '--force', '--sign', '-', cefFramework);
    run('codesign', '--force', '--sign', '-', path.join(helperApp, 'Contents', 'Frameworks', 'patterm-browser-engine Helper.app'));
    run('codesign', '--force', '--sign', '-', helperApp);
  }
  run('codesign', '--force', '--sign', '-', app);
}

function install(from, to, mode) {
  fs.copyFileSync(from, to);
  fs.chmodSync(to, mode);
}

function run(program, ...args) {
  execFileSync(program, args, { stdio: ['ignore', 'ignore', 'inherit'] });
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
