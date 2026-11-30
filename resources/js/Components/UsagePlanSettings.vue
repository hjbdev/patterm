<template>
  <SettingsPanel title="Usage">
    <template #description>What each subscription costs, so the Usage page can compare it with what its quota buys at API prices. Leave a price empty to skip that comparison.</template>
    <p v-if="error" role="alert" class="text-xs text-destructive">{{ error }}</p>
    <SettingsSection title="Plans" scope="usage_plans">
      <SettingsRow v-for="row in PLANS" :key="row.harness" :label="row.label" :description="row.description" :html-for="`usage-plan-${row.harness}`" :save-key="`usage_plans.plans.${row.harness}`">
        <div class="flex items-center gap-2">
          <Input
            :id="`usage-plan-${row.harness}`"
            type="number"
            min="0"
            step="any"
            inputmode="decimal"
            placeholder="Not set"
            class="h-8 w-28 text-right text-xs tabular-nums"
            :model-value="draft?.plans[row.harness] ?? ''"
            :disabled="!draft"
            @update:model-value="(value) => setPrice(row.harness, value)"
            @blur="flushTyping"
          />
          <span class="w-20 text-xs text-muted-foreground">{{ draft?.currency ?? '' }} a month</span>
        </div>
      </SettingsRow>
      <SettingsRow label="Currency" description="The three-letter code your plans are billed in, such as GBP." html-for="usage-currency" save-key="usage_plans.currency">
        <Input id="usage-currency" maxlength="3" class="h-8 w-20 text-xs uppercase" :model-value="draft?.currency ?? ''" :disabled="!draft" @update:model-value="setCurrency" @blur="flushTyping" />
      </SettingsRow>
      <SettingsRow label="Value of a US dollar" description="How much of your currency a dollar buys, to convert API prices. Patterm doesn't look up exchange rates; update it yourself." html-for="usage-rate" save-key="usage_plans.usdRate">
        <Input id="usage-rate" type="number" min="0" step="any" inputmode="decimal" class="h-8 w-28 text-right text-xs tabular-nums" :model-value="draft?.usdRate ?? ''" :disabled="!draft" @update:model-value="setRate" @blur="flushTyping" />
      </SettingsRow>
    </SettingsSection>
    <SettingsSection title="Alerts" scope="usage_plans">
      <SettingsRow label="Runaway threads" description="Notify you when one thread uses about 5% of a weekly quota in an hour, or keeps going for over 6 hours and uses 5% of the week. Once per thread and window." html-for="usage-runaway" save-key="usage_plans.runawayAlerts" toggle>
        <Switch id="usage-runaway" :model-value="draft?.runawayAlerts ?? true" :disabled="!draft" @update:model-value="setAlerts" />
      </SettingsRow>
    </SettingsSection>
  </SettingsPanel>
</template>

<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, shallowRef } from 'vue';
import { autosave } from '../Composables/useSettingsAutosave';
import { errorMessage } from '../lib/utils';
import { loadUsagePlanSettings, saveUsagePlanSettings, type UsagePlanSettings } from '../lib/usage';
import SettingsPanel from './settings/SettingsPanel.vue';
import SettingsRow from './settings/SettingsRow.vue';
import SettingsSection from './settings/SettingsSection.vue';
import { useSettingsHost } from './settings/settingsHost';
import { Input } from './ui/input';
import { Switch } from './ui/switch';

type PlanHarness = keyof UsagePlanSettings['plans'];
const PLANS: Array<{ harness: PlanHarness; label: string; description: string }> = [
  { harness: 'claude', label: 'Claude', description: 'Your Claude subscription, which Claude Code uses.' },
  { harness: 'codex', label: 'ChatGPT', description: 'Your ChatGPT plan, which Codex and OpenCode\'s GPT models use.' },
  { harness: 'agy', label: 'Google AI', description: 'Your Google AI plan, which Antigravity uses.' }
];

const host = useSettingsHost().value;
const draft = shallowRef<UsagePlanSettings | null>(null);
const error = ref('');

function number(value: string | number): number | null {
  const parsed = typeof value === 'number' ? value : Number.parseFloat(value);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : null;
}
function setPrice(harness: PlanHarness, value: string | number): void {
  if (!draft.value) return;
  draft.value = { ...draft.value, plans: { ...draft.value.plans, [harness]: value === '' ? null : number(value) } };
  persistAfterTyping(`usage_plans.plans.${harness}`);
}
function setCurrency(value: string | number): void {
  if (!draft.value) return;
  const currency = String(value).trim().toUpperCase();
  draft.value = { ...draft.value, currency };
  if (/^[A-Z]{3}$/.test(currency)) persistAfterTyping('usage_plans.currency');
}
function setRate(value: string | number): void {
  if (!draft.value) return;
  const rate = number(value);
  if (!rate) return;
  draft.value = { ...draft.value, usdRate: rate };
  persistAfterTyping('usage_plans.usdRate');
}
function setAlerts(enabled: boolean): void {
  if (!draft.value) return;
  draft.value = { ...draft.value, runawayAlerts: enabled };
  persist('usage_plans.runawayAlerts');
}

// Saves run one at a time and each sends the latest values.
let saving: Promise<unknown> = Promise.resolve();
function persist(key: string): void {
  saving = saving.then(() => autosave(key, async () => {
    if (draft.value && /^[A-Z]{3}$/.test(draft.value.currency)) await saveUsagePlanSettings(draft.value, host);
  }));
}
let typingTimer: ReturnType<typeof setTimeout> | undefined;
let typingKey = '';
function persistAfterTyping(key: string): void {
  clearTimeout(typingTimer);
  typingKey = key;
  typingTimer = setTimeout(flushTyping, 600);
}
function flushTyping(): void {
  if (!typingTimer) return;
  clearTimeout(typingTimer);
  typingTimer = undefined;
  persist(typingKey);
}
onBeforeUnmount(flushTyping);

onMounted(async () => {
  try {
    draft.value = await loadUsagePlanSettings(host);
  } catch (caught) {
    error.value = errorMessage(caught);
  }
});
</script>
