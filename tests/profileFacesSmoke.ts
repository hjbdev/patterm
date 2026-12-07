import assert from 'node:assert/strict';

import { harnessPresetSettingsInput, seededHarnessPresetSettings } from '../app/Harness/HarnessPresets';
import { HarnessPresetService } from '../app/Services/HarnessPresetService';
import type { SettingsService } from '../app/Services/SettingsService';
import { faceMarkup, randomLook, type ProfileLook } from '../resources/js/lib/faces';
import { harnessLaunches } from '../resources/js/lib/harnessLaunches';
import { composedRow, profileDetail, profileName, rosterRows, type Profile, type ProfileSettings } from '../resources/js/lib/profiles';

const base: ProfileLook = { color: 'pink', shape: 'egg', finish: 'soft', marking: 'belly', eyes: 'happy', mouth: 'cat', cheeks: true, hat: 'sprout', accent: 'lime', idle: 'bob' };

// Gradient and clip IDs come from the caller, so two faces never share them.
assert.match(faceMarkup(base, 24, 'face-a').body, /id="face-a-g".*url\(#face-a-g\)/s);

// Seeded faces are repeatable and valid.
assert.deepEqual(randomLook(7), randomLook(7));
for (let seed = 0; seed < 200; seed++) {
  const look = randomLook(seed);
  assert.doesNotMatch(faceMarkup(look, 20, 't').body, /undefined|NaN/);
  assert.equal(harnessPresetSettingsInput.parse({ presets: [{ id: 'p', harness: 'claude', name: 'P', look }] }).presets[0]?.look?.shape, look.shape);
}

// Names and details: each CLI's Default shows as the CLI, models lose their
// provider prefix.
assert.equal(profileName({ name: 'Default', harness: 'claude' }), 'Claude Code');
assert.equal(profileName({ name: 'Fable', harness: 'claude' }), 'Fable');
assert.equal(profileDetail({ harness: 'opencode', model: 'opencode-go/deepseek-v4.1-flash', reasoning: 'max' }), 'deepseek-v4.1-flash · max');
assert.equal(profileDetail({ harness: 'claude', model: null, reasoning: null }), 'Default model');
// The catalog's name wins when it lists the model.
const label = (harness: string, model: string) => harness === 'claude' && model === 'fable' ? 'Fable 5.1' : null;
assert.equal(profileDetail({ harness: 'claude', model: 'fable', reasoning: 'high' }, label), 'Fable 5.1 · high');
assert.equal(profileDetail({ harness: 'codex', model: 'fable', reasoning: null }, label), 'fable');

// One flat list: defaults first in CLI order, then the rest as made, only for
// installed CLIs. A CLI with no profiles still gets a row.
const profile = (id: string, harness: Profile['harness'], name: string, model: string | null = null): Profile => ({ id, harness, name, model, reasoning: null, serviceTier: null, look: null });
const settings: ProfileSettings = {
  presets: [profile('fable', 'claude', 'Fable', 'fable'), profile('d_codex', 'codex', 'Default', 'gpt-6.1-sol'), profile('d_claude', 'claude', 'Default'), profile('smarty', 'codex', 'Smartypants'), profile('work', 'opencode', 'Workhorse')],
  defaultPresetIdByHarness: { claude: 'd_claude', codex: 'd_codex', opencode: null, agy: null }
};
assert.deepEqual(rosterRows(settings, ['claude', 'codex', 'opencode'], null).map((row) => row.name), ['Claude Code', 'Codex', 'Workhorse', 'Fable', 'Smartypants']);
assert.deepEqual(rosterRows(settings, ['codex'], null).map((row) => row.presetId), ['d_codex', 'smarty']);
assert.deepEqual(rosterRows({ presets: [], defaultPresetIdByHarness: { claude: null, codex: null, opencode: null, agy: null } }, ['opencode'], null).map((row) => [row.name, row.presetId]), [['OpenCode', null]]);
assert.deepEqual(rosterRows(settings, ['agy'], null).map((row) => [row.name, row.harness]), [['Antigravity', 'agy']]);
// Another host launches each CLI with its own default, so local profiles don't apply.
assert.deepEqual(rosterRows(settings, ['claude', 'codex'], 'workstation').map((row) => [row.name, row.presetId, row.detail]), [['Claude Code', null, 'workstation’s default'], ['Codex', null, 'workstation’s default']]);

// A first message keeps its profile while listed, moves to the same CLI on
// another host, and has none where that CLI is missing.
const local = rosterRows(settings, ['claude', 'codex'], null);
const fable = local.find((row) => row.presetId === 'fable')!;
assert.equal(composedRow(local, fable)?.presetId, 'fable');
assert.equal(composedRow(rosterRows(settings, ['claude', 'codex'], 'workstation'), fable)?.key, 'remote:claude');
assert.equal(composedRow(rosterRows(settings, ['codex'], 'workstation'), fable), null);
assert.equal(composedRow(local, composedRow(rosterRows(settings, ['claude'], 'workstation'), fable)!)?.presetId, 'd_claude');

// Stored faces: seeded presets have none, an unreadable one falls back
// instead of failing the list, and agents don't see faces.
assert.equal(seededHarnessPresetSettings().presets[0]?.look, null);
const legacy = harnessPresetSettingsInput.parse({ presets: [{ id: 'old', harness: 'codex', name: 'Old' }] });
assert.equal(legacy.presets[0]?.look, null);
const unreadable = harnessPresetSettingsInput.parse({ presets: [{ id: 'new', harness: 'codex', name: 'New', look: { ...base, hat: 'top-hat' } }] });
assert.equal(unreadable.presets[0]?.look, null);
let stored = harnessPresetSettingsInput.parse({ presets: [{ id: 'fable', harness: 'claude', name: 'Fable', look: base }], defaultPresetIdByHarness: { claude: 'fable' } });
const service = new HarnessPresetService({ harnessPresets: () => stored, updateHarnessPresets: (value: unknown) => (stored = harnessPresetSettingsInput.parse(value)) } as unknown as SettingsService);
assert.equal('look' in service.describe().presets[0]!, false);
assert.equal(service.list().presets[0]?.look?.hat, 'sprout');
service.update({ ref: 'Fable', reasoning: 'high', model: 'fable' });
assert.equal(service.list().presets[0]?.look?.hat, 'sprout', 'Editing a preset keeps its face');
service.create({ harness: 'codex', name: 'Smartypants' });
assert.equal(service.list().presets[1]?.look, null);

// A first message written in the launch menu reaches the launch.
async function launchesCarryFirstMessage(): Promise<void> {
  const sent: Array<Record<string, unknown>> = [];
  await harnessLaunches.start({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude', preset: 'fable', initialPrompt: 'Fix the scroll' }, async (args) => { sent.push(args); return { session_id: 's1', process_id: 'process_1', harness: 'claude', name: 'Claude' }; }).finished;
  await harnessLaunches.start({ projectId: 'p1', targetProjectId: 'p1', harness: 'claude' }, async (args) => { sent.push(args); return { session_id: 's2', process_id: 'process_2', harness: 'claude', name: 'Claude' }; }).finished;
  assert.equal(sent[0]?.initial_prompt, 'Fix the scroll');
  assert.equal('initial_prompt' in sent[1]!, false);
}

void launchesCarryFirstMessage().then(() => console.log('profileFacesSmoke: ok'), (error: unknown) => {
  console.error(error);
  process.exitCode = 1;
});
