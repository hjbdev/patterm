<template>
  <!-- A subagent and, when open, its own subagents. -->
  <div>
    <SidebarMemberRow
      :session="node.session"
      :root-id="rootId"
      :parent-key="parentKey"
      :parent-host="parentHost"
      :node-id="count ? node.session.id : undefined"
      :count="count"
      :count-label="countLabel"
      :expanded="open"
      :holds-selection="!open && holdsSelection"
      :urgency="nodeUrgency(sidebar, node, owned, open)"
    />
    <Transition :css="false" @enter="expandIn" @leave="collapseOut">
      <div v-if="count && open" :class="depth < MAX_INDENT_DEPTH ? 'sidebar-tree' : ''">
        <TransitionGroup :css="false" @enter="expandIn" @leave="collapseOut">
          <SidebarNode v-for="child in node.children" :key="child.session.id" :node="child" :root-id="rootId" :parent-key="rowKey" :parent-host="node.session.host" :depth="depth + 1" :owned="owned" />
        </TransitionGroup>
      </div>
    </Transition>
  </div>
</template>

<script setup lang="ts">
import { computed } from 'vue';
import type { AgentNode } from '../../lib/agentTree';
import type { LiveProcessRecord } from '../../lib/processTabs';
import SidebarMemberRow from './SidebarMemberRow.vue';
import { useSidebar } from './sidebarContext';
import { collapseOut, expandIn } from '../../lib/sidebarMotion';
import { descendants, MAX_INDENT_DEPTH, nodeUrgency } from '../../lib/sidebarTree';
import { useSidebarNodes } from './sidebarNodes';

const props = defineProps<{
  node: AgentNode;
  rootId: string;
  parentKey: string;
  parentHost?: string | undefined;
  depth: number;
  owned: ReadonlyMap<string, LiveProcessRecord[]>;
}>();

const sidebar = useSidebar();
const nodes = useSidebarNodes();
const rowKey = computed(() => `session:${props.node.session.id}`);
const below = computed(() => descendants(props.node, props.owned));
const count = computed(() => below.value.sessions.length);
const countLabel = computed(() => {
  const agents = below.value.sessions.length;
  return agents ? `${agents} ${agents === 1 ? 'subagent' : 'subagents'}` : '';
});
const open = computed(() => nodes.isOpen(props.node.session.id));
// A folded agent holding the selection is highlighted, so you can see where you are.
const holdsSelection = computed(() => below.value.sessions.some((child) => sidebar.sessionActive(child.session)));
</script>
