<script setup lang="ts">
import { computed, watch } from 'vue'
import ConnectForm from './components/ConnectForm.vue'
import ProcessList from './components/ProcessList.vue'
import ScanPanel from './components/ScanPanel.vue'
import WatchList from './components/WatchList.vue'
import { useScanStore } from './stores/scan'
import { useSessionStore } from './stores/session'
import { useWatchStore } from './stores/watch'

const s = useSessionStore()
const scan = useScanStore()
const watchStore = useWatchStore()

const picker = computed(() => s.picking || !scan.status?.process)

async function detach() {
  await scan.detach()
  watchStore.items = []
  void s.loadProcesses()
}

function openPicker() {
  s.picking = true
  void s.loadProcesses()
}

watch(
  () => s.connected,
  (on) => (on ? scan.start() : scan.stop()),
)
</script>

<template>
  <header class="topbar">
    <strong>dowser</strong>
    <template v-if="s.connected">
      <span class="mono">{{ s.address }}</span>
      <span class="muted">
        {{ scan.status?.process ? `${scan.status.process.name} (PID ${scan.status.process.pid})${scan.status.process.alive === false ? ' - process exited' : ''}` : 'no process attached' }}
      </span>
      <button v-if="!picker" class="push" @click="openPicker">Change process</button>
      <button
        v-if="scan.status?.process"
        :disabled="scan.scanning"
        title="Release the process: drops results and the watch list, stops freezing"
        @click="detach"
      >
        Detach
      </button>
      <button :class="{ push: picker }" @click="s.disconnect()">Disconnect</button>
    </template>
  </header>

  <p v-if="s.error" class="banner error" role="alert">{{ s.error }}</p>

  <main v-if="s.connected && picker" class="picker">
    <ProcessList />
  </main>
  <main v-else-if="s.connected" class="layout">
    <ScanPanel />
    <WatchList />
  </main>
  <ConnectForm v-else />
</template>

<style scoped>
.topbar {
  display: flex;
  align-items: center;
  gap: 1rem;
  padding: 0.5rem 1rem;
  border-bottom: 1px solid var(--border);
}
.topbar .push {
  margin-left: auto;
}
.banner {
  margin: 0.5rem 1rem 0;
  padding: 0.5rem 0.75rem;
  border: 1px solid var(--danger);
  border-radius: 6px;
}
.picker {
  max-width: 48rem;
  margin: 0 auto;
  padding: 1rem;
}
.layout {
  display: grid;
  gap: 1rem;
  padding: 1rem;
  min-width: 0;
}
</style>
