#!/usr/bin/env node
// Writes THIRD_PARTY_NOTICES.md from what Patterm ships: the runtime crates of
// every Rust workspace member on every release platform, fonts, static
// libraries, the system libraries the Linux desktop app loads, and source copied
// into the repository. It needs cargo, and no npm packages.
// `--check` fails if the file is out of date or a dependency's licence needs
// review.
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const output = path.join(root, 'THIRD_PARTY_NOTICES.md');
const overridesDir = path.join(root, 'scripts/third-party-licences');
const check = process.argv.includes('--check');

// Packages published without a licence file. The text comes from upstream.
const overrides = {
  // Repository licences at the revisions recorded in each crate's .cargo_vcs_info.json.
  spirv: { license: 'Apache-2.0', file: 'rspirv.LICENSE' },
  profiling: { license: 'MIT', file: 'profiling.LICENSE' },
  taffy: { license: 'MIT', file: 'taffy.LICENSE' },
  accesskit_android: { license: 'MIT AND BSD-3-Clause', file: 'accesskit.LICENSE' },
  accesskit_consumer: { license: 'MIT AND BSD-3-Clause', file: 'accesskit.LICENSE' },
  ndk: { license: 'MIT', file: 'ndk.LICENSE' },
  'ndk-sys': { license: 'MIT', file: 'ndk.LICENSE' },
  'ndk-context': { license: 'MIT', file: 'ndk.LICENSE' },
  'jni@0.22.4': { license: 'MIT', file: 'jni-0.22.LICENSE' },
  cesu8: { license: 'MIT', file: 'cesu8.LICENSE' },
  accesskit: { license: 'MIT AND BSD-3-Clause', file: 'accesskit.LICENSE' },
  // Rune vendors these under its own names.
  'rune-accesskit-unix': { license: 'MIT AND BSD-3-Clause', file: 'accesskit.LICENSE' },
  'rune-accesskit-atspi-common': { license: 'MIT AND BSD-3-Clause', file: 'accesskit.LICENSE' },
  'rune-accesskit-macos': { license: 'MIT AND BSD-3-Clause', file: 'accesskit.LICENSE' },
  'rune-accesskit-windows': { license: 'MIT AND BSD-3-Clause', file: 'accesskit.LICENSE' },
  'clipboard-win': { license: 'BSL-1.0', file: 'clipboard-win.LICENSE' },
  // It declares MIT, but neither the crate nor its repository has a licence
  // file. The text is the one its author, Steven Sheldon, gave objc2.
  dispatch: { license: 'MIT', file: 'dispatch.LICENSE' },
  dlopen2: { license: 'MIT', file: 'dlopen2.LICENSE' },
  'crc-catalog': { license: 'MIT', file: 'crc-catalog.LICENSE' },
  http_ece: { license: 'MIT', file: 'http_ece.LICENSE' },
  lru_map: { license: 'MIT', file: 'lru_map.LICENSE' },
  'alloc-stdlib': { license: 'BSD-3-Clause', file: 'alloc-stdlib.LICENSE' },
  'agent-client-protocol-schema': { license: 'Apache-2.0', file: 'agent-client-protocol-schema.LICENSE' },
  // The oxc parser crates under psychoscript; the text is the oxc repository's.
  oxc_allocator: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_ast: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_ast_visit: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_data_structures: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_diagnostics: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_ecmascript: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_estree: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_parser: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_regular_expression: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_semantic: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_span: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_str: { license: 'MIT', file: 'oxc.LICENSE' },
  oxc_syntax: { license: 'MIT', file: 'oxc.LICENSE' },
  // jsonschema's helper crates; the text is the jsonschema repository's.
  'jsonschema-regex': { license: 'MIT', file: 'jsonschema.LICENSE' },
  'jsonschema-value': { license: 'MIT', file: 'jsonschema.LICENSE' },
  // The text is the Nugine/simd repository's.
  vsimd: { license: 'MIT', file: 'vsimd.LICENSE' },
  'uuid-simd': { license: 'MIT', file: 'vsimd.LICENSE' },
  // Offered as Apache-2.0 OR GPL-2.0-only; Patterm uses it under Apache-2.0.
  self_cell: { license: 'Apache-2.0', file: 'self_cell.LICENSE-APACHE' },
  // Published from tauri-apps/cef-rs without a bundled licence file; text from LICENSE-MIT at the crate's VCS revision.
  cef: { license: 'Apache-2.0 OR MIT', file: 'cef-rs.LICENSE' },
  'cef-dll-sys': { license: 'Apache-2.0 OR MIT', file: 'cef-rs.LICENSE' }
};
// The objc2 repository's crates, one for each Apple framework. The text is its
// original MIT licence and its current one.
const objc2 = /^(block2|dispatch2|objc-sys|objc2(-.+)?)$/;
// Source copied into the repository rather than installed as a dependency.
const copied = [
  {
    name: 'Lucide',
    version: '0.468.0',
    license: 'ISC',
    files: ['lucide.LICENSE'],
    note: 'Icon paths in ui/crates/patterm-ui/src/ds/icons.rs come from it.'
  },
  {
    name: 'Model Context Protocol TypeScript SDK',
    version: '2.0.0',
    license: 'MIT AND Apache-2.0',
    files: ['mcp-typescript-sdk.LICENSE'],
    note: 'The OAuth code in crates/patterm-mcp-client/src/wire.rs is ported from it to Rust.'
  },
  {
    name: 'Lobe Icons',
    license: 'MIT',
    files: ['lobe-icons.LICENSE'],
    note: 'The Antigravity, Claude Code, Codex and OpenCode icons in ui/crates/patterm-ui/src/ds/icons.rs come from it. The names and logos are trademarks of their owners.'
  }
];
// Libraries linked statically into Patterm's Rust binaries.
const linked = [
  {
    name: 'Rust standard library',
    license: 'MIT OR Apache-2.0',
    files: ['rust-std.LICENSE-MIT', 'rust-std.LICENSE-APACHE'],
    note: 'Its full copyright notice is at https://github.com/rust-lang/rust/blob/master/COPYRIGHT.'
  }
];
// Libraries the native Linux desktop app (ui/crates/patterm-ui) loads from the
// system when it runs. Patterm does not ship them: the system's packages
// provide them, with their own licence files.
const system = [
  { name: 'Wayland (libwayland-client)', license: 'MIT', files: [], note: "The Linux desktop app's connection to a Wayland compositor." },
  { name: 'libxkbcommon', license: 'MIT', files: [], note: 'Keyboard layouts in the Linux desktop app.' },
  { name: 'Xlib and libxcb', license: 'MIT', files: [], note: "The Linux desktop app's connection to an X server." },
  { name: 'Fontconfig', license: 'MIT', files: [], note: 'Finds system fonts for the Linux desktop app.' },
  { name: 'Vulkan loader', license: 'Apache-2.0', files: [], note: "Reaches the system's graphics driver from the Linux desktop app." },
  { name: 'EGL (libglvnd or Mesa)', license: 'MIT', files: [], note: "Reaches the system's OpenGL driver from the Linux desktop app when Vulkan isn't available." }
];
const notes = {
  // Apache-2.0 requires stating that modified files were changed.
  alacritty_terminal: 'Patterm ships a modified copy from crates/patterm-terminal/vendor/alacritty_terminal. src/event_loop.rs is changed so that bytes read from the PTY just before a read error still reach the terminal and to reduce the per-PTY read buffer from 1 MiB to 64 KiB; the changes are marked "Changed by Patterm".',
  // MPL-2.0 requires telling recipients where to get the source.
  'option-ext': 'Patterm ships it unmodified. Its source is available from https://github.com/soc/option-ext.'
};
// Font binaries are vendored unchanged from pinned Fontsource packages.
const fonts = JSON.parse(readFileSync(path.join(root, 'ui/assets/fonts/manifest.json'), 'utf8')).map((font) => ({
  name: font.package,
  version: font.version,
  license: font.license.toUpperCase() === 'MIT' ? 'MIT' : font.license,
  files: [`${font.name}.FONT-LICENSE`],
  note: `Bundled WOFF2 font files from ${font.url}.`
}));

