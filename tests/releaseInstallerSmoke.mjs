import { test } from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { verifyMinisign } from '../scripts/release/verify-minisign.mjs';

const fixtures = 'tests/fixtures/minisign';
const linuxOnly = process.platform === 'win32' && 'it runs the bash release installer, which Windows does not use';

test('the verifier accepts real minisign signatures and rejects tampering', () => {
  const key = fs.readFileSync(path.join(fixtures, 'test.pub'), 'utf8').trim().split('\n')[1];
  const manifest = fs.readFileSync(path.join(fixtures, 'manifest.json'));
  assert.equal(verifyMinisign(key, manifest, fs.readFileSync(path.join(fixtures, 'manifest.json.minisig'), 'utf8')), 'patterm 1.2.0');
  assert.equal(verifyMinisign(key, manifest, fs.readFileSync(path.join(fixtures, 'manifest.json.legacy.minisig'), 'utf8')), 'legacy');
  const signature = fs.readFileSync(path.join(fixtures, 'manifest.json.minisig'), 'utf8');
  assert.throws(() => verifyMinisign(key, Buffer.from(manifest.toString().replace('1.2.0', '9.9.9')), signature), /Signature verification failed/);
  assert.throws(() => verifyMinisign(key, manifest, signature.replace('patterm 1.2.0', 'patterm 9.9.9')), /Trusted comment/);
  const other = Buffer.from(key, 'base64');
  other[2] ^= 1;
  assert.throws(() => verifyMinisign(other.toString('base64'), manifest, signature), /different key/);
});

// Signs like minisign 0.11+ (prehashed "ED"), checked above against real output.
function signer() {
  const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
  const id = crypto.randomBytes(8);
  const raw = Buffer.from(publicKey.export({ format: 'jwk' }).x, 'base64url');
  return {
    publicKey: Buffer.concat([Buffer.from('Ed'), id, raw]).toString('base64'),
    sign(contents, trusted) {
      const signature = crypto.sign(null, crypto.createHash('blake2b512').update(contents).digest(), privateKey);
      const global = crypto.sign(null, Buffer.concat([signature, Buffer.from(trusted)]), privateKey);
      return `untrusted comment: test\n${Buffer.concat([Buffer.from('ED'), id, signature]).toString('base64')}\ntrusted comment: ${trusted}\n${global.toString('base64')}\n`;
    }
  };
}

test('the downgrade guard follows semantic version precedence', { skip: linuxOnly }, () => {
  const script = fs.readFileSync('scripts/release/install.sh', 'utf8');
  const functions = ['identifiers_lt', 'version_lt'].map((name) => new RegExp(`^${name}\\(\\) \\{\\n[\\s\\S]*?^\\}$`, 'm').exec(script)[0]).join('\n');
  // Ascending, from semver.org item 11, plus multi-digit numbers.
  const order = ['1.0.0-alpha', '1.0.0-alpha.1', '1.0.0-alpha.beta', '1.0.0-beta', '1.0.0-beta.2', '1.0.0-beta.11', '1.0.0-rc.1', '1.0.0', '1.0.1', '1.2.0', '1.10.0', '2.0.0'];
  const pairs = order.flatMap((a) => order.map((b) => `if version_lt ${a} ${b}; then echo 1; else echo 0; fi`));
  const result = spawnSync('bash', ['-c', `set -euo pipefail\n${functions}\n${pairs.join('\n')}`], { encoding: 'utf8' });
  assert.equal(result.status, 0, result.stderr);
  const answers = result.stdout.trim().split('\n');
  order.forEach((a, i) => order.forEach((b, j) => assert.equal(answers[i * order.length + j], i < j ? '1' : '0', `${a} < ${b}`)));
});

const arch = { x64: 'x64', arm64: 'arm64' }[process.arch];

