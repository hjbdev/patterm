<template>
  <Dialog :open="Boolean(projectActions.rename)" @update:open="(open) => { if (!open) projectActions.rename = null; }">
    <DialogContent class="sm:max-w-sm">
      <DialogHeader>
        <DialogTitle>Rename project</DialogTitle>
        <DialogDescription>Changes the name Patterm shows. The folder keeps its name.</DialogDescription>
      </DialogHeader>
      <form class="flex flex-col gap-3" @submit.prevent="submitRename">
        <Input v-model="name" aria-label="Project name" maxlength="200" />
        <p v-if="error" role="alert" class="text-sm text-destructive">{{ error }}</p>
        <DialogFooter><Button type="submit" :disabled="busy || !name.trim()">Save</Button></DialogFooter>
      </form>
    </DialogContent>
  </Dialog>

  <Dialog :open="Boolean(projectActions.remove)" @update:open="(open) => { if (!open) projectActions.remove = null; }">
    <DialogContent v-if="removing" class="sm:max-w-md">
      <DialogHeader>
        <DialogTitle>Remove {{ removing.project.name }}?</DialogTitle>
        <DialogDescription>This deletes everything Patterm holds for it and can’t be undone.</DialogDescription>
      </DialogHeader>
      <div class="space-y-2 text-sm text-muted-foreground">
        <p v-if="removing.liveAgents" class="text-foreground">{{ removing.liveAgents === 1 ? '1 agent is' : `${removing.liveAgents} agents are` }} running and will be stopped.</p>
        <p>Its agents and processes, worktree records, todos, scratchpads, links, routines, and conversation history are deleted.</p>
        <p>Files on disk stay: <span class="font-mono text-foreground">{{ removing.project.path }}</span>, its worktree folders, and its branches.</p>
      </div>
      <p v-if="error" role="alert" class="text-sm text-destructive">{{ error }}</p>
      <DialogFooter>
        <Button type="button" variant="ghost" :disabled="busy" @click="projectActions.remove = null">Cancel</Button>
        <Button type="button" variant="ghost" class="text-destructive hover:text-destructive" :disabled="busy" @click="submitRemove">Remove project</Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>

  <ProjectLogoDialog v-if="logoProject" v-model:open="logoOpen" :project="logoProject" />
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { projectActions } from '../Composables/useProjectActions';
import { useWorkbench } from '../Composables/useWorkbench';
import ProjectLogoDialog from './ProjectLogoDialog.vue';
import { Button } from './ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from './ui/dialog';
import { Input } from './ui/input';
import type { ProjectSummary } from '../types';

const { projects } = useWorkbench();
const route = useRoute();
const router = useRouter();
const name = ref('');
const busy = ref(false);
const error = ref('');

// Kept while the dialog closes, so its text doesn't blank mid-animation.
const removing = ref(projectActions.remove);
watch(() => projectActions.remove, (next) => { if (next) removing.value = next; });
watch(() => projectActions.rename, (project) => {
  if (!project) return;
  name.value = project.name;
  error.value = '';
});
watch(() => projectActions.remove, () => { error.value = ''; });

// The dialog reads the live project so it reflects a logo change made elsewhere.
const logoProject = computed<ProjectSummary | null>(() => projects.value.find((item) => item.project.id === projectActions.logoProjectId)?.project ?? null);
const logoOpen = computed({
  get: () => logoProject.value !== null,
  set: (open) => { if (!open) projectActions.logoProjectId = null; }
});

async function submitRename(): Promise<void> {
  const project = projectActions.rename;
  const next = name.value.trim();
  if (busy.value || !project || !next) return;
  if (await run(() => window.patterm.call('project_rename', { project_id: project.id, name: next }))) projectActions.rename = null;
}

async function submitRemove(): Promise<void> {
  const target = projectActions.remove;
  if (busy.value || !target) return;
  if (!await run(() => window.patterm.call('project_remove', { project_id: target.project.id }))) return;
  projectActions.remove = null;
  // Removing the project you're in leaves nothing to show, so go to the list.
  if (route.params.projectId === target.project.id) void router.push({ name: 'projects' });
}

async function run(call: () => Promise<unknown>): Promise<boolean> {
  busy.value = true;
  error.value = '';
  try {
    await call();
    return true;
  } catch (caught) {
    error.value = caught instanceof Error ? caught.message : String(caught);
    return false;
  } finally {
    busy.value = false;
  }
}
</script>
