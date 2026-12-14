#!/usr/bin/env node
// Prints the Android versionCode for a release version.
// Usage: android-version.mjs <version>
//
// versionCode = ((major * 100 + minor) * 100 + patch) * 1000 + stage, where
// stage is 100 + N for alpha.N (N up to 99), 200 + N for beta.N, 300 + N for rc.N and 999
// for a final release. This follows SemVer order, so every later release
// upgrades in place. 0.9.0-beta.3 is 900203, above the development builds
// (1 to 15). Any other suffix or out-of-range segment is refused rather
// than producing a code that could sort wrongly.
const STAGES = { alpha: 100, beta: 200, rc: 300 };
// Android requires versionCode <= 2100000000.
const MAX_MAJOR = 209;
const MIN_CODE = 16;

export function androidVersionCode(version) {
  const match = /^(\d+)\.(\d+)\.(\d+)(?:-(alpha|beta|rc)\.(\d+))?$/.exec(version ?? '');
  if (!match) throw new Error(`${version} is not X.Y.Z with an optional alpha.N, beta.N or rc.N suffix`);
  const [major, minor, patch, number] = [match[1], match[2], match[3], match[5] ?? '0'].map((part) => {
    if (part.length > 1 && part.startsWith('0')) throw new Error(`${version} has a leading zero`);
    return Number(part);
  });
  if (major > MAX_MAJOR) throw new Error(`major ${major} exceeds ${MAX_MAJOR}`);
  if (minor > 99 || patch > 99) throw new Error(`minor and patch must be 0 to 99 in ${version}`);
  if (number > 99) throw new Error(`prerelease number must be 0 to 99 in ${version}`);
  const stage = match[4] ? STAGES[match[4]] + number : 999;
  const code = ((major * 100 + minor) * 100 + patch) * 1000 + stage;
  if (code < MIN_CODE) throw new Error(`versionCode ${code} does not exceed development build 15`);
  return code;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  try {
    process.stdout.write(`${androidVersionCode(process.argv[2])}\n`);
  } catch (error) {
    console.error(`android-version: ${error.message}`);
    process.exit(1);
  }
}
