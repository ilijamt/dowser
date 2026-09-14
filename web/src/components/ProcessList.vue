<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import Button from 'openvue/button'
import Column from 'openvue/column'
import DataTable, { type DataTableRowClickEvent } from 'openvue/datatable'
import InputText from 'openvue/inputtext'
import type { Proc } from '../api'
import { useDaemonStore } from '../stores/daemon'
import { useSessionStore } from '../stores/session'
import { useWatchStore } from '../stores/watch'
import ErrorNote from './ErrorNote.vue'
import { usePending } from '../composables/pending'

const s = useSessionStore()
const daemon = useDaemonStore()
const watch = useWatchStore()
const filter = ref('')
const filterInput = ref<{ $el: HTMLInputElement } | null>(null)

const shown = computed(() => {
  const f = filter.value.trim().toLowerCase()
  return f
    ? s.processes.filter((p) => p.name.toLowerCase().includes(f) || String(p.pid).includes(f))
    : s.processes
})
const only = computed(() => (filter.value.trim() && shown.value.length === 1 ? shown.value[0] : null))
const current = computed(() => s.processes.find((p) => p.pid === daemon.proc?.pid) ?? null)

const { busy, run } = usePending()

const attach = (pid: number) =>
  run('attach', async () => {
    await daemon.attach(pid)
    await watch.load()
    if (daemon.proc?.pid === pid) s.picking = false
  })

// A click or Enter on a row attaches; on the attached process it only goes back to it,
// since attaching again would drop its results and address list.
function pick(p: Proc) {
  if (p.pid === daemon.proc?.pid) s.picking = false
  else if (!daemon.scanning) void attach(p.pid)
}
const onRow = (e: DataTableRowClickEvent) => pick(e.data as Proc)

onMounted(() => filterInput.value?.$el.focus())
</script>

<template>
  <section class="card processes">
    <header class="toolbar">
      <h2>Pick a process</h2>
      <InputText
        ref="filterInput"
        v-model="filter"
        class="filter"
        type="search"
        placeholder="Filter by name or PID"
        aria-label="Filter processes"
        aria-describedby="proc-hint"
        @keydown.enter.prevent="only && pick(only)"
      />
      <Button label="Refresh" severity="secondary" :disabled="s.busy" @click="s.loadProcesses()" />
      <Button v-if="daemon.proc" :label="`Back to ${daemon.proc.name}`" text @click="s.picking = false" />
    </header>
    <p id="proc-hint" class="hint muted" aria-live="polite">
      {{ only ? `Enter attaches to ${only.name} (PID ${only.pid}).` : 'Click a process, or press Enter on it, to attach.' }}
    </p>
    <ErrorNote at="processes" />
    <DataTable
      :value="shown"
      data-key="pid"
      size="small"
      striped-rows
      scrollable
      scroll-height="34rem"
      selection-mode="single"
      row-hover
      :selection="current"
      @row-click="onRow"
    >
      <Column field="pid" header="PID" class="pid mono num" />
      <Column field="name" header="Name">
        <template #body="{ data }"><span class="name" :title="data.cmdline">{{ data.name }}</span></template>
      </Column>
      <Column class="act">
        <template #header><span class="visually-hidden">Action</span></template>
        <template #body="{ data }">
          <Button
            label="Attach"
            size="small"
            severity="secondary"
            text
            :aria-label="`Attach to ${data.name}`"
            :disabled="daemon.scanning || busy('attach')"
            @click="attach(data.pid)"
          />
        </template>
      </Column>
      <template #empty>No processes. Start the game, then Refresh.</template>
    </DataTable>
  </section>
</template>

<style scoped>
.processes {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.filter {
  flex: 1 1 12rem;
  max-width: 22rem;
}
@media (max-width: 39.99rem) {
  .toolbar > h2 {
    flex-basis: 100%;
  }
}
.hint {
  margin: 0;
  font-size: var(--text-meta);
}
.name {
  display: inline-block;
  max-width: 22rem;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  vertical-align: bottom;
}
:deep(.pid) {
  width: 6rem;
}
/* Right-aligned like the numbers under it. */
:deep(th.pid .p-datatable-column-header-content) {
  justify-content: flex-end;
}
:deep(.act) {
  width: 1px;
  text-align: right;
}
</style>
