<script setup lang="ts">
import type { CodeRow, ScriptCheck } from '../api'
import { codeLines, count } from '../format'

// What enabling a script would write (its check), or why it cannot: each write at its address
// and module+offset, the instructions there now and those replacing them. Writes inside the
// script's own allocations had nothing before.
const props = defineProps<{ result: ScriptCheck | null; error?: string | null }>()

const alloc = (address: string) => {
  const a = BigInt(address)
  return props.result?.allocs.find((x) => a >= BigInt(x.address) && a < BigInt(x.address) + BigInt(x.size))?.name
}
const lines = (rows: CodeRow[]) => (rows.length ? codeLines(rows) : '(nothing)')
</script>

<template>
  <div class="check">
    <p v-if="error" class="err" role="alert">{{ error }}</p>
    <template v-else-if="result">
      <p v-if="!result.writes.length" class="muted">It writes nothing.</p>
      <p v-if="result.allocs.length" class="muted">
        Allocates
        {{ result.allocs.map((a) => `${a.name} (${count(a.size, 'byte')}, planned at ${a.address})`).join(', ') }}.
      </p>
      <p v-if="result.symbols.length" class="muted">
        Registers {{ result.symbols.map((s) => '$' + s).join(', ') }} while it is enabled.
      </p>
      <section v-for="w in result.writes" :key="w.address" class="write">
        <h4 v-if="w.original">
          At {{ w.static ?? w.address }}<span v-if="w.static" class="muted"> ({{ w.address }})</span>:
          {{ count(w.original.split(' ').length, 'byte') }} of the game's code
        </h4>
        <h4 v-else>In {{ alloc(w.address) ?? 'allocated memory' }} at {{ w.address }}: new code</h4>
        <div class="code">
          <div v-if="w.original">
            <h5>Now</h5>
            <pre class="mono">{{ lines(w.before) }}</pre>
          </div>
          <div>
            <h5>{{ w.original ? 'Replaced with' : 'Written' }}</h5>
            <pre class="mono">{{ lines(w.after) }}</pre>
          </div>
        </div>
      </section>
      <p class="muted small">{{ result.note[0].toUpperCase() + result.note.slice(1) }}.</p>
    </template>
  </div>
</template>

<style scoped>
/* One column no wider than the box: long code scrolls in its own pre. */
.check {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 0.4rem;
  overflow-wrap: anywhere;
  min-width: 0;
  font-size: var(--text-meta);
}
p {
  margin: 0;
}
.err {
  color: var(--danger-text);
  white-space: pre-wrap;
}
h4 {
  margin: 0 0 0.2rem;
  font-size: var(--text-meta);
  font-weight: 600;
}
h5 {
  margin: 0 0 0.15rem;
  font-size: var(--text-meta);
  font-weight: 400;
  color: var(--p-text-muted-color);
}
.code {
  display: flex;
  flex-wrap: wrap;
  gap: 0.25rem 1.5rem;
}
.code > div {
  min-width: 0;
  max-width: 100%;
}
pre {
  margin: 0;
  white-space: pre;
  overflow-x: auto;
}
</style>
