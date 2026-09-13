<script setup lang="ts">
import { computed, watch } from 'vue'
import Button from 'openvue/button'
import Message from 'openvue/message'
import Tab from 'openvue/tab'
import TabList from 'openvue/tablist'
import Tabs from 'openvue/tabs'
import Tag from 'openvue/tag'
import ConnectForm from './components/ConnectForm.vue'
import ProcessList from './components/ProcessList.vue'
import ScanPanel from './components/ScanPanel.vue'
import PointerPanel from './components/PointerPanel.vue'
import MemoryViewer from './components/MemoryViewer.vue'
import TracePanel from './components/TracePanel.vue'
import WatchList from './components/WatchList.vue'
import type { TabInfo } from './api'
import { TYPE_LABELS } from './format'
import { useScanStore } from './stores/scan'
import { useSessionStore } from './stores/session'
import { useWatchStore } from './stores/watch'

const s = useSessionStore()
const scan = useScanStore()
const watchStore = useWatchStore()

const picker = computed(() => s.picking || !scan.status?.process)
const proc = computed(() => scan.status?.process)
const tabs = computed(() => scan.status?.tabs ?? [])

async function detach() {
  await scan.detach()
  watchStore.items = []
  void s.loadProcesses()
}

function openPicker() {
  s.picking = true
  void s.loadProcesses()
}

// Named by the daemon's tab id, so a tab keeps its name when others close.
function tabLabel(t: TabInfo) {
  const what = t.type ? `${TYPE_LABELS[t.type]}: ${t.count.toLocaleString()}` : 'new'
  return `${t.name || `Scan ${t.id}`} (${what})`
}

function renameTab() {
  const t = tabs.value.find((t) => t.id === scan.tab)
  if (!t) return
  const name = window.prompt('Name this scan (empty for the default)', t.name || `Scan ${t.id}`)
  if (name !== null) scan.renameTab(t.id, name === `Scan ${t.id}` ? '' : name)
}

watch(
  () => s.connected,
  (on) => (on ? scan.start() : scan.stop()),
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
        <Tag v-else-if="scan.status?.paused" severity="warn" value="paused" />
      </span>
      <span v-else class="muted">no process attached</span>
      <span class="push"></span>
      <Button v-if="!picker" label="Change process" size="small" severity="secondary" @click="openPicker" />
      <Button
        v-if="proc"
        :label="scan.status?.paused ? 'Resume game' : 'Pause game'"
        :aria-pressed="scan.status?.paused"
        size="small"
        severity="secondary"
        title="Stop or resume the game (SIGSTOP / SIGCONT)"
        @click="scan.setPaused(!scan.status?.paused)"
      />
      <Button
        v-if="proc"
        label="Detach"
        size="small"
        severity="secondary"
        :disabled="scan.running"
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
      <div class="tabbar">
        <Tabs :value="scan.tab ?? 0" scrollable @update:value="scan.select(Number($event))">
          <TabList>
            <Tab v-for="t in tabs" :key="t.id" :value="t.id">
              {{ tabLabel(t) }}
              <span v-if="scan.status?.scanningTab === t.id" class="dot" title="Scanning"></span>
            </Tab>
          </TabList>
        </Tabs>
        <Button
          label="New scan"
          size="small"
          text
          :disabled="tabs.length >= 8"
          title="Start another independent search"
          @click="scan.addTab()"
        />
        <Button label="Rename" size="small" text severity="secondary" @click="renameTab" />
        <Button
          v-if="tabs.length > 1"
          label="Close scan"
          size="small"
          text
          severity="secondary"
          :disabled="scan.busy"
          @click="scan.tab !== undefined && scan.closeTab(scan.tab)"
        />
      </div>
      <KeepAlive :max="8">
        <ScanPanel :key="scan.tab" />
      </KeepAlive>
    </section>
    <WatchList />
    <MemoryViewer />
    <TracePanel />
    <PointerPanel />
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
.tabbar {
  display: flex;
  align-items: center;
  gap: 0.25rem;
  margin-bottom: 1rem;
}
.tabbar :deep(.p-tabs) {
  flex: 1;
  min-width: 0;
}
.dot {
  display: inline-block;
  width: 0.5rem;
  height: 0.5rem;
  margin-left: 0.35rem;
  border-radius: 50%;
  background: var(--p-primary-color);
  vertical-align: middle;
}
</style>