// Every release target of each workspace: the server's programs, and Rune as the
// desktop app, the browser client and the Android app. Windows on ARM would need
// adding. The crate list must not depend on the build machine.
const targets = {
  'Cargo.toml': [
    'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu',
    'aarch64-apple-darwin', 'x86_64-pc-windows-msvc'
  ],
  'ui/Cargo.toml': [
    'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu',
    'aarch64-apple-darwin', 'x86_64-pc-windows-msvc',
    'wasm32-unknown-unknown', 'aarch64-linux-android'
  ],
  'crates/patterm-browser-engine/Cargo.toml': [
    'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu',
    'aarch64-apple-darwin', 'x86_64-pc-windows-msvc'
  ]
};
const copyleft = /\b(A?GPL|LGPL|SSPL|EUPL|CDDL|EPL|OSL)\b/i;
const licenceFile = /^(licen[cs]e|copying|notice|unlicense)([-._].*)?$/i;
// A fixed locale, so the output and --check don't depend on the machine's locale.
const compareText = new Intl.Collator('en').compare;
const compareVersion = new Intl.Collator('en', { numeric: true }).compare;

function licenceTexts(dir) {
  const texts = readdirSync(dir)
    .filter((name) => licenceFile.test(name))
    .sort()
    .map((name) => readText(path.join(dir, name)));
  // REUSE-style packages keep one file per licence in LICENSES/.
  const reuse = path.join(dir, 'LICENSES');
  if (texts.length || !existsSync(reuse)) return texts;
  return readdirSync(reuse).sort().map((name) => readText(path.join(reuse, name)));
}

