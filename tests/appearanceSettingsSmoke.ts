import assert from 'node:assert/strict';
import { appearanceSettingsInput } from '../app/Services/SettingsService';
import { readRecentProjectIds, rememberRecentProject, shownRecentProjects } from '../resources/js/lib/recentProjects';
import { applyUiFont, CONVERSATION_BREAKOUT_OPTIONS, CONVERSATION_WIDTH_OPTIONS, effectiveConversationFontSizePx, effectiveTerminalFontSizePx, normalizeAppearanceSettings, UI_FONT_OPTIONS, TERMINAL_FONT_OPTIONS, resolveTerminalFontFamily } from '../resources/js/appearance/AppearanceSettings';

for (const [key, options] of [['uiFont', UI_FONT_OPTIONS], ['terminalFont', TERMINAL_FONT_OPTIONS]] as const) {
  for (const option of options) {
    const saved = appearanceSettingsInput.parse({ [key]: { preset: option.value, customFamily: 'Comic Code' } });
    const restored = normalizeAppearanceSettings(JSON.parse(JSON.stringify(saved)));
    assert.equal(restored[key].preset, option.value, `${key}: ${option.value} survives save and reload`);
    assert.equal(restored[key].customFamily, 'Comic Code');
  }
  assert.throws(() => appearanceSettingsInput.parse({ [key]: { preset: 'unknown' } }));
}
assert.equal(appearanceSettingsInput.parse({}).terminalFont.preset, 'jetbrains-nerd', 'existing default is preserved');
assert.match(resolveTerminalFontFamily(normalizeAppearanceSettings(null)), /"JetBrains Mono"/, 'installed Nerd Font falls back to bundled JetBrains Mono');

for (const option of TERMINAL_FONT_OPTIONS.filter((candidate) => candidate.value !== 'custom')) {
  assert.match(option.family, /, "Cascadia Mono", Consolas, monospace$/, `${option.value}: Windows monospace fonts precede the generic family`);
}
assert.match(resolveTerminalFontFamily(normalizeAppearanceSettings({ terminalFont: { preset: 'system-mono', customFamily: '' } })), /^ui-monospace, SFMono-Regular, Menlo, "Cascadia Mono", Consolas, monospace$/);

assert.equal(appearanceSettingsInput.parse({}).terminalContainer, true);
assert.equal(normalizeAppearanceSettings(null).terminalContainer, true);
assert.equal(appearanceSettingsInput.parse({}).diffViewer, 'drawer', 'the file tree is the default diff layout');
assert.equal(normalizeAppearanceSettings(JSON.parse(JSON.stringify(appearanceSettingsInput.parse({ diffViewer: 'deck' })))).diffViewer, 'deck');
assert.equal(normalizeAppearanceSettings({ diffViewer: 'dock' as never }).diffViewer, 'drawer', 'unknown layouts fall back to the file tree');
assert.throws(() => appearanceSettingsInput.parse({ diffViewer: 'dock' }), 'the service rejects unknown layouts');
assert.equal(appearanceSettingsInput.parse({}).terminalFontSizePx, 14, 'terminal font size defaults to 14 px');
assert.equal(appearanceSettingsInput.parse({}).mobileTerminalFontSizePx, 12, 'mobile terminal font size defaults to 12 px');
assert.equal(normalizeAppearanceSettings({ mobileTerminalFontSizePx: 6 }).mobileTerminalFontSizePx, 10, 'mobile terminal font size clamps at min');
assert.equal(normalizeAppearanceSettings({ mobileTerminalFontSizePx: 40 }).mobileTerminalFontSizePx, 24, 'mobile terminal font size clamps at max');
assert.throws(() => appearanceSettingsInput.parse({ mobileTerminalFontSizePx: 9 }), 'service rejects mobile terminal font size under 10');
assert.throws(() => appearanceSettingsInput.parse({ mobileTerminalFontSizePx: 25 }), 'service rejects mobile terminal font size over 24');
assert.equal(appearanceSettingsInput.parse({}).conversationFontSizePx, 14, 'conversation font size defaults to 14 px');
assert.equal(appearanceSettingsInput.parse({}).mobileConversationFontSizePx, 14, 'mobile conversation font size defaults to 14 px');
assert.equal(normalizeAppearanceSettings({ mobileConversationFontSizePx: 8 }).mobileConversationFontSizePx, 12, 'mobile conversation font size clamps at min');
assert.equal(normalizeAppearanceSettings({ mobileConversationFontSizePx: 30 }).mobileConversationFontSizePx, 22, 'mobile conversation font size clamps at max');
assert.throws(() => appearanceSettingsInput.parse({ mobileConversationFontSizePx: 11 }), 'service rejects mobile conversation font size under 12');
assert.throws(() => appearanceSettingsInput.parse({ mobileConversationFontSizePx: 23 }), 'service rejects mobile conversation font size over 22');
const splitSizes = normalizeAppearanceSettings({ terminalFontSizePx: 16, mobileTerminalFontSizePx: 11, conversationFontSizePx: 18, mobileConversationFontSizePx: 13 });
assert.equal(effectiveTerminalFontSizePx(splitSizes, false), 16);
assert.equal(effectiveTerminalFontSizePx(splitSizes, true), 11);
assert.equal(effectiveConversationFontSizePx(splitSizes, false), 18);
assert.equal(effectiveConversationFontSizePx(splitSizes, true), 13);
assert.equal(appearanceSettingsInput.parse({}).conversationWidth, 'default', 'conversation width defaults to default');
assert.equal(appearanceSettingsInput.parse({}).conversationBreakout, 'off', 'conversation breakout defaults to off');
assert.equal(normalizeAppearanceSettings({ conversationFontSizePx: 8 }).conversationFontSizePx, 12, 'conversation font size clamps at min');
assert.equal(normalizeAppearanceSettings({ conversationFontSizePx: 30 }).conversationFontSizePx, 22, 'conversation font size clamps at max');
assert.throws(() => appearanceSettingsInput.parse({ conversationFontSizePx: 11 }), 'service rejects conversation font size under 12');
assert.throws(() => appearanceSettingsInput.parse({ conversationFontSizePx: 23 }), 'service rejects conversation font size over 22');
for (const width of CONVERSATION_WIDTH_OPTIONS) {
  const saved = appearanceSettingsInput.parse({ conversationWidth: width.value });
  assert.equal(normalizeAppearanceSettings(JSON.parse(JSON.stringify(saved))).conversationWidth, width.value);
}
for (const breakout of CONVERSATION_BREAKOUT_OPTIONS) {
  const saved = appearanceSettingsInput.parse({ conversationBreakout: breakout.value });
  assert.equal(normalizeAppearanceSettings(JSON.parse(JSON.stringify(saved))).conversationBreakout, breakout.value);
}
assert.throws(() => appearanceSettingsInput.parse({ conversationWidth: 'huge' }));
assert.throws(() => appearanceSettingsInput.parse({ conversationBreakout: 'bleed' }));
assert.equal(normalizeAppearanceSettings({ conversationWidth: 'huge' as never }).conversationWidth, 'default');
assert.equal(normalizeAppearanceSettings({ conversationBreakout: 'bleed' as never }).conversationBreakout, 'off');

