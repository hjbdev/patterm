#!/usr/bin/env electron
// One-shot pre-cutover export of an Electron-wrapped secrets.key.
//
// Run it with the Electron binary that belongs to the desktop app whose key
// ring entry protects the key, so safeStorage uses the same identity:
//
//   PATTERM_APP_NAME=patterm-desktop \
//     ./electron/electron scripts/release/export-secrets-key.cjs \
//     --data-dir "$HOME/.config/patterm-desktop" \
//     --out "$HOME/patterm-export/secrets.key"
//
// The output must be a new file outside the data directory. It is written
// 0600 with JSON `{"version":1,"wrapped":false,"key":"..."}` and is never
// printed. The source wrapped key is only read.
'use strict';

const fs = require('node:fs');
const path = require('node:path');

const KEY_BYTES = 32;
const MAX_KEY_FILE = 4096;

// Resolve the parent through existing symlinks, appending any missing tail
// components. The source and output then compare in one real namespace.
function canonicalThroughParent(file) {
  let parent = path.dirname(path.resolve(file));
  const missing = [];
  while (!fs.existsSync(parent)) {
    missing.unshift(path.basename(parent));
    const next = path.dirname(parent);
    if (next === parent) break;
    parent = next;
  }
  return path.join(fs.realpathSync(parent), ...missing, path.basename(file));
}

// Exported for a synthetic-wrapper smoke test; the Electron identity and
// safeStorage call stay in runCli() below.
function exportWrappedKey({ source, output, decryptString }) {
  const sourcePath = fs.realpathSync(source);
  const dataDir = fs.realpathSync(path.dirname(sourcePath));
  const canonicalOutput = canonicalThroughParent(output);
  output = path.resolve(output);
  if (canonicalOutput === sourcePath) throw new Error('--out must not be the wrapped secrets.key');
  if (canonicalOutput.startsWith(`${dataDir}${path.sep}`)) {
    throw new Error('--out must be outside the data directory');
  }
  if (fs.existsSync(output)) throw new Error(`${output} already exists; choose a new file`);
  const stat = fs.lstatSync(source);
  if (!stat.isFile() || stat.isSymbolicLink()) throw new Error(`${source} is not a regular file`);
  if (stat.size > MAX_KEY_FILE) throw new Error(`${source} is larger than ${MAX_KEY_FILE} bytes`);
  const wrapped = JSON.parse(fs.readFileSync(source, 'utf8'));
  if (wrapped.version !== 1 || wrapped.wrapped !== true || typeof wrapped.key !== 'string') {
    throw new Error(`${source} is not a version 1 Electron-wrapped key file`);
  }
  const decoded = String(decryptString(Buffer.from(wrapped.key, 'base64'))).trim();
  const key = Buffer.from(decoded, 'base64');
  if (key.length !== KEY_BYTES || key.toString('base64') !== decoded) {
    throw new Error('the decrypted secret key is not a 32-byte base64 value');
  }
  fs.mkdirSync(path.dirname(output), { recursive: true, mode: 0o700 });
  const body = JSON.stringify({ version: 1, wrapped: false, key: key.toString('base64') });
  const file = fs.openSync(output, 'wx', 0o600);
  try {
    fs.writeFileSync(file, body);
    fs.fsyncSync(file);
  } finally {
    fs.closeSync(file);
  }
  return output;
}

function usage() {
  return [
    'Usage: electron export-secrets-key.cjs --out FILE [--data-dir DIR] [--app-name NAME]',
    '',
    '--out       A new private file for the exported plain key. Required.',
    '--data-dir  The desktop data directory holding the wrapped secrets.key.',
    '--app-name  The Electron app identity that wrote it. Defaults to',
    '            PATTERM_APP_NAME or patterm-desktop.',
  ].join('\n');
}

function parseArguments(argv) {
  const options = {};
  for (let index = 1; index < argv.length; index++) {
    const argument = argv[index];
    if (argument === '-h' || argument === '--help') {
      options.help = true;
      continue;
    }
    if (!argument.startsWith('--')) continue;
    const value = argv[index + 1];
    if (value === undefined || value.startsWith('--')) throw new Error(`${argument} needs a value`);
    options[argument.slice(2)] = value;
    index++;
  }
  return options;
}

function runCli() {
  let options;
  try {
    options = parseArguments(process.argv);
  } catch (error) {
    process.stderr.write(`error: ${error instanceof Error ? error.message : String(error)}\n`);
    process.exitCode = 1;
    return;
  }
  if (options.help) {
    process.stdout.write(`${usage()}\n`);
    return;
  }
  let electron;
  try {
    electron = require('electron');
  } catch (error) {
    process.stderr.write(`error: run this with Electron: ${error instanceof Error ? error.message : String(error)}\n`);
    process.exitCode = 1;
    return;
  }
  const { app, safeStorage } = electron;
  const fail = (message) => {
    process.stderr.write(`error: ${message}\n`);
    app.exit(1);
  };
  try {
    if (!options.out) {
      fail(`--out is required\n${usage()}`);
      return;
    }
    const appName = options['app-name'] || process.env.PATTERM_APP_NAME || 'patterm-desktop';
    app.setName(appName);
    const dataDir = options['data-dir']
      ? path.resolve(options['data-dir'])
      : path.join(app.getPath('appData'), appName);
    app.setPath('userData', dataDir);

    app.whenReady().then(() => {
      try {
        if (!safeStorage.isEncryptionAvailable()) {
          throw new Error('Electron safeStorage is unavailable, so the wrapped key cannot be read');
        }
        if (process.platform === 'linux' && safeStorage.getSelectedStorageBackend() === 'basic_text') {
          throw new Error('Electron is using the unprotected basic_text store, not the app key ring');
        }
        const output = exportWrappedKey({
          source: path.join(dataDir, 'secrets.key'),
          output: options.out,
          decryptString: (sealed) => safeStorage.decryptString(sealed),
        });
        process.stdout.write(`exported the unwrapped key to ${output}\n`);
      } catch (error) {
        fail(error instanceof Error ? error.message : String(error));
      } finally {
        app.quit();
      }
    });
  } catch (error) {
    fail(error instanceof Error ? error.message : String(error));
  }
}

// Electron 42's default app loads this file with dynamic import(), so
// require.main is false even when it is the requested entry. The argument
// list still names that entry; a helper import does not.
function isEntryPoint() {
  if (require.main === module) return true;
  return process.argv.slice(1).some((argument) => {
    try {
      return fs.realpathSync(argument) === fs.realpathSync(__filename);
    } catch {
      return false;
    }
  });
}

if (isEntryPoint()) runCli();

module.exports = { exportWrappedKey };
