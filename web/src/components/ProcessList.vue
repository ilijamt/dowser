<script setup lang="ts">
import { computed, ref } from 'vue'
import { useScanStore } from '../stores/scan'
import { useSessionStore } from '../stores/session'
import { useWatchStore } from '../stores/watch'

const s = useSessionStore()
const scan = useScanStore()
const watch = useWatchStore()
const filter = ref('')

const shown = computed(() => {
  const f = filter.value.trim().toLowerCase()
  return f
    ? s.processes.filter((p) => p.name.toLowerCase().includes(f) || String(p.pid).includes(f))
    : s.processes
})

async function attach(pid: number) {
  await scan.attach(pid)
  await watch.load()
  if (scan.status?.process?.pid === pid) s.picking = false
}
</script>

<template>
  <section class="card processes">
    <header class="toolbar">
      <h2>Pick a process</h2>
      <input v-model="filter" type="search" placeholder="Filter by name or PID" aria-label="Filter processes" />
      <button :disabled="s.busy" @click="s.loadProcesses()">Refresh</button>
      <button v-if="scan.status?.process" @click="s.picking = false">Back to {{ scan.status.process.name }}</button>
    </header>
    <div class="scroll">
      <table>
        <thead>
          <tr>
            <th scope="col" class="num">PID</th>
            <th scope="col">Name</th>
            <th scope="col"><span class="visually-hidden">Action</span></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="p in shown" :key="p.pid" :class="{ selected: scan.status?.process?.pid === p.pid }">
            <td class="num mono">{{ p.pid }}</td>
            <td class="name" :title="p.cmdline">{{ p.name }}</td>
            <td><button :disabled="scan.scanning" @click="attach(p.pid)">Attach</button></td>
          </tr>
        </tbody>
      </table>
    </div>
  </section>
</template>

<style scoped>
.processes {
  display: flex;
  flex-direction: column;
  min-height: 0;
}
.name {
  max-width: 22rem;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
