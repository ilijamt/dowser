<script setup lang="ts">
import { computed } from 'vue'
import Button from 'openvue/button'
import { useWatchStore } from '../stores/watch'
import { useGuard } from '../composables/guard'

// The last Cheat Engine table import's or export's report, and the Auto Assembler scripts kept
// from imported tables: text only, never run.
const w = useWatchStore()
const { confirm } = useGuard()

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`

const summary = computed(() => {
  const r = w.ctReport
  if (!r) return ''
  const parts = [
    r.imported !== undefined
      ? `Imported ${plural(r.imported, 'entry', 'entries')}`
      : `Exported ${plural(r.exported ?? 0, 'entry', 'entries')}`,
  ]
  if (r.scripts) parts.push(plural(r.scripts, 'script', 'scripts') + (r.imported !== undefined ? ' kept as text' : ''))
  if (r.skipped.length) parts.push(`${r.skipped.length} skipped`)
  return parts.join(', ') + '.'
})

function clear(e: Event) {
  confirm(e, `Remove the ${plural(w.scripts.length, 'script', 'scripts')} kept from Cheat Engine tables?`, 'Remove', () =>
    w.clearScripts(),
  )
}
</script>

<template>
  <div v-if="w.ctReport" class="report" role="status">
    <div class="head">
      <strong>{{ summary }}</strong>
      <Button label="Close" size="small" severity="secondary" text @click="w.ctReport = null" />
    </div>
    <ul v-if="w.ctReport.skipped.length || w.ctReport.unresolved.length || w.ctReport.notes.length" class="muted">
      <li v-for="(s, i) in w.ctReport.skipped" :key="`s${i}`">Skipped {{ s.name }}: {{ s.reason }}</li>
      <li v-if="w.ctReport.unresolved.length">
        Never resolve (a symbol a script registers, not a module): {{ w.ctReport.unresolved.join(', ') }}
      </li>
      <li v-for="(n, i) in w.ctReport.notes" :key="`n${i}`">{{ n }}</li>
    </ul>
  </div>
  <details v-if="w.scripts.length" class="scripts">
    <summary>Cheat Engine scripts ({{ w.scripts.length }}): kept as text, not run</summary>
    <p class="muted">
      dowser has no Auto Assembler: these scripts from imported tables are only kept, saved with the list and
      exported again.
    </p>
    <details v-for="(s, i) in w.scripts" :key="i" class="script">
      <summary>{{ s.name }}</summary>
      <pre>{{ s.script }}</pre>
    </details>
    <Button label="Remove scripts" size="small" severity="danger" text @click="clear" />
  </details>
</template>

<style scoped>
.report {
  display: grid;
  gap: 0.25rem;
  padding: 0.5rem 0.75rem;
  border: 1px solid var(--p-content-border-color);
  border-radius: var(--p-content-border-radius);
  font-size: var(--text-meta);
}
.head {
  display: flex;
  gap: 0.5rem;
  align-items: center;
  justify-content: space-between;
}
.report ul {
  margin: 0;
  padding-left: 1.25rem;
  max-height: 10rem;
  overflow: auto;
}
.scripts {
  font-size: var(--text-meta);
}
.scripts > summary,
.script > summary {
  cursor: pointer;
}
.scripts p {
  margin: 0.25rem 0;
}
.script {
  margin-left: 1rem;
}
.script pre {
  max-height: 16rem;
  overflow: auto;
  margin: 0.25rem 0;
  padding: 0.5rem;
  background: var(--p-content-hover-background);
  border-radius: var(--p-content-border-radius);
  white-space: pre;
}
</style>
