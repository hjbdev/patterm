import { settingsApi } from '../api/client';
import type { IdleCompaction, IdleCompactionSettings as Settings } from '../api/generated/settings';

export type IdleCompactionHarness = keyof Settings;
export type IdleCompactionSettings = Settings;

export async function loadIdleCompactionSettings(host?: string | null): Promise<{ settings: IdleCompactionSettings; afterMinutes: Partial<Record<IdleCompactionHarness, number>> }> {
  if (!host && window.patterm.idleCompactionSettings) return await window.patterm.idleCompactionSettings() as IdleCompaction;
  // A paired host's settings go there through this server's relay.
  return await settingsApi.idleCompaction(host ?? undefined);
}

export async function saveIdleCompactionSettings(settings: IdleCompactionSettings, host?: string | null): Promise<IdleCompactionSettings> {
  if (!host && window.patterm.idleCompactionSettingsUpdate) return await window.patterm.idleCompactionSettingsUpdate(settings);
  return await settingsApi.updateIdleCompaction(settings, host ?? undefined);
}