function run(command, args, env) {
  return new Promise((resolve) => {
    const child = spawn(command, args, { env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '', stderr = '';
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    child.on('close', (status) => resolve({ status, stdout, stderr }));
  });
}

test('the release installer verifies, swaps versions, updates the service, and uninstalls', { skip: linuxOnly || !arch }, async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-release-'));
  const server = http.createServer((request, response) => { response.end(); });
  try {
    const key = signer();
    const releases = path.join(root, 'releases');
    const home = path.join(root, 'home');
    // ~/.local/share on another disk: /proc then reports paths the installer never spelled.
    fs.mkdirSync(path.join(root, 'storage'));
    fs.mkdirSync(path.join(home, '.local'), { recursive: true });
    fs.symlinkSync(path.join(root, 'storage'), path.join(home, '.local/share'));
    const share = path.join(root, 'storage');
    const bin = path.join(root, 'bin');
    fs.mkdirSync(bin);
    const executable = (file, script) => { fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, `#!/bin/bash\n${script}\n`, { mode: 0o755 }); };
    executable(path.join(bin, 'systemctl'), 'echo "systemctl $*" >> "$CALLS"\ncase "$2" in is-active) exit "${ACTIVE:-3}" ;; is-failed) exit "${FAILED:-1}" ;; list-units) [[ -z "${LIST_FAIL:-}" ]] || exit 1; printf "%s" "${RUNNING_UNITS:-}" ;; esac');
    executable(path.join(bin, 'update-desktop-database'), 'exit 0');
    // Hosts may or may not have minisign; this one checks with the JS verifier.
    executable(path.join(bin, 'minisign'), `echo "minisign $*" >> "$CALLS"\nwhile (( $# )); do case "$1" in -P) key="$2"; shift ;; -m) file="$2"; shift ;; -x) sig="$2"; shift ;; esac; shift; done\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(path.resolve('scripts/release/verify-minisign.mjs'))} "$key" "$file" "$sig" >/dev/null`);
    // Rendered as package.sh renders it, for the release asset and the tarball's copy.
    const publicKeyFile = path.join(root, 'minisign.pub');
    fs.writeFileSync(publicKeyFile, `untrusted comment: test\n${key.publicKey}\n`);
    const installer = path.join(root, 'install.sh');
    fs.writeFileSync(installer, execFileSync('scripts/release/render-installer.sh', ['example/patterm', publicKeyFile]));
    assert.doesNotMatch(fs.readFileSync(installer, 'utf8'), /@PATTERM_REPO@|@MINISIGN_PUBLIC_KEY@/);

    const release = (version, { tamper = false } = {}) => {
      const directory = path.join(releases, version);
      const name = `patterm-${version}-linux-${arch}`;
      const stage = path.join(root, 'stage', name);
      for (const file of ['scripts/install-service.mjs', 'scripts/patterm.sh', 'deploy/patterm.service', 'deploy/patterm-terminal@.service']) {
        fs.mkdirSync(path.dirname(path.join(stage, file)), { recursive: true });
        fs.copyFileSync(file, path.join(stage, file));
      }
      fs.copyFileSync('scripts/release/verify-minisign.mjs', path.join(stage, 'scripts/verify-minisign.mjs'));
      fs.copyFileSync(installer, path.join(stage, 'scripts/install-release.sh'));
      executable(path.join(stage, 'runtime/node'), `exec ${JSON.stringify(process.execPath)} "$@"`);
      executable(path.join(stage, 'target/release/patterm-terminal-core'), 'exit 0');
      for (const file of ['dist/server/server/main.js', 'dist/renderer/index.html', 'dist/mcp/patterm-mcp.js']) {
        fs.mkdirSync(path.dirname(path.join(stage, file)), { recursive: true });
        fs.writeFileSync(path.join(stage, file), version);
      }
      fs.writeFileSync(path.join(stage, 'BUILD'), `version=${version}\ncommit=${'a'.repeat(40)}\n`);
      fs.mkdirSync(directory, { recursive: true });
      execFileSync('tar', ['-czf', path.join(directory, `${name}.tar.gz`), '-C', path.dirname(stage), name]);
      fs.rmSync(path.dirname(stage), { recursive: true });
      execFileSync('bash', ['-c', `cd "${directory}" && sha256sum ${name}.tar.gz > ${name}.tar.gz.sha256`]);
      const manifest = execFileSync(process.execPath, ['scripts/release/manifest.mjs', version, 'a'.repeat(40), path.join(directory, `${name}.tar.gz.sha256`)]);
      fs.writeFileSync(path.join(directory, 'manifest.json'), manifest);
      fs.writeFileSync(path.join(directory, 'manifest.json.minisig'), key.sign(tamper ? Buffer.from('other') : manifest, `patterm ${version}`));
      return directory;
    };
    const calls = path.join(root, 'calls');
    const install = async (version, args = [], extra = {}) => {
      fs.writeFileSync(calls, '');
      const result = await run('bash', [installer, ...args], {
        PATH: `${bin}:/usr/bin:/bin`, HOME: home, CALLS: calls, PATTERM_RELEASE_URL: `file://${releases}/${version}`, ...extra
      });
      return { ...result, calls: fs.readFileSync(calls, 'utf8') };
    };
    const current = () => fs.readlinkSync(path.join(home, '.local/share/patterm/current'));
    const versions = () => fs.readdirSync(path.join(home, '.local/share/patterm/versions')).sort();

    release('1.2.0');
    let result = await install('1.2.0');
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.calls, /^minisign -q -V -P /m, 'a fresh install checks the signature with minisign');
    assert.equal(current(), 'versions/1.2.0');
    assert.equal(fs.realpathSync(path.join(home, '.local/bin/patterm')), path.join(share, 'patterm/versions/1.2.0/scripts/patterm.sh'));
    assert.match(fs.readFileSync(path.join(home, '.local/share/applications/patterm.desktop'), 'utf8'), /^Exec=.*\/\.local\/bin\/patterm$/m);
    assert.doesNotMatch(result.calls, /stop|start/);
    assert.match((await install('1.2.0')).stdout, /already installed/);
    const holder = spawn('flock', [path.join(share, 'patterm/.install.lock'), process.execPath, '-e', "process.stdout.write('locked'); process.stdin.resume();"], { stdio: ['pipe', 'pipe', 'inherit'] });
    t.after(() => holder.stdin.end());
    await new Promise((resolve, reject) => { holder.stdout.once('data', resolve); holder.once('error', reject); });
    const concurrent = await install('1.2.0');
    assert.notEqual(concurrent.status, 0);
    assert.match(concurrent.stderr, /another Patterm installer/);
    assert.equal(current(), 'versions/1.2.0');
    await new Promise((resolve) => { holder.once('exit', resolve); holder.stdin.end(); });


    // A service installed by an earlier version is re-pointed and restarted.
    await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    const configHome = path.join(home, '.config');
    fs.mkdirSync(path.join(configHome, 'patterm'), { recursive: true });
    const data = path.join(root, 'data $archive');
    fs.writeFileSync(path.join(configHome, 'patterm/patterm.env'), `PATTERM_PORT="${port}"\nPATTERM_PUBLIC_ORIGIN="http://localhost:${port}"\nPATTERM_DATA_DIR="${data}"\n`);
    release('1.3.0', { tamper: true });
    result = await install('1.3.0', ['--update'], { ACTIVE: '0' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /signature does not match the installed key/);
    assert.equal(current(), 'versions/1.2.0');
    assert.doesNotMatch(result.calls, /stop/);
    release('1.3.0');
    result = await install('1.3.0', [], { ACTIVE: '0' });
    assert.notEqual(result.status, 0, 'a running service needs --update');
    // A from-source install goes once the new service is healthy, unless something still runs from it.
    const legacy = path.join(home, '.local/share/patterm-desktop');
    for (const directory of [legacy, `${legacy}.previous`]) {
      fs.mkdirSync(path.join(directory, 'dist/server/server'), { recursive: true });
      fs.writeFileSync(path.join(directory, 'dist/server/server/main.js'), 'legacy');
    }
    const host = spawn('sleep', ['60'], { cwd: `${legacy}.previous`, stdio: 'ignore' });
    result = await install('1.3.0', ['--update'], { ACTIVE: '0' });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(fs.existsSync(legacy), false, 'the unused legacy install is removed');
    assert.ok(fs.existsSync(`${legacy}.previous`), 'a legacy install a process still uses is kept');
    assert.match(result.stderr, /Kept .*patterm-desktop\.previous: a running process still uses it/);
    const updateCalls = result.calls;
    // Once that process ends, rerunning the same update finishes the cleanup.
    await new Promise((resolve) => { host.once('exit', resolve); host.kill(); });
    const retry = await install('1.3.0', ['--update'], { ACTIVE: '0' });
    assert.equal(retry.status, 0, retry.stderr);
    assert.match(retry.stdout, /already installed/);
    assert.equal(fs.existsSync(`${legacy}.previous`), false, 'a same-version update removes it once nothing uses it');
    assert.doesNotMatch(retry.calls, /stop|start/, 'the retry leaves the running service alone');
    result = { ...result, calls: updateCalls };
    assert.equal(result.calls, 'systemctl --user is-active --quiet patterm.service\nsystemctl --user stop patterm.service\nsystemctl --user daemon-reload\nsystemctl --user start patterm.service\n');
    assert.equal(current(), 'versions/1.3.0');
    assert.deepEqual(versions(), ['1.2.0', '1.3.0']);
    const unit = fs.readFileSync(path.join(configHome, 'systemd/user/patterm.service'), 'utf8');
    assert.ok(unit.includes(`WorkingDirectory=${share}/patterm/current\n`), unit);

    result = await install('1.2.0', ['--update']);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /newer than 1\.2\.0/);

    const retained = spawn('sleep', ['60'], { cwd: path.join(share, 'patterm/versions/1.2.0'), stdio: 'ignore' });
    t.after(() => retained.kill());
    await new Promise((resolve, reject) => { retained.once('spawn', resolve); retained.once('error', reject); });
    release('1.4.0');
    result = await install('1.4.0', ['--update'], { ACTIVE: '0' });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(versions(), ['1.2.0', '1.3.0', '1.4.0'], 'a version still used by an agent is kept as well');
    assert.match(result.stderr, /Kept .*1\.2\.0.*running process/);
    await new Promise((resolve) => { retained.once('exit', resolve); retained.kill(); });
    release('1.4.1');
    result = await install('1.4.1', ['--update'], { ACTIVE: '0' });
    assert.equal(result.status, 0, result.stderr);
    assert.deepEqual(versions(), ['1.4.0', '1.4.1'], 'unused older versions are removed on the next update');

    // A checksum mismatch changes nothing.
    release('1.5.0');
    const tarball = path.join(releases, `1.5.0/patterm-1.5.0-linux-${arch}.tar.gz`);
    fs.appendFileSync(tarball, 'x');
    result = await install('1.5.0', ['--update'], { ACTIVE: '0' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /does not match the release's SHA-256/);
    assert.equal(current(), 'versions/1.4.1');

    // A failed start keeps the new version: it may have migrated the databases.
    release('1.5.0');
    server.close();
    result = await install('1.5.0', ['--update'], { ACTIVE: '0', FAILED: '0' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /not healthy/);
    assert.match(result.stderr, /To roll back, point .* at versions\/1\.4\.1/);
    assert.equal(current(), 'versions/1.5.0');

    fs.writeFileSync(calls, '');
    fs.mkdirSync(data, { recursive: true });
    // The data directory's $ is escaped in patterm.env; a literal backslash path is someone else's.
    const lookalike = path.join(root, 'data \\$archive');
    fs.mkdirSync(lookalike);
    const uninstall = (args, extra = {}) => run('bash', ['scripts/release/uninstall.sh', '--yes', ...args], { PATH: `${bin}:/usr/bin:/bin`, HOME: home, CALLS: calls, ...extra });
    for (const uncertain of [{ RUNNING_UNITS: 'patterm-terminal@abc.service loaded active running' }, { LIST_FAIL: '1' }]) {
      const refused = await uninstall(['--delete-data'], uncertain);
      assert.notEqual(refused.status, 0);
      assert.match(refused.stderr, /nothing was removed/);
      assert.ok(fs.existsSync(path.join(home, '.local/share/patterm/current')), 'the install is kept while Patterm may be running');
      assert.ok(fs.existsSync(data), 'data is kept while Patterm may be running');
    }
    let removal = await uninstall(['--keep-data']);
    assert.equal(removal.status, 0, removal.stderr);
    for (const removed of ['.local/share/patterm', '.local/bin/patterm', '.local/share/applications/patterm.desktop', '.config/patterm/patterm.env', '.config/systemd/user/patterm.service']) {
      assert.equal(fs.existsSync(path.join(home, removed)), false, removed);
    }
    assert.ok(fs.existsSync(data), 'data is kept');
    assert.match(fs.readFileSync(calls, 'utf8'), /stop patterm-terminal@\*\.service patterm-integrated-\*/);
    fs.mkdirSync(path.join(home, '.config/patterm'), { recursive: true });
    fs.writeFileSync(path.join(home, '.config/patterm/patterm.env'), `PATTERM_DATA_DIR="${data.replaceAll('$', '\\$')}"\n`);
    removal = await uninstall(['--delete-data']);
    assert.equal(removal.status, 0, removal.stderr);
    assert.equal(fs.existsSync(data), false, 'the configured data directory is deleted');
    assert.ok(fs.existsSync(lookalike), 'a directory whose name matches the escaped text is not');
  } finally {
    server.close();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

// A signed Rust release, its rendered installer and fakes for systemd, curl
// and minisign, all under root. Nothing touches the real services or network.
function rustReleaseKit(root) {
  const key = signer();
  const releases = path.join(root, 'releases');
  const home = path.join(root, 'home');
  const share = path.join(root, 'share');
  const configHome = path.join(root, 'config');
  const bin = path.join(root, 'bin');
  const calls = path.join(root, 'calls');
  fs.mkdirSync(bin, { recursive: true });
  fs.mkdirSync(home, { recursive: true });
  fs.mkdirSync(share, { recursive: true });
  const executable = (file, script) => { fs.mkdirSync(path.dirname(file), { recursive: true }); fs.writeFileSync(file, `#!/bin/bash\n${script}\n`, { mode: 0o755 }); };
  executable(path.join(bin, 'systemctl'), 'echo "systemctl $*" >> "$CALLS"\ncase "$2" in is-active) exit "${ACTIVE:-3}" ;; is-failed) exit "${FAILED:-1}" ;; cat) exit 0 ;; show) echo "${MAIN_PID:-}" ;; esac\nexit 0');
  executable(path.join(bin, 'curl'), 'echo "curl $*" >> "$CALLS"\ncase "$*" in *file://*) exec /usr/bin/curl "$@" ;; esac\n[[ -z "${HEALTH_FAIL:-}" ]] || exit 1\nexit 0');
  executable(path.join(bin, 'minisign'), `echo "minisign $*" >> "$CALLS"\nwhile (( $# )); do case "$1" in -P) key="$2"; shift ;; -m) file="$2"; shift ;; -x) sig="$2"; shift ;; esac; shift; done\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(path.resolve('scripts/release/verify-minisign.mjs'))} "$key" "$file" "$sig" >/dev/null`);
  const keyFile = path.join(root, 'minisign.pub');
  fs.writeFileSync(keyFile, `untrusted comment: test\n${key.publicKey}\n`);
  const installer = path.join(root, 'install-rust.sh');
  fs.writeFileSync(installer, execFileSync('scripts/release/render-installer.sh', ['example/patterm', keyFile, 'scripts/release/install-rust.sh']));
  assert.doesNotMatch(fs.readFileSync(installer, 'utf8'), /@PATTERM_REPO@|@MINISIGN_PUBLIC_KEY@/);

  // A stand-in for the real server: it checks the same signed inputs and
  // writes the same service files, without touching systemd or the network.
  const server = `#!/bin/bash
set -e
case "$1" in
verify-release)
  while (( $# )); do case "$1" in --manifest) manifest="$2"; shift ;; --signature) signature="$2"; shift ;; --sha256) sha="$2"; shift ;; --archive) archive="$2"; shift ;; --version) version="$2"; shift ;; --platform) platform="$2"; shift ;; --arch) arch="$2"; shift ;; --public-key) key="$2"; shift ;; esac; shift; done
  [[ "$(basename "$archive")" == "patterm-$version-$platform-$arch.tar.gz" ]] || { echo "bad name" >&2; exit 1; }
  [[ "$(sha256sum "$archive" | cut -d' ' -f1)" == "$sha" ]] || { echo "bad sha" >&2; exit 1; }
  ${JSON.stringify(process.execPath)} ${JSON.stringify(path.resolve('scripts/release/verify-minisign.mjs'))} "$(tail -n 1 "$key")" "$manifest" "$signature" >/dev/null
  ;;
install-service)
  port="8787"
  origin="http://127.0.0.1:8787"
  data="\${PATTERM_DATA_DIR:-$HOME/.local/share/patterm-server}"
  while (( $# )); do case "$1" in --output-dir) out="$2"; shift ;; --data-dir) data="$2"; shift ;; --port) port="$2"; shift ;; --public-origin) origin="$2"; shift ;; esac; shift; done
  if [[ -n "\${INSTALL_SERVICE_FAIL:-}" ]]; then echo "synthetic install-service failure" >&2; exit 1; fi
  # Like default_app_root: the install root, named through current when it is the release current names.
  root="$(dirname "$(dirname "$(dirname "$0")")")"
  if [[ "$(basename "$(dirname "$root")")" == versions && "$(realpath -e "$(dirname "$(dirname "$root")")/current" 2>/dev/null)" == "$(realpath -e "$root")" ]]; then
    root="$(dirname "$(dirname "$root")")/current"
  fi
  mkdir -p "$out"
  printf '[Service]\\nWorkingDirectory=%s\\nEnvironmentFile=%s/patterm.env\\nExecStart="%s/target/release/patterm-server"\\n' "$root" "$out" "$root" > "$out/patterm.service"
  printf 'HOME="%s"\\nSHELL="%s"\\nPATH="%s"\\nPATTERM_PORT="%s"\\nPATTERM_PUBLIC_ORIGIN="%s"\\nPATTERM_DATA_DIR="%s"\\n' "$HOME" "\${SHELL:-}" "$PATH" "$port" "$origin" "$data" > "$out/patterm.env"
  ;;
migrate:status)
  echo "migrate-status PATTERM_DATA_DIR=\${PATTERM_DATA_DIR:-}" >> "$CALLS"
  [[ -z "\${PATTERM_PORT:-}\${PATTERM_PUBLIC_ORIGIN:-}" ]] || { echo "PATTERM_PORT must be between 1 and 65535" >&2; exit 1; }
  if [[ -n "\${SCHEMA_NEWER:-}" ]]; then echo "app.db was migrated by a newer Patterm (unknown migrations: 20991231000000_future)" >&2; exit 1; fi
  echo "ran      20261207000001_bot_chat_and_automations"
  [[ -z "\${SCHEMA_PENDING:-}" ]] || echo "pending  20261215000000_next"
  ;;
import)
  echo "import $*" >> "$CALLS"
  echo "import-env PATTERM_DATA_DIR=\${PATTERM_DATA_DIR:-}" >> "$CALLS"
  if [[ -n "\${IMPORT_FAIL:-}" ]]; then echo "synthetic import failure" >&2; exit 1; fi
  src="$2"; dst="$3"
  mkdir -p "$dst"
  printf 'rust-migrated' > "$dst/app.db"
  mv "$src" "\${src}.ts-backup-20261207-120000"
  mv "$dst" "$src"
  ;;
*) echo "unexpected server command: $*" >&2; exit 1 ;;
esac
`;
  const release = (version) => {
    const directory = path.join(releases, version);
    const name = `patterm-${version}-linux-${arch}`;
    const stage = path.join(root, 'stage', name);
    for (const [file, contents] of [
      ['BUILD', `version=${version}\ncommit=${'a'.repeat(40)}\n`],
      ['scripts/patterm.sh', '#!/bin/bash\nexit 0\n'],
      ['scripts/install-release.sh', fs.readFileSync(installer)],
      ['scripts/minisign.pub', fs.readFileSync(keyFile)],
      ['target/release/patterm-server', server],
      ['target/release/patterm-host', '#!/bin/bash\nexit 0\n'],
      ['target/release/patterm-ui', '#!/bin/bash\nexit 0\n'],
      ['target/release/patterm-mcp', '#!/bin/bash\nexit 0\n']
    ]) {
      fs.mkdirSync(path.dirname(path.join(stage, file)), { recursive: true });
      fs.writeFileSync(path.join(stage, file), contents, { mode: file.startsWith('target/release/') || file === 'scripts/patterm.sh' ? 0o755 : 0o644 });
    }
    fs.mkdirSync(directory, { recursive: true });
    execFileSync('tar', ['-czf', path.join(directory, `${name}.tar.gz`), '-C', path.dirname(stage), name]);
    fs.rmSync(path.dirname(stage), { recursive: true });
    const tarball = path.join(directory, `${name}.tar.gz`);
    const sha = crypto.createHash('sha256').update(fs.readFileSync(tarball)).digest('hex');
    fs.writeFileSync(`${tarball}.sha256`, `${sha}  ${name}.tar.gz\n`);
    const manifest = { version, prerelease: false, commit: 'a'.repeat(40), published_at: '2026-10-14T00:00:00Z', [`linux-${arch}`]: `${name}.tar.gz`, [`linux-${arch}-sha256`]: sha };
    const body = `${JSON.stringify(manifest, null, 2)}\n`;
    fs.writeFileSync(path.join(directory, 'manifest.json'), body);
    fs.writeFileSync(path.join(directory, 'manifest.json.minisig'), key.sign(Buffer.from(body), `patterm ${version}`));
    return { directory, tarball, sha, manifest: path.join(directory, 'manifest.json'), signature: path.join(directory, 'manifest.json.minisig') };
  };
  const runInstaller = async (releaseUrl, args = [], extra = {}) => {
    fs.writeFileSync(calls, '');
    const result = await run('bash', [installer, ...args], {
      PATH: `${bin}:/usr/bin:/bin`, HOME: home, XDG_DATA_HOME: share, XDG_CONFIG_HOME: configHome,
      CALLS: calls, TEST_ROOT: root, PATTERM_RELEASE_URL: releaseUrl, ...extra
    });
    return { ...result, calls: fs.readFileSync(calls, 'utf8') };
  };
  return { release, runInstaller, calls, installer, bin };
}

test('the Rust installer verifies, switches, updates in place, and refuses unsafe recovery', { skip: linuxOnly || !arch }, async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-rust-release-'));
  try {
    const { release, runInstaller, calls } = rustReleaseKit(root);
    const releases = path.join(root, 'releases');
    const share = path.join(root, 'share');
    const home = path.join(root, 'home');
    const configHome = path.join(root, 'config');
    const current = () => fs.readlinkSync(path.join(share, 'patterm/current'));
    const versions = () => fs.readdirSync(path.join(share, 'patterm/versions')).filter((name) => !name.startsWith('.')).sort();
    release('1.2.0');

    // A TypeScript install and unconverted TypeScript data are refused before
    // any unit, launcher, current or running service is touched.
    const tsHome = path.join(root, 'ts-home');
    const tsShare = path.join(root, 'ts-share');
    const tsConfig = path.join(root, 'ts-config');
    fs.mkdirSync(path.join(tsShare, 'patterm/versions/0.9.0/dist/server/server'), { recursive: true });
    fs.writeFileSync(path.join(tsShare, 'patterm/versions/0.9.0/dist/server/server/main.js'), 'typescript');
    fs.symlinkSync('versions/0.9.0', path.join(tsShare, 'patterm/current'));
    fs.mkdirSync(path.join(tsHome, '.local/share/patterm-server'), { recursive: true });
    fs.writeFileSync(path.join(tsHome, '.local/share/patterm-server/app.db'), 'typescript');
    let result = await runInstaller(`file://${path.join(releases, '1.2.0')}`, [], { HOME: tsHome, XDG_DATA_HOME: tsShare, XDG_CONFIG_HOME: tsConfig });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /M8 data exchange/);
    assert.equal(fs.readlinkSync(path.join(tsShare, 'patterm/current')), 'versions/0.9.0');
    assert.doesNotMatch(result.calls, /stop|start/);
    assert.equal(fs.existsSync(path.join(tsShare, 'patterm/versions/1.2.0')), false);

    const dataHome = path.join(root, 'data-home');
    const dataShare = path.join(root, 'data-share');
    fs.mkdirSync(path.join(dataHome, '.local/share/patterm-server'), { recursive: true });
    fs.writeFileSync(path.join(dataHome, '.local/share/patterm-server/app.db'), 'typescript');
    result = await runInstaller(`file://${path.join(releases, '1.2.0')}`, [], { HOME: dataHome, XDG_DATA_HOME: dataShare, XDG_CONFIG_HOME: path.join(root, 'data-config') });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /--migrate/);
    assert.match(result.stderr, /M4 data exchange|M8 data exchange/);
    assert.equal(fs.existsSync(path.join(dataShare, 'patterm/current')), false);

    // Failed --migrate data import leaves the TypeScript install, unit, and
    // data untouched and restarts the stopped TypeScript service.
    const tsConfigEnvDir = path.join(tsConfig, 'patterm');
    const tsUnitDir = path.join(tsConfig, 'systemd/user');
    fs.mkdirSync(tsConfigEnvDir, { recursive: true });
    fs.mkdirSync(tsUnitDir, { recursive: true });
    fs.writeFileSync(path.join(tsConfigEnvDir, 'patterm.env'), 'PATTERM_PORT="9901"\nPATTERM_PUBLIC_ORIGIN="https://patterm.example.ts.net"\n');
    fs.writeFileSync(path.join(tsUnitDir, 'patterm.service'), '[Service]\nExecStart=/usr/bin/node /opt/patterm/dist/server/server/main.js\n');
    const exportedKey = path.join(root, 'exported-secrets.key');
    fs.writeFileSync(exportedKey, '{"version":1,"wrapped":false,"key":"AAAA"}', { mode: 0o600 });

    result = await runInstaller(`file://${path.join(releases, '1.2.0')}`, ['--migrate', '--reserve-gib', '4', '--secrets-key', exportedKey], {
      HOME: tsHome, XDG_DATA_HOME: tsShare, XDG_CONFIG_HOME: tsConfig, ACTIVE: '0', IMPORT_FAIL: '1'
    });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /data migration failed/);
    assert.equal(fs.readlinkSync(path.join(tsShare, 'patterm/current')), 'versions/0.9.0');
    assert.equal(fs.readFileSync(path.join(tsHome, '.local/share/patterm-server/app.db'), 'utf8'), 'typescript');
    assert.equal(fs.existsSync(path.join(tsHome, '.local/share/patterm-server/.patterm-rust')), false);
    assert.match(fs.readFileSync(path.join(tsUnitDir, 'patterm.service'), 'utf8'), /dist\/server\/server\/main\.js/);
    assert.match(result.calls, /stop patterm\.service/);
    assert.match(result.calls, /start patterm\.service/, 'restarts untouched TS service after failed import');
    assert.match(result.calls, /--cutover --ts-stopped --swap --reserve-gib 4 --secrets-key /);

    // Successful --migrate stops the TS service, runs M8 import --swap,
    // writes .patterm-rust, preserves PATTERM_PORT/PUBLIC_ORIGIN, swaps
    // current, and restarts patterm.service on the Rust binary.
    result = await runInstaller(`file://${path.join(releases, '1.2.0')}`, ['--migrate', '--reserve-gib', '4', '--secrets-key', exportedKey], {
      HOME: tsHome, XDG_DATA_HOME: tsShare, XDG_CONFIG_HOME: tsConfig, ACTIVE: '0'
    });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(fs.readlinkSync(path.join(tsShare, 'patterm/current')), 'versions/1.2.0');
    assert.equal(fs.readFileSync(path.join(tsHome, '.local/share/patterm-server/app.db'), 'utf8'), 'rust-migrated');
    assert.equal(fs.existsSync(path.join(tsHome, '.local/share/patterm-server/.patterm-rust')), true);
    assert.equal(fs.readFileSync(path.join(tsHome, '.local/share/patterm-server.ts-backup-20261207-120000/app.db'), 'utf8'), 'typescript');
    assert.match(fs.readFileSync(path.join(tsUnitDir, 'patterm.service'), 'utf8'), /target\/release\/patterm-server/);
    assert.match(fs.readFileSync(path.join(tsConfigEnvDir, 'patterm.env'), 'utf8'), /PATTERM_PORT="9901"/);
    assert.match(fs.readFileSync(path.join(tsConfigEnvDir, 'patterm.env'), 'utf8'), /PATTERM_PUBLIC_ORIGIN="https:\/\/patterm\.example\.ts\.net"/);
    assert.match(result.stdout, /\.ts-backup-\*/);
    assert.match(result.calls, new RegExp(`import-env PATTERM_DATA_DIR=${fs.realpathSync(path.join(tsHome, '.local/share/patterm-server')).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}`));

    // Re-running --migrate after migration is refused and points to --update.
    result = await runInstaller(`file://${path.join(releases, '1.2.0')}`, ['--migrate'], {
      HOME: tsHome, XDG_DATA_HOME: tsShare, XDG_CONFIG_HOME: tsConfig, ACTIVE: '0'
    });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /already on a Rust release.*--update/);

    result = await runInstaller(`file://${path.join(releases, '1.2.0')}`);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.calls, /^minisign -q -V -P /m, 'a first install checks the signed manifest');
    assert.equal(current(), 'versions/1.2.0');
    assert.deepEqual(versions(), ['1.2.0']);
    assert.doesNotMatch(result.calls, /stop|start/);
    assert.ok(fs.existsSync(path.join(share, 'patterm/versions/1.2.0/scripts/install-release.sh')));
    const unitText = fs.readFileSync(path.join(configHome, 'systemd/user/patterm.service'), 'utf8');
    assert.match(unitText, /patterm-server/);
    const environmentFile = /^EnvironmentFile=(.+)$/m.exec(unitText)?.[1];
    assert.ok(environmentFile, unitText);
    assert.ok(fs.existsSync(environmentFile), `the unit's mandatory EnvironmentFile ${environmentFile} exists`);
    const dataDirectory = path.join(home, '.local/share/patterm-server');
    const marker = path.join(dataDirectory, '.patterm-rust');
    assert.deepEqual([fs.statSync(dataDirectory).mode & 0o777, fs.statSync(marker).mode & 0o777], [0o700, 0o600]);
    fs.chmodSync(dataDirectory, 0o755);
    fs.rmSync(marker);

    const update = release('1.3.0');
    result = await runInstaller(`file://${path.join(releases, '1.3.0')}`, ['--update'], { ACTIVE: '0' });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(current(), 'versions/1.3.0');
    assert.equal(fs.readFileSync(path.join(share, 'patterm/previous'), 'utf8').trim(), 'versions/1.2.0');
    assert.match(result.calls, /stop patterm\.service/);
    assert.match(result.calls, /start patterm\.service/);
    assert.doesNotMatch(result.calls, /patterm-host|patterm-terminal/, 'hosts are independent units');
    assert.deepEqual(versions(), ['1.2.0', '1.3.0']);
    assert.equal(fs.statSync(dataDirectory).mode & 0o777, 0o755, 'an existing data directory keeps its mode');
    assert.equal(fs.statSync(marker).mode & 0o777, 0o600);

    // The in-app path already has the exact package and signed manifest; the
    // installed verifier decides whether they may replace it.
    const inApp = release('1.4.0');
    result = await runInstaller(`file://${path.join(releases, '1.4.0')}`, ['--update', '--version', '1.4.0', '--package', inApp.tarball, '--sha256', inApp.sha, '--manifest', inApp.manifest, '--signature', inApp.signature], { ACTIVE: '0' });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(current(), 'versions/1.4.0');
    assert.equal(fs.readFileSync(path.join(share, 'patterm/previous'), 'utf8').trim(), 'versions/1.3.0');
    assert.equal(fs.existsSync(inApp.tarball), false, 'the staged package is consumed');

    // A different digest for the same version is refused before the service stops.
    const reissued = release('1.5.0');
    result = await runInstaller(`file://${path.join(releases, '1.5.0')}`, ['--update', '--version', '1.5.0', '--package', reissued.tarball, '--sha256', '0'.repeat(64), '--manifest', reissued.manifest, '--signature', reissued.signature], { ACTIVE: '0' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /does not verify/);
    assert.equal(current(), 'versions/1.4.0');
    assert.doesNotMatch(result.calls, /stop patterm\.service/);

    // There is no automatic binary-only rollback. Previous bits stay for a
    // manual recovery with the matching backup set.
    result = await runInstaller(`file://${path.join(releases, '1.3.0')}`, ['--rollback'], { ACTIVE: '0' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Usage/);
    assert.equal(current(), 'versions/1.4.0');
    assert.doesNotMatch(result.calls, /stop patterm\.service/);
    assert.equal(fs.readFileSync(path.join(share, 'patterm/previous'), 'utf8').trim(), 'versions/1.3.0');

    result = await runInstaller(`file://${path.join(releases, '1.2.0')}`, ['--update'], { ACTIVE: '0' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /newer than 1\.2\.0/);
    assert.doesNotMatch(result.calls, /stop patterm\.service/);

    // A failed start keeps the new version but directs to a matching backup
    // restore, never to running the old binary over migrated data.
    result = await runInstaller(`file://${path.join(releases, '1.5.0')}`, ['--update'], { ACTIVE: '0', FAILED: '0', HEALTH_FAIL: '1' });
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /restore the pre-upgrade backup set/);
    assert.doesNotMatch(result.stderr, /--rollback/);
    assert.equal(current(), 'versions/1.5.0');
    assert.equal(fs.readFileSync(path.join(share, 'patterm/previous'), 'utf8').trim(), 'versions/1.4.0');
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('the Rust installer adopts a source-built Rust install without touching its data or the old build', { skip: linuxOnly || !arch }, async (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-rust-adopt-'));
  const children = [];
  t.after(() => { for (const child of children) child.kill(); fs.rmSync(root, { recursive: true, force: true }); });
  const { release, runInstaller } = rustReleaseKit(root);
  const releases = path.join(root, 'releases');
  const sleep = execFileSync('bash', ['-c', 'command -v sleep'], { encoding: 'utf8' }).trim();
  release('0.9.0-beta.2');
  const url = (version) => `file://${path.join(releases, version)}`;

  // One synthetic machine per scenario, shaped like a ./install.sh build:
  // patterm.service runs <share>/<name>/target/release/patterm-server.
  let machines = 0;
  const machine = ({ name = 'patterm-desktop', version = '0.7.0', marker = true, staleTs = false, servicePath = '/opt/service-only/bin:/usr/bin:/bin' } = {}) => {
    const base = path.join(root, `machine-${++machines}`);
    const home = path.join(base, 'home');
    const share = path.join(base, 'share');
    const config = path.join(base, 'config');
    const source = path.join(share, name);
    const data = path.join(base, 'data dir');
    const envFile = path.join(config, 'patterm/patterm.env');
    const unitFile = path.join(config, 'systemd/user/patterm.service');
    const launcher = path.join(home, '.local/bin/patterm');
    const server = path.join(source, 'target/release/patterm-server');
    fs.mkdirSync(path.dirname(server), { recursive: true });
    // A copy of sleep, so the live process's /proc exe is this build's server.
    fs.copyFileSync(sleep, server);
    fs.chmodSync(server, 0o755);
    fs.mkdirSync(path.join(source, 'scripts'), { recursive: true });
    fs.writeFileSync(path.join(source, 'scripts/patterm.sh'), '#!/bin/bash\necho source-launcher\n', { mode: 0o755 });
    fs.writeFileSync(path.join(source, 'BUILD'), version === null ? 'commit=unknown\n' : `version=${version}\ncommit=${'b'.repeat(40)}\ndirty=true\n`);
    fs.mkdirSync(data, { recursive: true });
    fs.writeFileSync(path.join(data, 'app.db'), 'rust-data');
    fs.writeFileSync(path.join(data, 'history.db'), 'rust-history');
    if (marker) fs.writeFileSync(path.join(data, '.patterm-rust'), 'rust-release\n');
    fs.mkdirSync(path.dirname(envFile), { recursive: true });
    fs.writeFileSync(envFile, `# kept by hand\nHOME="${home}"\nSHELL="/bin/bash"\nPATH="${servicePath}"\nPATTERM_DATA_DIR="${data}"\nPATTERM_PORT="9911"\nPATTERM_PUBLIC_ORIGIN="https://box.example.ts.net"\nRUST_LOG="info,patterm_server=debug"\nPATTERM_EXTRA="a \\"b\\" \\$c"\n`);
    fs.writeFileSync(`${envFile}.ts-backup`, 'typescript-era settings');
    fs.mkdirSync(path.dirname(unitFile), { recursive: true });
    fs.writeFileSync(unitFile, `[Service]\nType=exec\nWorkingDirectory=${source}\nEnvironmentFile=${envFile}\nExecStart="${server}"\n`);
    fs.mkdirSync(path.dirname(launcher), { recursive: true });
    fs.symlinkSync(path.join(source, 'scripts/patterm.sh'), launcher);
    const desktop = path.join(share, 'applications/patterm.desktop');
    fs.mkdirSync(path.dirname(desktop), { recursive: true });
    fs.writeFileSync(desktop, `[Desktop Entry]\nName=Patterm (source)\nExec=${launcher}\n`);
    if (staleTs) {
      fs.mkdirSync(path.join(share, 'patterm/versions/0.4.0/dist/server/server'), { recursive: true });
      fs.writeFileSync(path.join(share, 'patterm/versions/0.4.0/dist/server/server/main.js'), 'typescript');
      fs.symlinkSync('versions/0.4.0', path.join(share, 'patterm/current'));
    }
    // The running service: this build's server, optionally holding app.db open.
    const live = async ({ dataDir = data, port = '9911', holdDb = true } = {}) => {
      const child = spawn('bash', ['-c', `${holdDb ? 'exec 3<"$DB"; ' : ''}exec "$SERVER" 300`], {
        env: { DB: path.join(data, 'app.db'), SERVER: server, PATTERM_DATA_DIR: dataDir, PATTERM_PORT: port }, stdio: 'ignore'
      });
      children.push(child);
      await new Promise((resolve, reject) => { child.once('spawn', resolve); child.once('error', reject); });
      // Wait for bash to exec into the server.
      for (let i = 0; i < 100 && fs.readlinkSync(`/proc/${child.pid}/exe`) !== fs.realpathSync(server); i++) await new Promise((resolve) => setTimeout(resolve, 10));
      return child;
    };
    const install = (args, extra = {}) => runInstaller(url('0.9.0-beta.2'), args, { HOME: home, XDG_DATA_HOME: share, XDG_CONFIG_HOME: config, ...extra });
    const snapshot = () => ({
      unit: fs.readFileSync(unitFile, 'utf8'),
      env: fs.readFileSync(envFile, 'utf8'),
      launcher: fs.readlinkSync(launcher),
      desktop: fs.readFileSync(desktop, 'utf8'),
      current: fs.existsSync(path.join(share, 'patterm/current')) ? fs.readlinkSync(path.join(share, 'patterm/current')) : null,
      data: fs.readdirSync(data).sort().map((file) => [file, fs.readFileSync(path.join(data, file), 'utf8')]),
      source: fs.readFileSync(path.join(source, 'scripts/patterm.sh'), 'utf8') + fs.readFileSync(path.join(source, 'BUILD'), 'utf8')
    });
    return { home, share, config, source, data, envFile, unitFile, launcher, desktop, server, live, install, snapshot };
  };
  const refused = async (box, args, extra, pattern) => {
    const before = box.snapshot();
    const result = await box.install(args, extra);
    assert.notEqual(result.status, 0, result.stdout);
    assert.match(result.stderr, pattern);
    assert.doesNotMatch(result.calls, /stop patterm\.service|import/, 'nothing was stopped or imported');
    assert.deepEqual(box.snapshot(), before, 'the unit, settings, launcher, current, data and old build are unchanged');
    assert.equal(fs.existsSync(path.join(box.share, 'patterm/versions/0.9.0-beta.2')), false);
    return result;
  };

  // The reported mixed state: the unit runs the Rust build, a stale
  // TypeScript current is left over, and the Rust data has no marker.
  const mixed = machine({ name: 'patterm-rune', marker: false, staleTs: true });
  let child = await mixed.live();
  const active = { ACTIVE: '0', MAIN_PID: String(child.pid) };
  await refused(mixed, ['--version', '0.9.0-beta.2'], active, /--update/);
  await refused(mixed, ['--version', '0.9.0-beta.2', '--migrate'], active, /already runs a Rust server.*--update instead of --migrate/);
  await refused(mixed, ['--update'], { ACTIVE: '0' }, /cannot identify the running patterm\.service process/);
  await refused(mixed, ['--update'], { ACTIVE: '0', MAIN_PID: String(process.pid) }, /running patterm\.service is not .*patterm-rune/);
  child.kill();
  child = await mixed.live({ dataDir: path.join(root, 'some other data') });
  await refused(mixed, ['--update'], { ACTIVE: '0', MAIN_PID: String(child.pid) }, /running service uses .*some other data.*names/);
  child.kill();
  child = await mixed.live({ port: '8787' });
  await refused(mixed, ['--update'], { ACTIVE: '0', MAIN_PID: String(child.pid) }, /listens on 8787/);
  child.kill();
  // Without the server holding app.db, nothing proves the data is Rust; a
  // healthy HTTP answer on the port is not taken as proof.
  child = await mixed.live({ holdDb: false });
  await refused(mixed, ['--update'], { ACTIVE: '0', MAIN_PID: String(child.pid) }, /cannot confirm it is Rust data/);
  await refused(mixed, ['--update'], {}, /cannot confirm it is Rust data/);
  child.kill();
  child = await mixed.live();
  const live = { ACTIVE: '0', MAIN_PID: String(child.pid) };
  // Data a newer build migrated is refused by the verified release itself,
  // before anything stops; the BUILD version alone is not trusted for that.
  await refused(mixed, ['--update'], { ...live, SCHEMA_NEWER: '1' }, /cannot use the data in .*unknown migrations: 20991231000000_future/);
  fs.mkdirSync(path.join(mixed.home, '.local/bin/patterm.new'));
  await refused(mixed, ['--update'], live, /patterm\.new is a directory/);
  fs.rmdirSync(path.join(mixed.home, '.local/bin/patterm.new'));

  // A failure after the service stopped, before the new server started,
  // puts everything back and restarts the old build.
  const before = mixed.snapshot();
  let result = await mixed.install(['--update'], { ...live, INSTALL_SERVICE_FAIL: '1' });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /synthetic install-service failure/);
  assert.match(result.calls, /stop patterm\.service[\s\S]*start patterm\.service/);
  const after = mixed.snapshot();
  assert.deepEqual({ ...after, data: undefined }, { ...before, data: undefined }, 'unit, settings, launcher, current and old build are restored');
  assert.deepEqual(after.data.filter(([file]) => file !== '.patterm-rust'), before.data, 'the databases are untouched');

  // The rerun completes the move into the release layout. Links planted at
  // the old fixed temporary names are never written through, and this
  // shell's own Patterm settings do not reach the schema check.
  const victim = path.join(root, 'victim');
  fs.writeFileSync(victim, 'victim');
  fs.chmodSync(victim, 0o644);
  fs.symlinkSync(victim, path.join(mixed.share, 'patterm/previous.new'));
  fs.symlinkSync(victim, `${mixed.envFile}.merged`);
  result = await mixed.install(['--update'], { ...live, PATTERM_PORT: 'not-a-port', PATTERM_PUBLIC_ORIGIN: 'not an origin' });
  assert.equal(fs.readFileSync(victim, 'utf8'), 'victim');
  assert.equal(fs.statSync(victim).mode & 0o777, 0o644);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.calls, /^minisign -q -V -P /m, 'the release is checked with the installer key');
  assert.match(result.calls, /stop patterm\.service[\s\S]*start patterm\.service/);
  assert.equal(fs.readlinkSync(path.join(mixed.share, 'patterm/current')), 'versions/0.9.0-beta.2');
  assert.equal(fs.readFileSync(path.join(mixed.share, 'patterm/previous'), 'utf8').trim(), mixed.source);
  assert.ok(fs.existsSync(path.join(mixed.share, 'patterm/versions/0.4.0/dist/server/server/main.js')), 'the stale TypeScript version is left alone');
  assert.equal(mixed.snapshot().source, before.source, 'the old build is untouched');
  assert.deepEqual(mixed.snapshot().data, [...before.data, ['.patterm-rust', 'rust-release\n']].sort(), 'the data is kept and marked');
  const unit = fs.readFileSync(mixed.unitFile, 'utf8');
  assert.match(unit, new RegExp(`ExecStart="${mixed.share.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}/patterm/current/target/release/patterm-server"`));
  const env = fs.readFileSync(mixed.envFile, 'utf8');
  assert.equal(env, before.env, 'unchanged settings, comments and extra variables stay byte for byte');
  assert.equal(fs.statSync(mixed.envFile).mode & 0o777, 0o600);
  assert.ok(result.calls.includes(`migrate-status PATTERM_DATA_DIR=${mixed.data}\n`), result.calls);
  assert.equal(fs.readFileSync(path.join(mixed.config, 'patterm/patterm-launcher.pre-release-backup'), 'utf8').trim(), path.join(mixed.source, 'scripts/patterm.sh'));
  assert.equal(fs.readFileSync(path.join(mixed.config, 'patterm/patterm.desktop.pre-release-backup'), 'utf8'), before.desktop);
  assert.match(result.stdout, /To go back to .*patterm-rune:[\s\S]*ln -sfnT .*patterm-rune\/scripts\/patterm\.sh .*patterm\.new && mv -T [\s\S]*patterm\.desktop\.pre-release-backup[\s\S]*systemctl --user start patterm\.service/);
  for (const line of [`PATTERM_DATA_DIR="${mixed.data}"`, 'PATTERM_PORT="9911"', 'PATTERM_PUBLIC_ORIGIN="https://box.example.ts.net"', 'PATH="/opt/service-only/bin:/usr/bin:/bin"', `HOME="${mixed.home}"`, 'RUST_LOG="info,patterm_server=debug"', 'PATTERM_EXTRA="a \\"b\\" \\$c"']) {
    assert.ok(env.includes(`${line}\n`), `${line} in\n${env}`);
  }
  assert.equal(fs.readFileSync(`${mixed.envFile}.ts-backup`, 'utf8'), 'typescript-era settings', 'the TypeScript backup is not overwritten');
  assert.equal(fs.readFileSync(`${mixed.unitFile}.pre-release-backup`, 'utf8'), before.unit);
  assert.equal(fs.readFileSync(`${mixed.envFile}.pre-release-backup`, 'utf8'), before.env);
  assert.equal(fs.statSync(`${mixed.envFile}.pre-release-backup`).mode & 0o777, 0o600);
  assert.equal(fs.readlinkSync(mixed.launcher), path.join(mixed.share, 'patterm/current/scripts/patterm.sh'));
  assert.equal(fs.readFileSync(path.join(mixed.source, 'scripts/patterm.sh'), 'utf8'), '#!/bin/bash\necho source-launcher\n', 'the old launcher was not written through');
  assert.match(result.stdout, /untouched in .*patterm-rune/);
  // Once on the release layout, the same version is not reinstalled.
  result = await mixed.install(['--update'], live);
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /already current/);
  assert.doesNotMatch(result.calls, /stop patterm\.service/);
  child.kill();

  // The devbox shape: no release layout at all and a marked data directory.
  // Pre-release ordering decides the downgrade guard.
  for (const [version, ok] of [['0.9.0-beta.3', false], ['0.9.0', false], ['0.9.0-beta.10', false], ['0.9.0-alpha.9', true], ['0.8.9', true], ['0.9.0-beta.2', true]]) {
    const box = machine({ version });
    child = await box.live();
    const env = { ACTIVE: '0', MAIN_PID: String(child.pid) };
    if (ok) {
      result = await box.install(['--update'], env);
      assert.equal(result.status, 0, `${version}: ${result.stderr}`);
      assert.equal(fs.readlinkSync(path.join(box.share, 'patterm/current')), 'versions/0.9.0-beta.2');
    } else {
      await refused(box, ['--update'], env, new RegExp(`${version.replace(/\./g, '\\.')} is newer than 0\\.9\\.0-beta\\.2`));
    }
    child.kill();
  }
  const unversioned = machine({ version: null });
  await refused(unversioned, ['--update'], {}, /names no version/);

  // A stopped service with marked data moves over without being started.
  const stopped = machine();
  result = await stopped.install(['--update'], { SCHEMA_PENDING: '1' });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /will apply 1 database migration/);
  assert.doesNotMatch(result.calls, /stop patterm\.service|start patterm\.service/);
  assert.equal(fs.readlinkSync(path.join(stopped.share, 'patterm/current')), 'versions/0.9.0-beta.2');

  // A settings file the installer would not read, or a drop-in that could
  // change the command, leaves too much doubt.
  const elsewhere = machine();
  fs.writeFileSync(elsewhere.unitFile, fs.readFileSync(elsewhere.unitFile, 'utf8').replace(/EnvironmentFile=.*/, 'EnvironmentFile=/etc/patterm.env'));
  await refused(elsewhere, ['--update'], {}, /reads its settings from \/etc\/patterm\.env/);
  const dropIn = machine();
  fs.mkdirSync(`${dropIn.unitFile}.d`);
  await refused(dropIn, ['--update'], {}, /patterm\.service\.d may change/);

  // A failed first start of the new version keeps it and points at the way
  // back, never restarting the old build over possibly migrated data.
  const unhealthy = machine();
  child = await unhealthy.live();
  result = await unhealthy.install(['--update'], { ACTIVE: '0', MAIN_PID: String(child.pid), FAILED: '0', HEALTH_FAIL: '1' });
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /new version is kept[\s\S]*pre-release-backup/);
  assert.equal((result.calls.match(/start patterm\.service/g) ?? []).length, 1, 'the old build is not restarted');
  assert.equal(fs.readlinkSync(path.join(unhealthy.share, 'patterm/current')), 'versions/0.9.0-beta.2');
  child.kill();
});

