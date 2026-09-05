<script setup lang="ts">
import { watch } from 'vue'
import ConnectForm from './components/ConnectForm.vue'
import ProcessList from './components/ProcessList.vue'
import ScanPanel from './components/ScanPanel.vue'
import WatchList from './components/WatchList.vue'
import { useScanStore } from './stores/scan'
import { useSessionStore } from './stores/session'

const s = useSessionStore()
const scan = useScanStore()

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
      <button @click="s.disconnect()">Disconnect</button>
    </template>
  </header>

  <p v-if="s.error" class="banner error" role="alert">{{ s.error }}</p>

  <main v-if="s.connected" class="layout">
    <ProcessList />
    <div class="right">
      <ScanPanel />
      <WatchList />
    </div>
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
.topbar button {
  margin-left: auto;
}
.banner {
  margin: 0.5rem 1rem 0;
  padding: 0.5rem 0.75rem;
  border: 1px solid var(--danger);
  border-radius: 6px;
}
.layout {
  display: grid;
  grid-template-columns: minmax(16rem, 22rem) 1fr;
  gap: 1rem;
  padding: 1rem;
  align-items: start;
}
.right {
  display: grid;
  gap: 1rem;
  min-width: 0;
}
@media (max-width: 800px) {
  .layout {
    grid-template-columns: 1fr;
  }
}
</style>
