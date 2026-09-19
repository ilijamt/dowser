<script setup lang="ts">
import { computed } from 'vue'
import Button from 'openvue/button'
import { can } from '../actions'
import { useWatchStore } from '../stores/watch'
import { useGuard } from '../composables/guard'
import { count } from '../format'

// The last Cheat Engine table import's or export's report, and, while the `scripts` feature is
// off, the Auto Assembler scripts kept from imported tables: text only, never run. With the
// feature on, the Scripts section (ScriptList) lists them instead.
const w = useWatchStore()
const { confirm } = useGuard()

const summary = computed(() => {
  const r = w.ctReport
  if (!r) return ''
  const parts = [
    r.imported !== undefined
      ? `Imported ${count(r.imported, 'entry', 'entries')}`
      : `Exported ${count(r.exported ?? 0, 'entry', 'entries')}`,
  ]
  if (r.scripts)
    parts.push(
      count(r.scripts, 'script', 'scripts') + (r.imported !== undefined ? (can.scripts ? ', not enabled' : ' kept as text') : ''),
    )
  if (r.skipped.length) parts.push(`${r.skipped.length} skipped`)
  return parts.join(', ') + '.'
})

const details = computed(() => {
  const r = w.ctReport
  if (!r) return false
  return (
    r.skipped.length > 0 ||
    r.renamed.length > 0 ||
    r.symbols.length > 0 ||
    r.unresolved.length > 0 ||
    r.notes.length > 0
  )
})

function clear(e: Event) {
  confirm(e, `Remove the ${count(w.kept.length, 'script', 'scripts')} kept from Cheat Engine tables?`, 'Remove', () =>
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
    <ul v-if="details" class="muted">
      <li v-for="(s, i) in w.ctReport.skipped" :key="`s${i}`">Skipped {{ s.name }}: {{ s.reason }}</li>
      <li v-for="(s, i) in w.ctReport.renamed" :key="`r${i}`">Script “{{ s.from }}” renamed {{ s.to }}</li>
      <li v-if="w.ctReport.symbols.length">
        Resolve while their script is enabled:
        {{ w.ctReport.symbols.map((s) => `${s.entry} (${s.symbol}, from ${s.script})`).join(', ') }}
      </li>
      <li v-if="w.ctReport.unresolved.length">
        Never resolve (a symbol no script registers): {{ w.ctReport.unresolved.join(', ') }}
      </li>
      <li v-for="(n, i) in w.ctReport.notes" :key="`n${i}`">{{ n }}</li>
    </ul>
  </div>
  <details v-if="!can.scripts && w.kept.length" class="scripts">
    <summary>Cheat Engine scripts ({{ w.kept.length }}): kept as text, not run</summary>
    <p class="muted">
      Scripts are switched off on this Deck: these scripts from imported tables are only kept, saved with the list and
      exported again.
    </p>
    <details v-for="(s, i) in w.kept" :key="i" class="script">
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
