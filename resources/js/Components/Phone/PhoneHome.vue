<template>
  <!-- A phone's Threads, or one project's list opened from Projects: the
       sidebar's list, with its controls at the top of the list. Bots have a
       tab of their own; terminals wait in the Library. -->
  <div data-phone-list class="flex h-full min-h-0 flex-col">
    <SidebarList placement="phone" :bots="false" class="min-h-0 flex-1" />
  </div>
</template>

<script setup lang="ts">
import SidebarList from '../Sidebar/SidebarList.vue';
</script>
