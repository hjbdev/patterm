<template>
  <!-- A past conversation's mark, as the sidebar leads its rows: the status
       ring at rest, with the subagent count inside it. -->
  <span class="relative inline-flex h-3.5 w-3.5 shrink-0" aria-hidden="true">
    <span class="pointer-events-none absolute inset-0 flex items-center justify-center"><StatusRing :moving="false" /></span>
    <RingCount v-if="count" :count="count" class="text-muted-foreground" />
  </span>
</template>

<script setup lang="ts">
import RingCount from '../RingCount.vue';
import StatusRing from '../StatusRing.vue';

defineProps<{ count?: number | undefined }>();
</script>
