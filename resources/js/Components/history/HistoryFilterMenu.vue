<template>
  <!-- Which harness's conversations the list and search show, and whether
       search includes approval reviews. -->
  <DropdownMenu>
    <DropdownMenuTrigger as-child>
      <button
        type="button"
        :title="history.provider.value ? `Showing ${harnessLabel(history.provider.value)}` : 'Filter history'"
        aria-label="Filter history"
        class="flex h-8 shrink-0 items-center gap-1 rounded-tab px-1.5 text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring data-[state=open]:bg-muted/50"
        :class="(history.provider.value || history.searchReviews.value) && 'bg-primary/10 text-foreground'"
      >
        <AgentIcon v-if="history.provider.value" :harness="history.provider.value" class="h-3.5 w-3.5" />
        <ListFilter v-else class="h-4 w-4" aria-hidden="true" />
      </button>
    </DropdownMenuTrigger>
    <DropdownMenuContent align="end" class="w-60">
      <DropdownMenuRadioGroup :model-value="history.provider.value ?? 'all'" @update:model-value="history.setProvider($event === 'all' ? null : $event as HistoryProvider)">
        <DropdownMenuRadioItem value="all" class="text-[14px]">All harnesses</DropdownMenuRadioItem>
        <DropdownMenuRadioItem v-for="provider in PROVIDERS" :key="provider" :value="provider" class="gap-2 text-[14px]">
          <AgentIcon :harness="provider" class="h-3.5 w-3.5 text-muted-foreground" />{{ harnessLabel(provider) }}
        </DropdownMenuRadioItem>
      </DropdownMenuRadioGroup>
      <DropdownMenuSeparator />
      <DropdownMenuCheckboxItem v-model="history.searchReviews.value" class="text-[14px]" @select.prevent>Approval reviews in search</DropdownMenuCheckboxItem>
    </DropdownMenuContent>
  </DropdownMenu>
</template>

<script setup lang="ts">
import { ListFilter } from 'lucide-vue-next';
import AgentIcon from '../AgentIcon.vue';
import { DropdownMenu, DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSeparator, DropdownMenuTrigger } from '../ui/dropdown-menu';
import { injectHistoryFamilies, type HistoryProvider } from '../../Composables/useHistoryFamilies';
import { harnessLabel } from '../../lib/harnesses';

const PROVIDERS: HistoryProvider[] = ['claude', 'codex', 'opencode', 'agy'];
const history = injectHistoryFamilies();
</script>
