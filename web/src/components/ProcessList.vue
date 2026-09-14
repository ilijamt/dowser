<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import Column from 'openvue/column'
import DataTable from 'openvue/datatable'
import InputText from 'openvue/inputtext'
import { useDaemonStore } from '../stores/daemon'
import { useSessionStore } from '../stores/session'
import { useWatchStore } from '../stores/watch'

const s = useSessionStore()
const daemon = useDaemonStore()
const watch = useWatchStore()
const filter = ref('')

const shown = computed(() => {
  const f = filter.value.trim().toLowerCase()
  return f
    ? s.processes.filter((p) => p.name.toLowerCase().includes(f) || String(p.pid).includes(f))
    : s.processes
})

async function attach(pid: number) {
  await daemon.attach(pid)
  await watch.load()
  if (daemon.proc?.pid === pid) s.picking = false
}

const rowClass = (p: { pid: number }) => (daemon.proc?.pid === p.pid ? 'selected' : '')
</script>

<template>
  <section class="card processes">
    <header class="toolbar">
      <h2>Pick a process</h2>
      <InputText v-model="filter" type="search" placeholder="Filter by name or PID" aria-label="Filter processes" />
      <Button label="Refresh" severity="secondary" :disabled="s.busy" @click="s.loadProcesses()" />
      <Button v-if="daemon.proc" :label="`Back to ${daemon.proc.name}`" text @click="s.picking = false" />
    </header>
    <DataTable :value="shown" data-key="pid" size="small" striped-rows scrollable scroll-height="34rem" :row-class="rowClass">
      <Column field="pid" header="PID" class="mono num" />
      <Column field="name" header="Name">
        <template #body="{ data }"><span class="name" :title="data.cmdline">{{ data.name }}</span></template>
      </Column>
      <Column>
        <template #header><span class="visually-hidden">Action</span></template>
        <template #body="{ data }">
          <Button label="Attach" size="small" :disabled="daemon.scanning" @click="attach(data.pid)" />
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
.name {
  display: inline-block;
  max-width: 22rem;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  vertical-align: bottom;
}
:deep(tr.selected) {
  background: color-mix(in srgb, var(--p-primary-color) 15%, transparent);
}
</style>
