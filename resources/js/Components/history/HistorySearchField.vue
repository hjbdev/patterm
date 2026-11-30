<template>
  <!-- Lined up with the rows below it, in a container with the same padding:
       the icon sits in their icon column (8px inset, 16px slot) and the text
       starts with their titles. -->
  <div class="relative">
    <Search class="pointer-events-none absolute left-[9px] top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" aria-hidden="true" />
    <input
      v-model="query"
      type="search"
      aria-label="Search history"
      placeholder="Search history"
      class="h-8 w-full rounded-tab bg-transparent pl-[34px] pr-1.5 text-[14px] outline-none transition-colors placeholder:text-muted-foreground hover:bg-muted/30 focus:bg-muted/40"
    />
  </div>
</template>

<script setup lang="ts">
import { Search } from 'lucide-vue-next';

const query = defineModel<string>({ required: true });
</script>
