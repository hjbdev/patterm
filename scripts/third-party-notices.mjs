#!/usr/bin/env node
// Writes THIRD_PARTY_NOTICES.md from the shipped dependencies: npm production
// packages, Electron, development packages compiled into the app, the runtime
// crates of every Rust workspace member, static libraries, the system
// libraries the Linux desktop app loads, and source copied into the repository.
// `--check` fails if the file is out of date or a dependency's licence needs
// review.
import { exec, execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const execAsync = promisify(exec);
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
  accesskit_android: { license: 'MIT', file: 'accesskit.LICENSE' },
  accesskit_consumer: { license: 'MIT', file: 'accesskit.LICENSE' },
  ndk: { license: 'MIT', file: 'ndk.LICENSE' },
  'ndk-sys': { license: 'MIT', file: 'ndk.LICENSE' },
  'ndk-context': { license: 'MIT', file: 'ndk.LICENSE' },
  'jni@0.22.4': { license: 'MIT', file: 'jni-0.22.LICENSE' },
  cesu8: { license: 'MIT', file: 'cesu8.LICENSE' },
  accesskit: { license: 'MIT', file: 'accesskit.LICENSE' },
  // Rune vendors these two under its own names.
  'rune-accesskit-unix': { license: 'MIT', file: 'accesskit.LICENSE' },
  'rune-accesskit-atspi-common': { license: 'MIT', file: 'accesskit.LICENSE' },
  '@radix-icons/vue': { license: 'MIT', file: 'radix-icons-vue.LICENSE' },
  '@vue/devtools-api': { license: 'MIT', file: 'vue-devtools-api.LICENSE' },
  dlopen2: { license: 'MIT', file: 'dlopen2.LICENSE' },
  'crc-catalog': { license: 'MIT', file: 'crc-catalog.LICENSE' },
  http_ece: { license: 'MIT', file: 'http_ece.LICENSE' },
  lru_map: { license: 'MIT', file: 'lru_map.LICENSE' },
  'simple-git': { license: 'MIT', file: 'simple-git.LICENSE' },
  '@simple-git/argv-parser': { license: 'MIT', file: 'simple-git.LICENSE' },
  'vaul-vue': { license: 'MIT', file: 'vaul-vue.LICENSE' },
  'patchright-core': { license: 'Apache-2.0', file: 'patchright-core.LICENSE' },
  'alloc-stdlib': { license: 'BSD-3-Clause', file: 'alloc-stdlib.LICENSE' },
  'ts-rs': { license: 'MIT', file: 'ts-rs.LICENSE' },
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
  self_cell: { license: 'Apache-2.0', file: 'self_cell.LICENSE-APACHE' }
};
// JavaScript dependencies bundled into the renderer or MCP shim. Keep their
// complete dependency graphs in the notices even though release installs omit them.
const bundledDev = [
  '@kitlangton/rolling-number',
  '@modelcontextprotocol/server',
  '@pierre/diffs',
  '@radix-icons/vue',
  '@tanstack/vue-query',
  '@tanstack/vue-virtual',
  '@tiptap/core',
  '@tiptap/extension-document',
  '@tiptap/extension-paragraph',
  '@tiptap/extension-text',
  '@tiptap/extensions',
  '@tiptap/pm',
  '@tiptap/vue-3',
  '@vueuse/core',
  'class-variance-authority',
  'clsx',
  'lucide-vue-next',
  'reka-ui',
  'shiki',
  'tailwind-merge',
  'vaul-vue',
  'vue',
  'vue-router',
  'vue-sonner'
];
// Development packages whose code the build compiles into the app.
const compiledDev = {
  typescript: 'Its runtime helpers are emitted into the app JavaScript. The compiler and its native binaries are build tools.',
  tailwindcss: 'Its base styles and utilities are compiled into the app stylesheet.',
  '@tailwindcss/typography': 'Its prose styles are compiled into the app stylesheet.',
  'tailwindcss-animate': 'Its animation utilities are compiled into the app stylesheet.'
};
// Source copied into the repository rather than installed as a dependency.
const copied = [
  {
    name: 'Rolldown runtime',
    version: '1.2.13',
    license: 'MIT',
    files: ['rolldown.LICENSE', 'rolldown.THIRD-PARTY-LICENSE'],
    note: 'Vite+ 1.2.0 emits its JavaScript helpers into the renderer bundles. The bundler and native build tools are not shipped.'
  },
  {
    name: 'shadcn-vue',
    license: 'MIT',
    files: ['shadcn-vue.LICENSE'],
    note: 'The components in resources/js/Components/ui come from its new-york-v4 registry, some of them modified.'
  },
  {
    name: 'shadcn/ui',
    license: 'MIT',
    files: ['shadcn-ui.LICENSE'],
    note: 'shadcn-vue ports its component designs to Vue.'
  },
  {
    name: 'Lobe Icons',
    license: 'MIT',
    files: ['lobe-icons.LICENSE'],
    note: 'resources/js/assets/agents/antigravity.svg, claude-code.svg, codex.svg, and opencode.svg come from it unmodified. The names and logos are trademarks of their owners.'
  }
];
// node-llama-cpp's prebuilt binaries come in one optional package per
// platform, and an install has only its own. They are listed once here so the
// notices are the same on every build machine.
const llamaVersion = JSON.parse(readFileSync(path.join(root, 'node_modules/node-llama-cpp/package.json'), 'utf8')).version;
const llamaCppTag = JSON.parse(readFileSync(path.join(root, 'node_modules/node-llama-cpp/llama/llama.cpp.info.json'), 'utf8')).tag;
const prebuiltPlatformPackage = /^@node-llama-cpp\//;
const prebuilt = [
  {
    name: '@node-llama-cpp/linux-x64, linux-arm64, mac-x64, mac-arm64-metal, win-x64, win-arm64',
    version: llamaVersion,
    license: 'MIT',
    files: ['node-llama-cpp-binaries.LICENSE'],
    note: 'Prebuilt CPU binaries for node-llama-cpp. Each release includes only the package for its own platform.'
  },
  {
    name: 'llama.cpp and ggml',
    version: llamaCppTag,
    license: 'MIT',
    files: ['llama.cpp.LICENSE', 'llama.cpp.LICENSE-jsonhpp'],
    note: 'Compiled into the node-llama-cpp binaries, with nlohmann/json. They run the optional semantic search model on the CPU.'
  }
];
// Libraries linked statically into Patterm's Rust binaries.
const linked = [
  {
    name: 'Rust standard library',
    license: 'MIT OR Apache-2.0',
    files: ['rust-std.LICENSE-MIT', 'rust-std.LICENSE-APACHE'],
    note: 'Its full copyright notice is at https://github.com/rust-lang/rust/blob/master/COPYRIGHT.'
  },
  {
    name: 'musl',
    license: 'MIT',
    files: ['musl.COPYRIGHT'],
    note: "The C library that Rust's musl targets bundle."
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
  // Shiki bundles grammars and themes whose licences its upstream repository lists.
  '@shikijs/langs': 'It bundles TextMate grammars from many projects. Patterm highlights with the grammars in resources/js/lib/shiki.ts, and releases leave out the GPL-3.0 Ada, gnuplot, nginx, and Racket grammars. Each grammar\'s source and licence are listed at https://github.com/shikijs/textmate-grammars-themes/blob/main/packages/tm-grammars/README.md.',
  '@shikijs/themes': 'It bundles themes from many projects. Patterm uses only github-dark, and releases leave out the GPL-3.0 Aurora X theme. Each theme\'s source and licence are listed at https://github.com/shikijs/textmate-grammars-themes/blob/main/packages/tm-themes/README.md.',
  // Apache-2.0 requires stating that modified files were changed.
  alacritty_terminal: 'Patterm ships a modified copy from crates/patterm-terminal/vendor/alacritty_terminal. src/event_loop.rs is changed so that bytes read from the PTY just before a read error still reach the terminal and to reduce the per-PTY read buffer from 1 MiB to 64 KiB; the changes are marked "Changed by Patterm".',
  // MPL-2.0 requires telling recipients where to get the source.
  'node-llama-cpp': 'It runs EmbeddingGemma 2 (Apache-2.0) for optional semantic history search. Patterm does not ship the model; Settings downloads it from Hugging Face only when the owner asks.',
  'option-ext': 'Patterm ships it unmodified. Its source is available from https://github.com/soc/option-ext.',
  'web-push': 'Patterm ships it unmodified. Its source is available from https://github.com/web-push-libs/web-push and in the installed node_modules/web-push directory.'
};
// Font binaries are vendored unchanged from pinned Fontsource packages.
const fonts = JSON.parse(readFileSync(path.join(root, 'resources/js/assets/fonts/manifest.json'), 'utf8')).map((font) => ({
  name: font.package,
  version: font.version,
  license: font.license.toUpperCase() === 'MIT' ? 'MIT' : font.license,
  files: [`${font.name}.FONT-LICENSE`],
  note: `Bundled WOFF2 font files from ${font.url}.`
}));

// Linux and Windows release targets, matching .github/workflows/release.yml;
// Windows builds for the runner's default MSVC target. The crate list must not
// depend on the build machine.
const platforms = ['x86_64-unknown-linux-musl', 'aarch64-unknown-linux-musl', 'x86_64-pc-windows-msvc'];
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

async function npmPackages() {
  const options = { cwd: root, encoding: 'utf8', maxBuffer: 64 << 20 };
  // pnpm is a .cmd shim on Windows, which only a shell can start.
  const pnpmJson = async (args) => {
    const { stdout } = process.platform === 'win32'
      ? await execAsync(['pnpm', ...args].join(' '), options)
      : await execFileAsync('pnpm', args, options);
    return JSON.parse(stdout);
  };
  const [[tree], listed] = await Promise.all([
    pnpmJson(['list', '--depth', 'Infinity', '--json']),
    pnpmJson(['licenses', 'list', '--json']),
  ]);
  // pnpm abbreviates repeated branches. Index every occurrence so a bundled
  // package still gets its full graph when an earlier build tool used it first.
  const byPath = new Map();
  function index(entry) {
    const children = Object.values(entry.dependencies ?? {});
    const existing = byPath.get(entry.path) ?? [];
    byPath.set(entry.path, [...existing, ...children]);
    for (const child of children) index(child);
  }
  for (const group of ['dependencies', 'optionalDependencies', 'devDependencies']) {
    for (const entry of Object.values(tree[group] ?? {})) index(entry);
  }
  const shipped = new Set();
  function include(entry, bundled = false) {
    // Vue lists TypeScript as a peer for build-time SFC tooling, and
    // node-llama-cpp as an optional peer for one CLI command. The compiler and
    // its platform binaries are not bundled or installed with releases.
    if (entry.path === tree.devDependencies?.typescript?.path && !bundledDev.includes('typescript')) return;
    if (prebuiltPlatformPackage.test(entry.from ?? entry.name ?? '')) return;
    // Optional packages built for other platforms are never installed here.
    if (!existsSync(entry.path)) return;
    const dir = realpathSync(entry.path);
    if (shipped.has(dir)) return;
    shipped.add(dir);
    for (const child of byPath.get(entry.path) ?? []) include(child, bundled);
  }
  for (const entry of Object.values({ ...tree.dependencies, ...tree.optionalDependencies })) include(entry);
  for (const name of bundledDev) {
    const entry = tree.devDependencies?.[name] ?? tree.dependencies?.[name];
    if (!entry) throw new Error(`Bundled dependency is missing: ${name}`);
    include(entry, true);
  }
  const packages = [];
  for (const entries of Object.values(listed)) {
    for (const entry of entries) {
      entry.versions.forEach((version, index) => {
        if (shipped.has(realpathSync(entry.paths[index]))) packages.push({
          name: entry.name, version, license: entry.license, dir: entry.paths[index],
          ...(bundledDev.includes(entry.name) ? { note: 'Its JavaScript ships in the renderer or MCP-shim bundle; release installs omit the npm package.' } : {})
        });
      });
    }
  }
  // Electron is a development dependency of the build, but it ships with the
  // desktop app. Chromium's own notices ship beside its binary.
  const electronDir = path.join(root, 'node_modules/electron');
  const electron = JSON.parse(readFileSync(path.join(electronDir, 'package.json'), 'utf8'));
  packages.push({
    name: 'electron',
    version: electron.version,
    license: electron.license,
    dir: electronDir,
    note: 'Chromium and its components are covered by LICENSES.chromium.html, which ships beside the Electron binary.'
  });
  for (const [name, note] of Object.entries(compiledDev)) {
    const dir = path.join(root, 'node_modules', name);
    const manifest = JSON.parse(readFileSync(path.join(dir, 'package.json'), 'utf8'));
    packages.push({ name, version: manifest.version, license: manifest.license, dir, note });
  }
  return packages;
}

async function crates() {
  const cargoEnv = { ...process.env, PATH: `${path.join(os.homedir(), '.cargo/bin')}:${process.env.PATH}` };
  const isProcMacro = (pkg) => pkg.targets.some((target) => target.kind.includes('proc-macro'));
  const shipped = new Map();
  // One platform at a time: given several, cargo keeps every dependency whose
  // target matches any of them, so a Linux-only crate's Windows dependencies
  // would be listed too.
  // Rune is its own workspace: the browser WASM, the Android app and the
  // native Linux desktop app.
  const builds = platforms.map(platform => [platform, 'Cargo.toml']);
  for (const platform of ['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu']) builds.push([platform, 'ui/Cargo.toml']);
  builds.push(['wasm32-unknown-unknown', 'ui/Cargo.toml']);
  builds.push(['aarch64-linux-android', 'ui/Cargo.toml']);
  // The Mac app ships only these two.
  for (const platform of ['aarch64-apple-darwin', 'x86_64-apple-darwin']) builds.push([platform, 'Cargo.toml', ['patterm-terminal', 'patterm-mcp-shim']]);
  const resolved = await Promise.all(builds.map(async ([platform, manifest, only]) => {
    const args = ['metadata', '--format-version', '1', '--locked', '--manifest-path', path.join(root, manifest), '--filter-platform', platform];
    const { stdout } = await execFileAsync('cargo', args, { env: cargoEnv, encoding: 'utf8', maxBuffer: 64 << 20 });
    return { metadata: JSON.parse(stdout), only };
  }));
  for (const { metadata, only } of resolved) {
    const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
    const byId = new Map(metadata.packages.map((pkg) => [pkg.id, pkg]));
    // Follow normal dependencies only. Build scripts, dev dependencies, and
    // procedural macros run while compiling and are not part of the binary.
    // Every workspace member is Patterm's own code; list what they pull in.
    const members = new Set(metadata.workspace_members);
    const reached = new Set();
    const pending = [...members].filter((id) => !only || only.includes(byId.get(id).name));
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
  const override = overrides[`${pkg.name}@${pkg.version}`] ?? overrides[pkg.name];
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
const [npmList, crateList] = await Promise.all([npmPackages(), crates()]);
const packages = [
  ...npmList.map((pkg) => resolve(pkg, 'npm')),
  ...crateList.map((pkg) => resolve(pkg, 'Rust crate')),
  bundled({ name: 'Kotlin standard library', version: '2.2.21', license: 'Apache-2.0', files: ['kotlin.LICENSE', 'kotlin.NOTICE'] }, 'Android runtime'),
  ...copied.map((entry) => bundled(entry, 'copied source')),
  bundled({ name: 'Rune Inter and IBM Plex Mono', license: 'OFL-1.1', files: ['rune-Inter.LICENSE', 'rune-IBMPlexMono.LICENSE'] }, 'font'),
  ...fonts.map((entry) => bundled(entry, 'font')),
  ...linked.map((entry) => bundled(entry, 'statically linked')),
  ...system.map((entry) => bundled(entry, 'system library')),
  ...prebuilt.map((entry) => bundled(entry, 'prebuilt binary'))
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
