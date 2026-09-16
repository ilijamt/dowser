<script setup lang="ts">
import { ref } from 'vue'
import { hints } from '../composables/hints'

// One line of help that opens to the rest: the card stays quiet, the explanation one click away.
// `detached` puts the rest after the <details> instead of inside it, so in a row of other
// items (a flex line) the summary stays where it is and the text takes a line of its own.
// Hidden while hints are off (the top bar's Hide hints), unless `keep` (an empty state's guide).
defineOptions({ inheritAttrs: false })
defineProps<{ lead?: string; detached?: boolean; keep?: boolean }>()
const open = ref(false)
</script>

<template>
  <details v-if="hints || keep" v-bind="$attrs" class="help muted" @toggle="open = ($event.target as HTMLDetailsElement).open">
    <summary><slot name="lead">{{ lead }}</slot></summary>
    <div v-if="!detached" class="more"><slot /></div>
  </details>
  <div v-if="detached && open && (hints || keep)" v-bind="$attrs" class="help more muted detached"><slot /></div>
</template>

<style scoped>
.help {
  /* Meta-size text: 75ch of it is about the body measure. */
  max-width: 75ch;
  font-size: var(--text-meta);
}
summary {
  cursor: pointer;
  width: fit-content;
  max-width: 100%;
  list-style: none;
}
summary::-webkit-details-marker {
  display: none;
}
summary::after {
  content: ' More…';
  color: var(--p-primary-color);
}
.help[open] summary::after {
  content: ' Less';
}
/* A 40px tap target on touch without spacing the card out. */
@media (pointer: coarse) {
  summary {
    position: relative;
  }
  summary::before {
    content: '';
    position: absolute;
    inset: -12px 0;
  }
}
.more {
  margin-top: 0.25rem;
}
.more :deep(p) {
  margin: 0 0 0.25rem;
}
.detached {
  margin-top: 0;
}
</style>