async function crates() {
  const cargoEnv = { ...process.env, PATH: `${path.join(os.homedir(), '.cargo/bin')}:${process.env.PATH}` };
  const isProcMacro = (pkg) => pkg.targets.some((target) => target.kind.includes('proc-macro'));
  const shipped = new Map();
  // One platform at a time: given several, cargo keeps every dependency whose
  // target matches any of them, so a Linux-only crate's Windows dependencies
  // would be listed too.
  const builds = Object.entries(targets).flatMap(([manifest, platforms]) => platforms.map((platform) => [manifest, platform]));
  const resolved = await Promise.all(builds.map(async ([manifest, platform]) => {
    const args = ['metadata', '--format-version', '1', '--locked', '--manifest-path', path.join(root, manifest), '--filter-platform', platform];
    const { stdout } = await execFileAsync('cargo', args, { env: cargoEnv, encoding: 'utf8', maxBuffer: 64 << 20 });
    return JSON.parse(stdout);
  }));
  for (const metadata of resolved) {
    const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
    const byId = new Map(metadata.packages.map((pkg) => [pkg.id, pkg]));
    // Follow normal dependencies only. Build scripts, dev dependencies, and
    // procedural macros run while compiling and are not part of the binary.
    // Every workspace member is Patterm's own code; list what they pull in.
    const members = new Set(metadata.workspace_members);
    const reached = new Set();
    const pending = [...members];
    while (pending.length) {
      const id = pending.pop();
      if (reached.has(id)) continue;
      reached.add(id);
      for (const dep of nodes.get(id).deps) {
        if (dep.dep_kinds.some((kind) => kind.kind === null) && !isProcMacro(byId.get(dep.pkg))) pending.push(dep.pkg);
      }
    }
    for (const id of reached) {
      // The UI imports our protocol from the root workspace. Other local
      // dependencies include vendored third-party crates such as Alacritty.
      const pkg = byId.get(id);
      if (members.has(id) || (!pkg.source && pkg.name === 'patterm-protocol')) continue;
      shipped.set(id, pkg);
    }
  }
  return [...shipped.values()].map((pkg) => ({
    name: pkg.name, version: pkg.version, license: pkg.license, dir: path.dirname(pkg.manifest_path),
    rune: pkg.source?.startsWith('git+https://github.com/anomalyco/rune?') && !pkg.manifest_path.split(path.sep).includes('vendor')
  }));
}

// A Windows checkout may hold text files with CRLF line endings.
function readText(file) {
  return readFileSync(file, 'utf8').replace(/\r\n/g, '\n').replace(/[ \t]+$/gm, '').trim();
}

const problems = [];
function resolve(pkg, ecosystem) {
  const override = overrides[`${pkg.name}@${pkg.version}`] ?? overrides[pkg.name]
    ?? (objc2.test(pkg.name) ? { license: 'MIT', file: 'objc2.LICENSE' } : undefined);
  const license = override?.license ?? pkg.license;
  const texts = pkg.rune ? [readText(path.join(overridesDir, 'rune.LICENSE'))]
    : override ? [readText(path.join(overridesDir, override.file))] : licenceTexts(pkg.dir);
  if (pkg.rune && pkg.name === 'rune-highlights') texts.push(readText(path.join(overridesDir, 'rune-highlights.LICENSE')));
  const label = `${pkg.name}@${pkg.version}`;
  if (!license || /^unknown$/i.test(license)) problems.push(`${label} declares no licence; add an override`);
  else if (copyleft.test(license)) problems.push(`${label} is ${license}; review before shipping`);
  if (!texts.length) problems.push(`${label} ships no licence file; add an override`);
  return { ...pkg, ecosystem, license, texts, note: pkg.note ?? notes[pkg.name] };
}

function licenceTitle(text) {
  const line = text.split('\n').map((entry) => entry.trim()).find(Boolean) ?? 'Licence text';
  return line.length > 72 ? `${line.slice(0, 69)}...` : line;
}