// Recent projects: newest first, deduplicated, without the active or deleted ones.
const stored = new Map<string, string>();
const storage = { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => { stored.set(key, value); } };
let recent: string[] = [];
for (const id of ['a', 'b', 'c', 'b', 'd', 'e']) recent = rememberRecentProject(recent, id, storage);
assert.deepEqual(recent, ['e', 'd', 'b', 'c', 'a']);
assert.deepEqual(readRecentProjectIds(storage), recent, 'recent projects survive a reload');
assert.deepEqual(readRecentProjectIds({ getItem: () => '{broken' }), []);
const groups = ['a', 'b', 'c', 'e'].map((id) => ({ project: { id } }));
assert.deepEqual(shownRecentProjects(recent, groups, 'e').map((group) => group.project.id), ['b', 'c', 'a'], 'skips the active project and deleted ones, shows three');

const properties = new Map<string, string>();
Object.defineProperty(globalThis, 'document', { configurable: true, value: {
  documentElement: { style: { setProperty: (key: string, value: string) => properties.set(key, value) } },
  body: { style: {} }
} });
try {
  for (const enabled of [false, true]) {
    const saved = appearanceSettingsInput.parse({ terminalContainer: enabled });
    const restored = normalizeAppearanceSettings(JSON.parse(JSON.stringify(saved)));
    assert.equal(restored.terminalContainer, enabled);
    applyUiFont(restored);
    assert.equal(properties.get('--patterm-terminal-max-width'), enabled ? '960px' : 'none');
  }
  applyUiFont(normalizeAppearanceSettings({ conversationFontSizePx: 18, mobileConversationFontSizePx: 15, conversationWidth: 'narrow', conversationBreakout: 'wider' }));
  assert.equal(properties.get('--patterm-conversation-font-size'), '18px');
  assert.equal(properties.get('--patterm-conversation-max-width'), '42.5rem');
  assert.equal(properties.get('--patterm-conversation-breakout-max-width'), '62.5rem');
  assert.equal(properties.get('--patterm-conversation-breakout-justify'), 'center');
  applyUiFont(normalizeAppearanceSettings({ conversationFontSizePx: 18, mobileConversationFontSizePx: 15 }), true);
  assert.equal(properties.get('--patterm-conversation-font-size'), '15px');
  applyUiFont(normalizeAppearanceSettings({ conversationWidth: 'default', conversationBreakout: 'full' }));
  assert.equal(properties.get('--patterm-conversation-max-width'), '50rem');
  assert.equal(properties.get('--patterm-conversation-breakout-max-width'), '100cqi');
  applyUiFont(normalizeAppearanceSettings({ conversationWidth: 'full', conversationBreakout: 'wider' }));
  assert.equal(properties.get('--patterm-conversation-max-width'), '100%');
  assert.equal(properties.get('--patterm-conversation-breakout-max-width'), '0px');
  assert.equal(properties.get('--patterm-conversation-breakout-justify'), 'flex-start');
} finally {
  Reflect.deleteProperty(globalThis, 'document');
}
console.log('appearance settings smoke passed');
