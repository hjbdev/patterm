import type { IdleCompaction, IdleCompactionSettings as Settings } from '../api/generated/settings';

export type IdleCompactionHarness = keyof Settings;
export type IdleCompactionSettings = Settings;

// A paired host, and the desktop app, still answer the owner tools.
export async function loadIdleCompactionSettings(host?: string | null): Promise<{ settings: IdleCompactionSettings; afterMinutes: Partial<Record<IdleCompactionHarness, number>> }> {
  if (!host && window.patterm.idleCompactionSettings) return await window.patterm.idleCompactionSettings() as IdleCompaction;
  return await window.patterm.call('settings_idle_compaction_get', {}, host ?? undefined) as { settings: IdleCompactionSettings; afterMinutes: Partial<Record<IdleCompactionHarness, number>> };
}

export async function saveIdleCompactionSettings(settings: IdleCompactionSettings, host?: string | null): Promise<IdleCompactionSettings> {
  if (!host && window.patterm.idleCompactionSettingsUpdate) return await window.patterm.idleCompactionSettingsUpdate(settings);
  return await window.patterm.call('settings_idle_compaction_update', settings, host ?? undefined) as IdleCompactionSettings;
}