function render(packages) {
  // Group packages with identical licence + texts, and deduplicate individual
  // licence texts shared across multiple groups (such as Apache-2.0).
  const textKey = (text) => createHash('sha256').update(text.replace(/\s+/g, ' ')).digest('hex');
  const groups = new Map();
  for (const pkg of packages) {
    const keys = pkg.texts.map(textKey);
    const key = createHash('sha256').update(pkg.license).update('\0').update(keys.join('\0')).digest('hex');
    if (!groups.has(key)) groups.set(key, { license: pkg.license, texts: pkg.texts, keys, packages: [] });
    groups.get(key).packages.push(pkg);
  }
  const ordered = [...groups.values()].sort((a, b) => compareText(a.license, b.license) || compareText(a.packages[0].name, b.packages[0].name));
  const groupCount = new Map();
  for (const group of ordered) {
    for (const key of new Set(group.keys)) groupCount.set(key, (groupCount.get(key) ?? 0) + 1);
  }
  const shared = new Map();
  const sharedList = [];
  for (const group of ordered) {
    group.keys.forEach((key, index) => {
      if (groupCount.get(key) > 1 && !shared.has(key)) {
        const id = sharedList.length + 1;
        const text = group.texts[index];
        const entry = { id, title: licenceTitle(text), text };
        shared.set(key, entry);
        sharedList.push(entry);
      }
    });
  }
  const lines = [
    '# Third-party notices',
    '',
    'Patterm includes the third-party software listed below. Each component is',
    'licensed under the terms that follow its name. `scripts/third-party-notices.mjs`',
    'generates this file; do not edit it by hand.',
    ''
  ];
  for (const group of ordered) {
    lines.push(`## ${group.license}`, '');
    for (const pkg of group.packages) lines.push(`- ${[pkg.name, pkg.version].filter(Boolean).join(' ')} (${pkg.ecosystem})${pkg.note ? `. ${pkg.note}` : ''}`);
    group.texts.forEach((text, index) => {
      const ref = shared.get(group.keys[index]);
      if (ref) lines.push('', `- Shared licence text ${ref.id} (${ref.title}) — see below.`);
      else lines.push('', '```text', text, '```');
    });
    lines.push('');
  }
  if (sharedList.length) {
    lines.push('## Shared licence texts', '');
    for (const entry of sharedList) {
      lines.push(`### Shared licence text ${entry.id}: ${entry.title}`, '', '```text', entry.text, '```', '');
    }
  }
  return lines.join('\n');
}

function bundled(entry, ecosystem) {
  return { ...entry, version: entry.version ?? '', ecosystem, texts: entry.files.map((file) => readText(path.join(overridesDir, file))) };
}

const byName = (a, b) => compareText(a.name, b.name) || compareVersion(a.version, b.version);
const packages = [
  ...(await crates()).map((pkg) => resolve(pkg, 'Rust crate')),
  bundled({
    name: 'Chromium Embedded Framework (CEF)',
    version: '158.0.6',
    license: 'BSD-3-Clause',
    files: ['cef.LICENSE'],
    note: 'Bundled in desktop releases alongside patterm-browser-engine; Chromium third-party notices ship in CREDITS.html inside the browser-engine bundle.'
  }, 'desktop runtime'),
  bundled({ name: 'Kotlin standard library', version: '2.2.21', license: 'Apache-2.0', files: ['kotlin.LICENSE', 'kotlin.NOTICE'] }, 'Android runtime'),
  ...copied.map((entry) => bundled(entry, 'copied source')),
  bundled({ name: 'Rune Inter and IBM Plex Mono', license: 'OFL-1.1', files: ['rune-Inter.LICENSE', 'rune-IBMPlexMono.LICENSE'] }, 'font'),
  ...fonts.map((entry) => bundled(entry, 'font')),
  ...linked.map((entry) => bundled(entry, 'statically linked')),
  ...system.map((entry) => bundled(entry, 'system library'))
].sort(byName);
const notices = render(packages);

if (problems.length) {
  for (const problem of problems) console.error(`error: ${problem}`);
  process.exit(1);
}
if (check) {
  let current = '';
  try {
    current = readFileSync(output, 'utf8').replace(/\r\n/g, '\n');
  } catch {}
  if (current !== notices) {
    console.error('error: THIRD_PARTY_NOTICES.md is out of date; run node scripts/third-party-notices.mjs');
    process.exit(1);
  }
  console.log(`THIRD_PARTY_NOTICES.md is current (${packages.length} components).`);
} else {
  writeFileSync(output, notices);
  console.log(`Wrote THIRD_PARTY_NOTICES.md (${packages.length} components).`);
}
