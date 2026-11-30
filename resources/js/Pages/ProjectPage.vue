<template>
  <!-- A project's own page. On a phone it's the list of its agents; on desktop
       the empty composer is home. -->
  <PhoneHome v-if="phoneLayout" />
  <TerminalPage v-else />
</template>

<script setup lang="ts">
defineOptions({ name: 'ProjectPage' });
import PhoneHome from '../Components/Phone/PhoneHome.vue';
import { phoneLayout } from '../lib/phoneLayout';
import TerminalPage from './TerminalPage.vue';
</script>
