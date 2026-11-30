<template>
  <!-- The project's pages, opening above the sidebar's footer or beside the rail.
       It reads what's new on each only while open. -->
  <Popover v-model:open="open">
    <PopoverTrigger as-child>
      <button
        type="button"
        :aria-label="rail ? 'Library' : undefined"
        :title="rail ? 'Library' : undefined"
        :class="rail
          ? ['flex h-8 w-8 items-center justify-center rounded-tab text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring data-[state=open]:bg-muted/50 data-[state=open]:text-foreground', onPage && 'bg-primary/10 text-foreground']
          : ['flex h-8 items-center gap-2 rounded-tab px-2 text-[13.5px] text-muted-foreground transition-colors hover:bg-muted/50 hover:text-foreground focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring data-[state=open]:bg-muted/50 data-[state=open]:text-foreground', onPage && 'bg-primary/10 text-foreground']"
      >
        <Library class="h-4 w-4" aria-hidden="true" /><span v-if="!rail">Library</span>
      </button>
    </PopoverTrigger>
    <PopoverContent :side="rail ? 'right' : 'top'" :align="rail ? 'end' : 'start'" :side-offset="6" class="w-80 p-1.5">
      <LibraryRows compact @navigate="open = false" />
    </PopoverContent>
  </Popover>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue';
import { Library } from 'lucide-vue-next';
import LibraryRows from '../LibraryRows.vue';
import { Popover, PopoverContent, PopoverTrigger } from '../ui/popover';
import { useSidebar } from './sidebarContext';

defineProps<{ rail?: boolean }>();
const sidebar = useSidebar();
const open = ref(false);
// Marked while one of its pages is showing.
const onPage = computed(() => sidebar.page.value !== null);
</script>
