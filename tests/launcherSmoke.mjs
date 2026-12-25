import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const linuxOnly = process.platform === 'win32' && 'it runs the bash launcher script, which drives systemctl';

test('launcher dispatches GUI and headless launches without restarting services', { skip: linuxOnly }, () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-launcher-'));
  try {
    for (const dir of ['scripts', 'bin', 'node_modules/.bin']) fs.mkdirSync(path.join(root, dir), { recursive: true });
    fs.copyFileSync('scripts/patterm.sh', path.join(root, 'scripts/patterm.sh'));
    const log = path.join(root, 'calls');
    const stub = (name, text) => fs.writeFileSync(path.join(root, name), `#!/bin/bash\n${text}\n`, { mode: 0o755 });
    stub('bin/systemctl', 'echo "systemctl $*" >> "$CALLS"\nif [[ "$2" == cat ]]; then exit "${UNIT_MISSING:-0}"; fi');
    stub('bin/node', 'echo "node $*" >> "$CALLS"');
    stub('node_modules/.bin/electron', 'echo "electron $*" >> "$CALLS"\n[[ -z "${ELECTRON_RUN_AS_NODE:-}" ]]');
    const run = (args, extra = {}) => {
      fs.writeFileSync(log, '');
      const result = spawnSync('bash', [path.join(root, 'scripts/patterm.sh'), ...args], {
        encoding: 'utf8', env: { ...process.env, PATH: `${root}/bin:${process.env.PATH}`, CALLS: log,
          PATTERM_PUBLIC_ORIGIN: 'http://localhost:8787', ELECTRON_RUN_AS_NODE: '1', ...extra },
      });
      return { ...result, calls: fs.readFileSync(log, 'utf8') };
    };
    let result = run(['--headless']);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.calls, 'systemctl --user cat patterm.service\nsystemctl --user start patterm.service\n');
    result = run(['--headless'], { UNIT_MISSING: '1' });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.calls, `systemctl --user cat patterm.service\nnode ${root}/scripts/install-service.mjs --public-origin http://localhost:8787\nsystemctl --user daemon-reload\nsystemctl --user start patterm.service\n`);
    result = run(['--headless', 'unexpected']);
    assert.equal(result.status, 1);
    assert.equal(result.calls, '');
    result = run(['--headless', '--tailscale-serve']);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.calls, `node ${root}/scripts/start-tailscale-service.mjs\n`);
    result = run(['--tailscale-serve']);
    assert.equal(result.status, 1);
    assert.equal(result.calls, '');
    result = run(['--help']);
    assert.equal(result.status, 0);
    assert.equal(result.calls, '');
    // --version prints and never opens a window, from a release or a checkout.
    fs.writeFileSync(path.join(root, 'BUILD'), 'version=1.2.3-beta.4\ncommit=abc\n');
    result = run(['--version']);
    assert.deepEqual([result.status, result.stdout, result.calls], [0, '1.2.3-beta.4\n', '']);
    fs.rmSync(path.join(root, 'BUILD'));
    fs.writeFileSync(path.join(root, 'package.json'), '{"version":"2.0.0-rc.1"}');
    stub('bin/node', `exec ${JSON.stringify(process.execPath)} "$@"`);
    result = run(['--version']);
    assert.deepEqual([result.status, result.stdout, result.calls], [0, '2.0.0-rc.1\n', '']);
    stub('bin/node', 'echo "node $*" >> "$CALLS"');
    result = run(['--disable-gpu']);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.calls, `electron ${root}/dist/main/desktop/main/main.js --disable-gpu\n`);
    // A release tarball's bundled runtimes win over PATH and node_modules.
    for (const dir of ['runtime', 'electron']) fs.mkdirSync(path.join(root, dir));
    stub('runtime/node', 'echo "bundled-node $*" >> "$CALLS"');
    stub('electron/electron', 'echo "bundled-electron $*" >> "$CALLS"\n[[ -z "${ELECTRON_RUN_AS_NODE:-}" ]]');
    result = run(['--headless'], { UNIT_MISSING: '1' });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.calls, new RegExp(`^bundled-node ${root}/scripts/install-service.mjs `, 'm'));
    result = run([]);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.calls, `bundled-electron ${root}/dist/main/desktop/main/main.js\n`);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('the Rust launcher opens native Rune, and prints its version without a window', { skip: linuxOnly }, () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-rust-launcher-'));
  try {
    fs.mkdirSync(path.join(root, 'scripts'), { recursive: true });
    fs.mkdirSync(path.join(root, 'target/release'), { recursive: true });
    fs.copyFileSync('scripts/release/patterm-rust.sh', path.join(root, 'scripts/patterm.sh'));
    const opened = path.join(root, 'opened');
    fs.writeFileSync(path.join(root, 'target/release/patterm-ui'), `#!/bin/bash\necho "$PATTERM_SERVER_URL $*" > ${JSON.stringify(opened)}\n`, { mode: 0o755 });
    // Reached through a symlink, as ~/.local/bin/patterm is.
    fs.symlinkSync(path.join(root, 'scripts/patterm.sh'), path.join(root, 'patterm'));
    const run = (args) => spawnSync('bash', [path.join(root, 'patterm'), ...args], { encoding: 'utf8', env: { ...process.env, PATTERM_SERVER_URL: 'https://patterm.example.com' } });
    fs.writeFileSync(path.join(root, 'BUILD'), 'version=0.9.0-beta.2\ncommit=abc\n');
    for (const flag of ['--version', '-V']) {
      const result = run([flag]);
      assert.deepEqual([result.status, result.stdout], [0, '0.9.0-beta.2\n'], result.stderr);
    }
    fs.writeFileSync(path.join(root, 'BUILD'), 'commit=abc\n');
    assert.equal(run(['--version']).stdout, 'unknown\n');
    assert.equal(fs.existsSync(opened), false, 'the desktop app never started');
    assert.equal(run([]).status, 0);
    assert.equal(fs.readFileSync(opened, 'utf8'), 'https://patterm.example.com \n', 'no options opens the desktop app on the configured server');
    assert.equal(run(['--demo']).status, 0);
    assert.equal(fs.readFileSync(opened, 'utf8'), 'https://patterm.example.com --demo\n', 'other options reach the desktop app');
    // An old web shell beside it is never a fallback.
    fs.renameSync(path.join(root, 'target/release/patterm-ui'), path.join(root, 'target/release/patterm-shell'));
    const missing = run([]);
    assert.equal(missing.status, 1);
    assert.match(missing.stderr, /target\/release\/patterm-ui is missing/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('updates stage before stopping the app, migrate TypeScript installs, and preserve settings', { skip: linuxOnly }, () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-update-'));
  try {
    const source = path.join(root, 'source');
    const home = path.join(root, 'home');
    const installed = path.join(home, '.local/share/patterm-desktop');
    const data = path.join(root, 'server-data');
    const configHome = path.join(home, '.config');
    const unitDir = path.join(configHome, 'systemd/user');
    const envFile = path.join(configHome, 'patterm/patterm.env');
    const secretsKey = path.join(root, 'exported.key');
    for (const directory of ['scripts/release', 'dist/renderer', 'target/debug', 'target/release', 'ui/target/debug', 'ui/target/release']) {
      fs.mkdirSync(path.join(source, directory), { recursive: true });
    }
    for (const file of ['install.sh', 'update.sh', 'scripts/release/patterm-rust.sh']) {
      fs.copyFileSync(file, path.join(source, file));
    }
    fs.writeFileSync(path.join(source, 'package.json'), '{"version":"new"}\n');
    for (const file of ['LICENSE', 'THIRD_PARTY_NOTICES.md']) fs.writeFileSync(path.join(source, file), 'notice');
    for (const file of ['index.html', 'app_bg.wasm']) fs.writeFileSync(path.join(source, 'dist/renderer', file), 'new');
    fs.writeFileSync(secretsKey, '0123456789abcdef0123456789abcdef', { mode: 0o600 });

    const executable = (filename, script) => fs.writeFileSync(filename, `#!/bin/bash\n${script}\n`, { mode: 0o755 });
    const makeServerStub = (profile, tag) => executable(path.join(source, `target/${profile}/patterm-server`), `
# profile=${profile} tag=${tag}
cmd="\${1:-}"; shift || true
if [[ "$cmd" == install-service ]]; then
  out="" app_root="" data_dir="" port="8787" origin="http://127.0.0.1:8787"
  while (( $# )); do
    case "$1" in
      --output-dir) out="$2"; shift 2 ;;
      --app-root) app_root="$2"; shift 2 ;;
      --data-dir) data_dir="$2"; shift 2 ;;
      --port) port="$2"; shift 2 ;;
      --public-origin) origin="$2"; shift 2 ;;
      *) shift ;;
    esac
  done
  mkdir -p "$out"
  cat > "$out/patterm.env" <<EOF
PATTERM_DATA_DIR="$data_dir"
PATTERM_PORT="$port"
PATTERM_PUBLIC_ORIGIN="$origin"
EOF
  cat > "$out/patterm.service" <<EOF
[Service]
WorkingDirectory=$app_root
ExecStart=$app_root/target/release/patterm-server
EOF
  exit 0
fi
if [[ "$cmd" == import ]]; then
  src="$1"; stage="$2"
  echo "import data=$PATTERM_DATA_DIR args=$*" >> "$CALLS"
  [[ "$PATTERM_DATA_DIR" == "$src" ]] || { echo "PATTERM_DATA_DIR mismatch" >&2; exit 2; }
  [[ ! -e "$src/.patterm-rust" ]] || { echo "marker present before import" >&2; exit 2; }
  mkdir -p "$stage"
  if [[ "\${IMPORT_STATUS:-0}" != 0 ]]; then
    exit "$IMPORT_STATUS"
  fi
  printf 'rust-db\\n' > "$stage/app.db"
  mv "$src" "\${src}.ts-backup-20261207-140000"
  mv "$stage" "$src"
  exit 0
fi
exit 1`);

    for (const profile of ['debug', 'release']) {
      makeServerStub(profile, 'v1');
      for (const bin of ['patterm-host', 'patterm-mcp']) {
        executable(path.join(source, `target/${profile}/${bin}`), `echo ${profile}-${bin}`);
      }
      executable(path.join(source, `ui/target/${profile}/patterm-ui`), `echo ${profile}-patterm-ui`);
    }
    executable(path.join(source, 'build.sh'), 'echo "build $*" >> "$CALLS"\nexit "${BUILD_STATUS:-0}"');
    fs.mkdirSync(path.join(root, 'bin'));
    executable(path.join(root, 'bin/systemctl'), 'echo "systemctl $*" >> "$CALLS"\nif [[ "$2" == start ]]; then exit "${START_STATUS:-0}"; fi');
    executable(path.join(root, 'bin/update-desktop-database'), 'exit 0');
    executable(path.join(root, 'bin/curl'), 'echo "curl ${@: -1}" >> "$CALLS"\nexit "${HEALTH_STATUS:-0}"');

    // Seed an existing TypeScript install, unit, env, and data directory.
    fs.mkdirSync(path.join(installed, 'dist/server/server'), { recursive: true });
    fs.writeFileSync(path.join(installed, 'dist/server/server/main.js'), 'legacy-ts');
    fs.writeFileSync(path.join(installed, 'old-app'), 'retained until update succeeds');
    fs.mkdirSync(data, { recursive: true });
    fs.writeFileSync(path.join(data, 'app.db'), 'ts-db');
    fs.mkdirSync(path.join(configHome, 'patterm'), { recursive: true });
    fs.mkdirSync(unitDir, { recursive: true });
    fs.writeFileSync(envFile, `PATTERM_PORT="9797"\nPATTERM_PUBLIC_ORIGIN="http://localhost:9797"\nPATTERM_DATA_DIR="${data}"\n`);
    fs.writeFileSync(path.join(unitDir, 'patterm.service'), `[Service]\nExecStart=/usr/bin/node ${installed}/dist/server/server/main.js\n`);

    const log = path.join(root, 'calls');
    const run = (extra = {}, args = []) => {
      fs.writeFileSync(log, '');
      const result = spawnSync('bash', [path.join(source, 'update.sh'), ...args], {
        encoding: 'utf8',
        env: { ...process.env, PATH: `${root}/bin:${process.env.PATH}`, HOME: home, XDG_DATA_HOME: path.join(home, '.local/share'), XDG_CONFIG_HOME: configHome, CALLS: log, ...extra },
      });
      return { ...result, calls: fs.readFileSync(log, 'utf8') };
    };

    // Refuses to replace a TypeScript install without --migrate.
    const refused = run();
    assert.notEqual(refused.status, 0);
    assert.match(refused.stderr, /--migrate/);
    assert.equal(refused.calls, '');

    // Rejects unknown flags and migrate-only flags without --migrate.
    assert.notEqual(run({}, ['--verbose']).status, 0);
    assert.notEqual(run({}, ['--reserve-gib', '4']).status, 0);

    // Failed build leaves the TypeScript install untouched without calling systemctl.
    const failedBuild = run({ BUILD_STATUS: '1' }, ['--migrate']);
    assert.notEqual(failedBuild.status, 0);
    assert.doesNotMatch(failedBuild.calls, /systemctl/);
    assert.equal(fs.readFileSync(path.join(installed, 'old-app'), 'utf8'), 'retained until update succeeds');

    // Missing required Rust binary fails before systemctl.
    fs.renameSync(path.join(source, 'target/release/patterm-mcp'), path.join(source, 'target/release/patterm-mcp.hidden'));
    const incomplete = run({}, ['--migrate']);
    assert.notEqual(incomplete.status, 0);
    assert.doesNotMatch(incomplete.calls, /systemctl/);
    assert.equal(fs.readFileSync(path.join(installed, 'old-app'), 'utf8'), 'retained until update succeeds');
    fs.renameSync(path.join(source, 'target/release/patterm-mcp.hidden'), path.join(source, 'target/release/patterm-mcp'));

    fs.renameSync(path.join(source, 'ui/target/release/patterm-ui'), path.join(source, 'ui/target/release/patterm-ui.hidden'));
    const noDesktop = run({}, ['--migrate']);
    assert.notEqual(noDesktop.status, 0);
    assert.match(noDesktop.stderr, /ui\/target\/release\/patterm-ui was not built/);
    assert.doesNotMatch(noDesktop.calls, /systemctl/);
    fs.renameSync(path.join(source, 'ui/target/release/patterm-ui.hidden'), path.join(source, 'ui/target/release/patterm-ui'));

    // Failed data import restores the TypeScript service and leaves data/app untouched.
    const failedImport = run({ IMPORT_STATUS: '1' }, ['--migrate', '--reserve-gib', '4']);
    assert.notEqual(failedImport.status, 0);
    assert.match(failedImport.stderr, /data migration failed/);
    assert.equal(fs.readFileSync(path.join(data, 'app.db'), 'utf8'), 'ts-db');
    assert.equal(fs.existsSync(path.join(data, '.patterm-rust')), false);
    assert.equal(fs.readFileSync(path.join(installed, 'old-app'), 'utf8'), 'retained until update succeeds');
    assert.match(failedImport.calls, /systemctl --user stop patterm\.service\nimport .*\nsystemctl --user daemon-reload\nsystemctl --user start patterm\.service\n$/);
    assert.equal(fs.readdirSync(root).filter((name) => name.includes('.rust-migrate.')).length, 0);

    // Successful --migrate converts data, switches to the Rust server, and preserves settings.
    let result = run({}, ['--migrate', '--reserve-gib', '4', '--secrets-key', secretsKey]);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.calls, /^build \nsystemctl --user is-active --quiet patterm\.service\nsystemctl --user stop patterm\.service\nimport /);
    assert.match(result.calls, new RegExp(`--cutover --ts-stopped --swap --reserve-gib 4 --secrets-key ${secretsKey}`));
    assert.match(result.calls, /systemctl --user daemon-reload\nsystemctl --user start patterm\.service\ncurl http:\/\/127\.0\.0\.1:9797\/health\n$/);
    assert.equal(fs.readFileSync(path.join(data, 'app.db'), 'utf8'), 'rust-db\n');
    assert.ok(fs.existsSync(path.join(data, '.patterm-rust')));
    assert.ok(fs.existsSync(`${data}.ts-backup-20261207-140000/app.db`));
    assert.ok(fs.existsSync(path.join(unitDir, 'patterm.service.ts-backup')));
    assert.ok(fs.existsSync(path.join(configHome, 'patterm/patterm.env.ts-backup')));
    assert.equal(fs.existsSync(path.join(installed, 'old-app')), false);
    assert.equal(fs.readFileSync(path.join(`${installed}.previous`, 'old-app'), 'utf8'), 'retained until update succeeds');
    assert.match(fs.readFileSync(path.join(installed, 'target/release/patterm-server'), 'utf8'), /# profile=release tag=v1/);
    assert.match(fs.readFileSync(path.join(installed, 'BUILD'), 'utf8'), /^version=new\ncommit=.*\nprofile=release\n/m);
    assert.match(fs.readFileSync(path.join(installed, 'target/release/patterm-ui'), 'utf8'), /release-patterm-ui/);
    assert.match(fs.readFileSync(path.join(home, '.local/share/applications/patterm.desktop'), 'utf8'), /^Exec=.*\/\.local\/bin\/patterm$[\s\S]*^StartupWMClass=patterm$/m);
    const config = fs.readFileSync(envFile, 'utf8');
    assert.match(config, /^PATTERM_PORT="9797"$/m);
    assert.match(config, /^PATTERM_PUBLIC_ORIGIN="http:\/\/localhost:9797"$/m);
    assert.ok(config.includes(`PATTERM_DATA_DIR="${data}"`));
    assert.match(fs.readFileSync(path.join(unitDir, 'patterm.service'), 'utf8'), new RegExp(`ExecStart=${installed}/target/release/patterm-server`));
    assert.deepEqual(fs.readdirSync(path.dirname(installed)).sort(), ['applications', 'patterm-desktop', 'patterm-desktop.previous']);

    // Once on Rust, --migrate is rejected.
    const alreadyMigrated = run({}, ['--migrate']);
    assert.notEqual(alreadyMigrated.status, 0);
    assert.match(alreadyMigrated.stderr, /already on the Rust server/);

    // Subsequent Rust->Rust update: failed start keeps the replaced build for manual rollback.
    makeServerStub('release', 'v2');
    result = run({ START_STATUS: '1' });
    assert.notEqual(result.status, 0);
    assert.match(fs.readFileSync(path.join(installed, 'target/release/patterm-server'), 'utf8'), /tag=v2/);
    assert.match(result.stdout, /Do not run it against migrated databases/);
    const previous = fs.readdirSync(path.dirname(installed)).find((entry) => entry.includes('.staging.') && entry.endsWith('.previous'));
    assert.ok(previous);
    assert.match(fs.readFileSync(path.join(path.dirname(installed), previous, 'target/release/patterm-server'), 'utf8'), /tag=v1/);
    assert.ok(result.stderr.includes(`with ${path.join(path.dirname(installed), previous)} and`), 'a failed start points the rollback at the build it replaced');
    assert.equal(result.calls.match(/systemctl --user start/g).length, 1);
    fs.rmSync(path.join(path.dirname(installed), previous), { recursive: true });

    // A service that starts but never serves keeps the replaced build for a rollback.
    makeServerStub('release', 'v3');
    result = run({ HEALTH_STATUS: '1' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /not healthy at http:\/\/127\.0\.0\.1:9797\/health/);
    assert.match(result.stderr, /To roll back/);
    assert.match(fs.readFileSync(path.join(`${installed}.previous`, 'target/release/patterm-server'), 'utf8'), /tag=v2/);

    // --debug builds and installs the debug profile into target/release/.
    makeServerStub('debug', 'dbg1');
    result = run({}, ['--debug']);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.calls, /^build --debug\n/);
    assert.match(fs.readFileSync(path.join(installed, 'target/release/patterm-server'), 'utf8'), /# profile=debug tag=dbg1/);
    assert.match(fs.readFileSync(path.join(installed, 'target/release/patterm-host'), 'utf8'), /debug-patterm-host/);
    assert.match(fs.readFileSync(path.join(installed, 'target/release/patterm-ui'), 'utf8'), /debug-patterm-ui/);
    assert.match(fs.readFileSync(path.join(installed, 'BUILD'), 'utf8'), /^profile=debug$/m);
    assert.match(fs.readFileSync(envFile, 'utf8'), /^PATTERM_PORT="9797"$/m);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
