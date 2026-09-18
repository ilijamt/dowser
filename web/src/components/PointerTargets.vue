<script setup lang="ts">
import { computed } from 'vue'
import { usePointerStore } from '../stores/pointers'
import { count } from '../format'

// Where the active tab's paths lead now, most paths first ("Where do they lead?").
const p = usePointerStore()

const elsewhere = computed(() => {
  const t = p.targets
  return t ? t.resolved - t.items.reduce((n, x) => n + x.count, 0) : 0
})
</script>

<template>
  <ul v-if="p.targets" class="targets">
    <li v-for="t in p.targets.items" :key="t.address">
      {{ count(t.count, 'path') }} →
      <span class="mono">{{ t.address }}</span>
    </li>
    <li v-if="elsewhere" class="muted">{{ elsewhere.toLocaleString() }} more lead elsewhere</li>
    <li v-if="p.targets.unresolved" class="muted">{{ p.targets.unresolved.toLocaleString() }} unresolved</li>
  </ul>
</template>

<style scoped>
.targets {
  margin: 0;
  padding-left: 1.25rem;
  font-size: var(--text-meta);
}
</style>
