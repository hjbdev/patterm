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

test('the Rust installer verifies, switches, updates in place, and refuses unsafe recovery', { skip: linuxOnly || !arch }, async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'patterm-rust-release-'));
  try {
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
    executable(path.join(bin, 'systemctl'), 'echo "systemctl $*" >> "$CALLS"\ncase "$2" in is-active) exit "${ACTIVE:-3}" ;; is-failed) exit "${FAILED:-1}" ;; cat) exit 0 ;; esac\nexit 0');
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
    mkdir -p "$out"
    printf '[Service]\\nExecStart=%s/target/release/patterm-server\\nEnvironmentFile=%s/patterm.env\\n' "$PWD" "$out" > "$out/patterm.service"
    printf 'PATTERM_PORT="%s"\\nPATTERM_PUBLIC_ORIGIN="%s"\\nPATTERM_DATA_DIR="%s"\\n' "$port" "$origin" "$data" > "$out/patterm.env"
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
        ['target/release/patterm-shell', '#!/bin/bash\nexit 0\n'],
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
    for (const name of ['patterm-server', 'patterm-host', 'patterm-shell', 'patterm-mcp']) fs.copyFileSync('/bin/true', path.join(source, 'target/release', name));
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