test('the Rust packager stages an installer and no bundled runtime', { skip: linuxOnly || arch !== 'x64' }, () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-rust-package-'));
  try {
    const source = path.join(root, 'source');
    const out = path.join(root, 'out');
    fs.mkdirSync(source, { recursive: true });
    for (const file of ['LICENSE', 'THIRD_PARTY_NOTICES.md']) fs.writeFileSync(path.join(source, file), 'licence');
    fs.mkdirSync(path.join(source, 'dist/renderer'), { recursive: true });
    fs.writeFileSync(path.join(source, 'dist/renderer/index.html'), '<html></html>');
    fs.mkdirSync(path.join(source, 'target/release'), { recursive: true });
    for (const name of ['patterm-server', 'patterm-host', 'patterm-mcp', 'patterm-ws-daemon', 'patterm-sandbox-mcp']) fs.copyFileSync('/bin/true', path.join(source, 'target/release', name));
    fs.mkdirSync(path.join(source, 'ui/target/release'), { recursive: true });
    fs.copyFileSync('/bin/true', path.join(source, 'ui/target/release/patterm-ui'));
    fs.cpSync('scripts/release', path.join(source, 'scripts/release'), { recursive: true });
    const result = spawnSync('scripts/release/package-rust.sh', [
      '--version', '1.2.3', '--arch', 'x64', '--repo', 'example/patterm',
      '--out', out, '--root', source, '--commit', 'a'.repeat(40)
    ], { encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr);
    const names = fs.readdirSync(out);
    assert.deepEqual(names.sort(), ['install-rust.sh', 'patterm-1.2.3-linux-x64.tar.gz', 'patterm-1.2.3-linux-x64.tar.gz.sha256']);
    const listing = execFileSync('tar', ['-tzf', path.join(out, 'patterm-1.2.3-linux-x64.tar.gz')], { encoding: 'utf8' });
    assert.match(listing, /patterm-1\.2\.3-linux-x64\/scripts\/install-release\.sh/);
    assert.match(listing, /patterm-1\.2\.3-linux-x64\/scripts\/patterm\.sh/);
    assert.match(listing, /patterm-1\.2\.3-linux-x64\/target\/release\/patterm-ui$/m);
    assert.match(listing, /patterm-1\.2\.3-linux-x64\/target\/release\/patterm-ws-daemon$/m);
    assert.match(listing, /patterm-1\.2\.3-linux-x64\/target\/release\/patterm-sandbox-mcp$/m);
    assert.doesNotMatch(listing, /patterm-shell/);
    assert.doesNotMatch(listing, /\/runtime\/|\/electron\/|node_modules/);
    assert.doesNotMatch(fs.readFileSync(path.join(out, 'install-rust.sh'), 'utf8'), /@PATTERM_REPO@|@MINISIGN_PUBLIC_KEY@/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('the vault exporter unwraps a synthetic wrapped key into a new private file', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-vault-export-'));
  try {
    const source = path.join(root, 'data', 'secrets.key');
    const output = path.join(root, 'export', 'secrets.key');
    fs.mkdirSync(path.dirname(source), { recursive: true });
    const plain = crypto.randomBytes(32);
    const wrapped = JSON.stringify({ version: 1, wrapped: true, key: crypto.randomBytes(48).toString('base64') });
    fs.writeFileSync(source, wrapped, { mode: 0o600 });
    const module = await import('../scripts/release/export-secrets-key.cjs');
    const exporter = module.exportWrappedKey ?? module.default?.exportWrappedKey;
    assert.equal(typeof exporter, 'function');
    assert.equal(
      exporter({ source, output, decryptString: () => plain.toString('base64') }),
      output
    );
    assert.deepEqual(JSON.parse(fs.readFileSync(output, 'utf8')), {
      version: 1,
      wrapped: false,
      key: plain.toString('base64')
    });
    if (process.platform !== 'win32') assert.equal(fs.statSync(output).mode & 0o777, 0o600);
    assert.equal(fs.readFileSync(source, 'utf8'), wrapped, 'the wrapped source is unchanged');
    assert.throws(
      () => exporter({ source, output, decryptString: () => plain.toString('base64') }),
      /already exists/
    );
    assert.throws(
      () => exporter({ source, output: source, decryptString: () => plain.toString('base64') }),
      /must not be the wrapped/
    );
    assert.throws(
      () => exporter({ source, output: path.join(path.dirname(source), 'new.secrets.key'), decryptString: () => plain.toString('base64') }),
      /outside the data directory/
    );
    const alias = path.join(root, 'data-link');
    fs.symlinkSync(path.dirname(source), alias, 'junction');
    const viaAlias = path.join(path.dirname(source), 'via-alias.key');
    assert.throws(
      () => exporter({ source: path.join(alias, 'secrets.key'), output: viaAlias, decryptString: () => plain.toString('base64') }),
      /outside the data directory/
    );
    assert.equal(fs.existsSync(viaAlias), false, 'a symlinked data alias never receives the plain key');
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});


test('the exporter runs when Electron dynamically imports its argument entry', () => {
  const exporter = path.resolve('scripts/release/export-secrets-key.cjs');
  const probe = spawnSync(process.execPath, ['--input-type=module', '-e', `
    import { pathToFileURL } from 'node:url';
    import { resolve } from 'node:path';
    const filePath = resolve(${JSON.stringify(exporter)});
    process.argv = [process.execPath, filePath, '--help'];
    await import(pathToFileURL(filePath).toString());
  `], { cwd: process.cwd(), encoding: 'utf8' });
  assert.equal(probe.status, 0, probe.stderr);
  assert.match(probe.stdout, /^Usage: electron export-secrets-key\.cjs/);
});
