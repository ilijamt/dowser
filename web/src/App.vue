<script setup lang="ts">
import { computed, watch } from 'vue'
import Button from 'openvue/button'
import Message from 'openvue/message'
import Tag from 'openvue/tag'
import ConnectForm from './components/ConnectForm.vue'
import ProcessList from './components/ProcessList.vue'
import ScanPanel from './components/ScanPanel.vue'
import TabBar from './components/TabBar.vue'
import PointerPanel from './components/PointerPanel.vue'
import MemoryViewer from './components/MemoryViewer.vue'
import TracePanel from './components/TracePanel.vue'
import WatchList from './components/WatchList.vue'
import type { TabInfo } from './api'
import { TYPE_LABELS } from './format'
import { useDaemonStore } from './stores/daemon'
import { useScanStore } from './stores/scan'
import { useSessionStore } from './stores/session'
import { useWatchStore } from './stores/watch'

const s = useSessionStore()
const scan = useScanStore()
const daemon = useDaemonStore()
const watchStore = useWatchStore()

const picker = computed(() => s.picking || !daemon.proc)
const proc = computed(() => daemon.proc)
const tabs = computed(() => daemon.status?.tabs ?? [])

async function detach() {
  await daemon.detach()
  watchStore.items = []
  void s.loadProcesses()
}

function openPicker() {
  s.picking = true
  void s.loadProcesses()
}

const describe = (t: TabInfo) => (t.type ? `${TYPE_LABELS[t.type]}: ${t.count.toLocaleString()}` : 'new')

watch(
  () => s.connected,
  (on) => (on ? daemon.start() : daemon.stop()),
)
</script>

<template>
  <header class="topbar">
    <strong class="brand">dowser</strong>
    <template v-if="s.connected">
      <span class="mono muted">{{ s.address }}</span>
      <span v-if="proc" class="proc">
        {{ proc.name }} <span class="muted">PID {{ proc.pid }}</span>
        <Tag v-if="proc.alive === false" severity="danger" value="exited" />
        <Tag v-else-if="daemon.status?.paused" severity="warn" value="paused" />
      </span>
      <span v-else class="muted">no process attached</span>
      <span class="push"></span>
      <Button v-if="!picker" label="Change process" size="small" severity="secondary" @click="openPicker" />
      <Button
        v-if="proc"
        :label="daemon.status?.paused ? 'Resume game' : 'Pause game'"
        :aria-pressed="daemon.status?.paused"
        size="small"
        severity="secondary"
        title="Stop or resume the game (SIGSTOP / SIGCONT)"
        @click="daemon.setPaused(!daemon.status?.paused)"
      />
      <Button
        v-if="proc"
        label="Detach"
        size="small"
        severity="secondary"
        :disabled="daemon.running"
        title="Release the process: drops results and the address list, stops freezing"
        @click="detach"
      />
      <Button label="Disconnect" size="small" severity="secondary" text @click="s.disconnect()" />
    </template>
  </header>

  <Message v-if="s.error" severity="error" class="banner" closable @close="s.error = ''">{{ s.error }}</Message>

  <main v-if="s.connected && picker" class="picker">
    <ProcessList />
  </main>
  <main v-else-if="s.connected" class="layout">
    <section class="card searches">
      <TabBar
        class="search-tabs"
        :tabs="tabs"
        :active="scan.tab"
        noun="Scan"
        what="scan"
        :describe="describe"
        :running="daemon.status?.scanningTab"
        running-title="Scanning"
        new-label="New scan"
        new-title="Start another independent search"
        close-label="Close scan"
        :close-disabled="scan.busy"
        @select="scan.select"
        @add="scan.addTab()"
        @rename="scan.renameTab"
        @close="scan.closeTab"
      />
      <KeepAlive :max="8">
        <ScanPanel :key="scan.tab" />
      </KeepAlive>
    </section>
    <WatchList />
    <MemoryViewer v-if="daemon.has('memory')" />
    <TracePanel v-if="daemon.has('trace')" />
    <PointerPanel v-if="daemon.has('pointers')" />
  </main>
  <ConnectForm v-else />
</template>

<style scoped>
.topbar {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 0.75rem;
  padding: 0.5rem 1rem;
  border-bottom: 1px solid var(--p-content-border-color);
  background: var(--p-content-background);
}
.brand {
  font-size: 1.1rem;
  color: var(--p-primary-color);
}
.proc {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.push {
  margin-left: auto;
}
.banner {
  margin: 0.75rem 1rem 0;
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
.searches {
  padding-top: 0.25rem;
}
.search-tabs {
  margin-bottom: 1rem;
}
</style>
