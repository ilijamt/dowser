<script setup lang="ts">
import { computed, defineAsyncComponent, watch } from 'vue'
import Button from 'openvue/button'
import ConfirmPopup from 'openvue/confirmpopup'
import Message from 'openvue/message'
import Tag from 'openvue/tag'
import Toast, { type ToastMessageOptions } from 'openvue/toast'
import { useToast } from 'openvue/usetoast'
import ConnectForm from './components/ConnectForm.vue'
import ProcessList from './components/ProcessList.vue'
import ScanPanel from './components/ScanPanel.vue'
import SavedLists from './components/SavedLists.vue'
import TabBar from './components/TabBar.vue'
import PointerPanel from './components/PointerPanel.vue'
import MemoryViewer from './components/MemoryViewer.vue'
import StructView from './components/StructView.vue'
import TracePanel from './components/TracePanel.vue'
import SpeedhackPanel from './components/SpeedhackPanel.vue'
import KnowledgePanel from './components/KnowledgePanel.vue'
import UnrandomPanel from './components/UnrandomPanel.vue'
import WatchList from './components/WatchList.vue'
import NameDialog from './components/NameDialog.vue'
import SettingsPanel from './components/SettingsPanel.vue'
import { api, type TabInfo } from './api'
import { TYPE_LABELS, count } from './format'
import { useDaemonStore } from './stores/daemon'
import { useScanStore } from './stores/scan'
import { useSessionStore } from './stores/session'
import { useToolsStore, type Tool } from './stores/tools'
import { useWatchStore } from './stores/watch'
import { useTraceStore } from './stores/trace'
import { useModulesStore } from './stores/modules'
import { useSettingsStore } from './stores/settings'
import { SECTIONS, can, closeTool, reveal } from './actions'
import { UNDO_GROUP, forgetUndo, takeUndo, useGuard, type UndoDetail } from './composables/guard'
import { hints } from './composables/hints'
import { MOD, isTyping, modKey, overlayOpen, useKeys } from './composables/shortcuts'
import logo from './assets/icon.svg'

const s = useSessionStore()
const scan = useScanStore()
const daemon = useDaemonStore()
const watchStore = useWatchStore()
const tools = useToolsStore()
const trace = useTraceStore()
const settings = useSettingsStore()

// `offered`: whether the daemon (and the game's engine) offers the tool. `unity`: shown in the
// Unity group, which says where they come from.
const TOOLS: { id: Tool; label: string; offered: () => boolean; unity?: boolean }[] = [
  { id: 'memory', label: 'Memory viewer', offered: () => can.viewMemory },
  { id: 'struct', label: 'Structure', offered: () => can.struct },
  { id: 'trace', label: 'Find what writes', offered: () => can.trace },
  { id: 'pointers', label: 'Pointer scan', offered: () => can.pointers },
  { id: 'speedhack', label: 'Speedhack', offered: () => can.speedhack },
  { id: 'unrandom', label: 'Unrandomizer', offered: () => can.unrandomizer },
  { id: 'knowledge', label: 'Knowledge', offered: () => can.files },
  { id: 'unity', label: 'Classes', offered: () => can.unityTools, unity: true },
  { id: 'assets', label: 'Assets', offered: () => can.unityTools, unity: true },
]
const modules = useModulesStore()
// The Unity tools only for a game whose engine they read (IL2CPP); loaded only then.
const engine = computed(() => modules.engine)
const engineLabel = computed(() => (engine.value ? [engine.value.name, engine.value.runtime].filter(Boolean).join(' ') : ''))
const UnityPanel = defineAsyncComponent(() => import('./components/UnityPanel.vue'))
const GameAssets = defineAsyncComponent(() => import('./components/GameAssets.vue'))
const offered = computed(() => TOOLS.filter((t) => t.offered()))
const toolGroups = computed(() =>
  [
    { id: 'tools', label: 'Tools', items: offered.value.filter((t) => !t.unity) },
    { id: 'unity', label: engineLabel.value || 'Unity', items: offered.value.filter((t) => t.unity) },
  ].filter((g) => g.items.length),
)
// The trace card is named after its last watch; the button says the same.
const toolLabel = (t: { id: Tool; label: string }) =>
  t.id === 'trace' && trace.view?.kind === 'access' ? 'Find what accesses' : t.label
const anyOpen = computed(() => offered.value.some((t) => tools.open[t.id]))
const toggleTool = (t: Tool) => (tools.open[t] ? closeTool(t) : void reveal(t))

const picker = computed(() => s.picking || !daemon.proc)
// The same conditions as the `main` blocks below: the scan screen is the last one.
watch(
  () => s.connected && !settings.restarting && !settings.open && !picker.value,
  (on) => (tools.screen = on),
  { immediate: true },
)
const proc = computed(() => daemon.proc)
const tabs = computed(() => scan.tabs)

const { confirm } = useGuard()
const toast = useToast()

const frozen = computed(() => watchStore.items.filter((it) => it.frozen).length)
// The game's speed while the speedhack runs it at another one (its hooks stay in at 1).
const speed = computed(() => {
  const v = daemon.status?.speedhack?.speed
  return v != null && v !== 1 ? v : null
})
const paused = computed(() => s.connected && !!proc.value && proc.value.alive !== false && !!daemon.status?.paused)

function detach(e: Event) {
  const n = frozen.value
  const lost = n ? `, the address list and ${count(n, 'freeze')}` : ' and the address list'
  confirm(e, `Detach from ${proc.value?.name}? This drops the results${lost}.`, 'Detach', async () => {
    await daemon.detach()
    void s.loadProcesses()
  })
}

function kill(e: Event) {
  confirm(
    e,
    `Kill ${proc.value?.name}? It ends at once: progress the game has not saved is lost. Results and the address list stay until you attach again.`,
    'Kill game',
    () => daemon.kill(),
  )
}

const undoDetail = (m: ToastMessageOptions) => m.detail as UndoDetail
async function undo(m: ToastMessageOptions, click = false) {
  forgetUndo(m)
  toast.remove(m)
  const d = undoDetail(m)
  await d.undo()
  if (click) d.refocus()
}
const undoKeys = MOD === '⌘' ? 'Meta+Z' : 'Control+Z'

// Esc stops the running job (scan, pointer job or trace) unless something open owns Esc;
// Ctrl+Z (Cmd+Z) takes back the newest removal while no field has the keyboard.
useKeys((e) => {
  if (!s.connected || e.defaultPrevented || overlayOpen()) return
  if (e.key === 'Escape' && daemon.running) {
    e.preventDefault()
    void daemon.stopJob()
  } else if (e.key.toLowerCase() === 'z' && modKey(e) && !e.shiftKey && !isTyping(e.target)) {
    const m = takeUndo()
    if (!m) return
    e.preventDefault()
    void undo(m)
  }
})

function openPicker() {
  s.picking = true
  void s.loadProcesses()
}

const scanLoses = (t: TabInfo) =>
  t.type ? `Its ${count(t.count, 'result is', 'results are')} lost.` : ''
const resultsLost = computed(() => {
  const t = scan.info
  if (!t?.type) return ''
  return `this tab's ${count(t.count, 'result')}`
})
const describe = (t: TabInfo) => (t.type ? `${TYPE_LABELS[t.type]}: ${t.count.toLocaleString()}` : 'new')
const brief = (t: TabInfo) => (t.type ? t.count.toLocaleString() : 'new')

watch(
  () => s.connected,
  (on) => (on ? daemon.start() : daemon.stop()),
)
</script>

<template>
  <header class="topbar">
    <div class="ident">
      <h1 class="brand"><img class="logo" :src="logo" alt="" width="28" height="28" />dowser</h1>
      <span v-if="s.connected" class="mono muted host">{{ s.address }}</span>
    </div>
    <template v-if="s.connected">
      <div class="proc-area">
        <span v-if="proc" class="proc">
          <span class="name" :title="proc.name">{{ proc.name }}</span> <span class="muted">PID {{ proc.pid }}</span
          ><span v-if="engineLabel" class="muted" title="The game's engine, from the libraries it loads">
            · {{ engineLabel }}</span
          >
          <Tag v-if="proc.alive === false" severity="danger" value="exited" />
          <Tag
            v-if="frozen"
            severity="info"
            :value="`${frozen} frozen`"
            title="dowser keeps writing these address list values to the game"
          />
          <span v-if="speed != null" class="speed-tag">
            <Tag severity="warn" :value="`Speed ${speed}×`" title="The speedhack runs the game's clocks at this speed" />
            <Button
              label="Normal speed"
              size="small"
              text
              severity="secondary"
              :disabled="proc.alive === false"
              @click="daemon.act(() => api.setSpeed(1))"
            />
          </span>
        </span>
        <span v-else class="muted">no process attached</span>
        <Button v-if="!picker" label="Change process" size="small" severity="secondary" text @click="openPicker" />
        <Button
          v-if="proc"
          label="Detach"
          size="small"
          severity="secondary"
          text
          :disabled="daemon.running"
          title="Release the process: drops results and the address list, stops freezing"
          @click="detach"
        />
        <Button
          :label="hints ? 'Hide hints' : 'Show hints'"
          size="small"
          severity="secondary"
          text
          title="The one-line explanations with More… under the cards' controls"
          @click="hints = !hints"
        />
      </div>
      <div class="controls">
        <Button
          v-if="proc && !paused"
          label="Pause game"
          size="small"
          severity="secondary"
          :disabled="proc.alive === false"
          title="Stop the game (SIGSTOP) until you resume it"
          @click="daemon.setPaused(true)"
        />
        <Button
          v-if="proc && proc.alive !== false"
          label="Kill game"
          size="small"
          severity="danger"
          text
          :disabled="daemon.running"
          title="End the game process at once (SIGKILL)"
          @click="kill"
        />
        <Button
          v-if="settings.available"
          label="Settings"
          size="small"
          severity="secondary"
          text
          :aria-pressed="settings.open"
          title="dowser's settings on the Deck: port, password, features"
          @click="settings.open = !settings.open"
        />
        <Button label="Disconnect" size="small" severity="secondary" text @click="s.disconnect()" />
      </div>
    </template>
  </header>

  <!-- A live region that is always there, so the strip is announced when it appears. -->
  <div aria-live="polite" class="paused-slot">
    <div v-if="paused" role="status" class="paused">
      <strong>{{ proc?.name }} is paused.</strong>
      <span>It stays stopped until you resume it.</span>
      <Button label="Resume game" size="small" severity="contrast" @click="daemon.setPaused(false)" />
    </div>
  </div>

  <Message v-if="s.error && !s.errorAt" severity="error" class="banner" closable @close="s.error = ''">{{ s.error }}</Message>

  <main v-if="settings.restarting || (s.connected && settings.open)" class="picker">
    <SettingsPanel />
  </main>
  <main v-else-if="s.connected && picker" class="picker">
    <ProcessList />
  </main>
  <main v-else-if="s.connected" class="layout" :class="{ 'under-strip': paused }">
    <!-- The scan card and the tools under it; the address list beside them from 1100px. -->
    <div class="work" :class="{ 'with-tool': anyOpen }">
      <section class="card searches" aria-labelledby="scan-heading">
        <div class="scan-head">
          <h2 id="scan-heading">Scan</h2>
          <TabBar
            class="search-tabs"
            :tabs="tabs"
            :active="scan.tab"
            noun="Scan"
            what="scan"
            :describe="describe"
            :brief="brief"
            :running="daemon.job === 'scan' ? daemon.current?.tab : undefined"
            running-title="Scanning"
            kind="search"
            new-title="Another independent search on this process, with its own results"
            :close-disabled="scan.busy"
            :close-loses="scanLoses"
            @select="scan.select"
            @add="scan.addTab()"
            @rename="scan.renameTab"
            @close="scan.closeTab"
          />
          <SavedLists
            v-if="can.files"
            :lists="scan.saved"
            :can-save="!!scan.type && !scan.busy"
            save-label="Save these results as"
            load-label="Load into this tab"
            load-title="Replaces this tab's results"
            :replaces="resultsLost"
            :disabled="daemon.running"
          >
            <small class="muted saved-hint">
              Results keep their addresses, so loading them helps mostly while the same game run goes on. After a
              restart, only static addresses (inside a module) are likely to hold the value still.
            </small>
          </SavedLists>
        </div>
        <KeepAlive :max="8">
          <ScanPanel :key="scan.tab" />
        </KeepAlive>
      </section>
      <div v-if="offered.length" class="tools">
        <nav class="tools-bar" aria-label="Tools">
          <span v-for="g in toolGroups" :key="g.id" class="tool-group" role="group" :aria-labelledby="`tg-${g.id}`">
            <span :id="`tg-${g.id}`" class="muted">{{ g.label }}</span>
            <Button
              v-for="t in g.items"
              :id="`open-${SECTIONS[t.id]}`"
              :key="t.id"
              :label="toolLabel(t)"
              size="small"
              :severity="tools.open[t.id] ? undefined : 'secondary'"
              outlined
              :aria-expanded="tools.open[t.id]"
              :aria-controls="SECTIONS[t.id]"
              @click="toggleTool(t.id)"
            />
          </span>
        </nav>
        <div class="tool-cards">
          <MemoryViewer v-if="can.viewMemory" v-show="tools.open.memory" />
          <StructView v-if="can.struct" v-show="tools.open.struct" />
          <TracePanel v-if="can.trace" v-show="tools.open.trace" />
          <PointerPanel v-if="can.pointers" v-show="tools.open.pointers" />
          <SpeedhackPanel v-if="can.speedhack" v-show="tools.open.speedhack" />
          <UnrandomPanel v-if="can.unrandomizer" v-show="tools.open.unrandom" />
          <KnowledgePanel v-if="can.files" v-show="tools.open.knowledge" />
          <UnityPanel v-if="can.unityTools" v-show="tools.open.unity" />
          <GameAssets v-if="can.unityTools" v-show="tools.open.assets" />
        </div>
      </div>
    </div>
    <WatchList class="side" />
  </main>
  <main v-else>
    <ConnectForm />
  </main>

  <ConfirmPopup />
  <NameDialog />
  <Toast
    :group="UNDO_GROUP"
    position="bottom-left"
    :breakpoints="{ '600px': { width: 'calc(100vw - 2.5rem)' } }"
    :close-button-props="{ autofocus: false }"
    @close="forgetUndo($event.message)"
    @life-end="forgetUndo($event.message)"
  >
    <template #message="{ message }">
      <div class="undo">
        <span>{{ undoDetail(message).text }}</span>
        <kbd class="keys" aria-hidden="true">{{ MOD }}Z</kbd>
        <Button
          label="Undo"
          size="small"
          severity="secondary"
          :aria-keyshortcuts="undoKeys"
          :title="`Undo (${MOD}Z)`"
          @click="undo(message, true)"
        />
      </div>
    </template>
  </Toast>
</template>

<style scoped>
.undo {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.75rem;
  flex: 1;
  min-width: 0;
}
.undo > span {
  min-width: 0;
  overflow-wrap: anywhere;
}
.undo > .p-button,
.undo > .keys {
  flex: none;
}
.undo > .keys {
  margin-left: auto;
  font-size: var(--text-meta);
}
@media (pointer: coarse) {
  .undo > .keys {
    display: none;
  }
}
.topbar {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 0.25rem 1rem;
  padding: 0.5rem 1rem;
  border-bottom: 1px solid var(--p-content-border-color);
  background: var(--p-content-background);
}
.ident {
  display: flex;
  align-items: baseline;
  gap: 0.75rem;
  min-width: 0;
}
.brand {
  margin: 0;
  font-size: var(--text-h2);
  color: var(--p-primary-color);
}
.logo {
  margin-right: 0.5rem;
  vertical-align: -0.25em;
}
.host,
.name {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  min-width: 0;
}
.proc-area {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 0.25rem;
  min-width: 0;
}
.proc {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  min-width: 0;
  margin-right: 0.25rem;
}
.speed-tag {
  display: inline-flex;
  align-items: center;
  gap: 0.25rem;
}
.controls {
  display: flex;
  align-items: center;
  gap: 0.25rem;
  margin-left: auto;
}
/* Narrow: name and controls share the first row, the process gets the second. */
@media (max-width: 47.99rem) {
  .topbar {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    grid-template-areas: 'ident controls' 'proc proc';
  }
  .ident {
    grid-area: ident;
  }
  .controls {
    grid-area: controls;
  }
  .proc-area {
    grid-area: proc;
  }
}
.banner {
  margin: 0.75rem 1rem 0;
}
/* Sticky, so the paused state stays in view while either column scrolls. */
.paused-slot {
  position: sticky;
  top: 0;
  z-index: 2;
}
.paused {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 0.25rem 0.75rem;
  min-height: 2.75rem;
  padding: 0.4rem 1rem;
  /* Aura's warn palette; the Message tokens only exist once a Message is mounted. */
  background: light-dark(var(--p-yellow-50), color-mix(in srgb, var(--p-yellow-500) 16%, var(--p-surface-950)));
  color: light-dark(var(--p-yellow-800), var(--p-yellow-200));
  border-bottom: 1px solid light-dark(var(--p-yellow-200), color-mix(in srgb, var(--p-yellow-700) 50%, transparent));
}
.paused > .p-button {
  margin-left: auto;
}
.picker {
  max-width: 48rem;
  margin: 0 auto;
  padding: 1rem;
}
.layout {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  grid-template-areas: 'scan' 'side' 'tools';
  gap: 1rem;
  padding: 1rem;
}
.layout > *,
.work > * {
  min-width: 0;
}
.work {
  display: contents;
}
.searches {
  grid-area: scan;
}
.tools {
  grid-area: tools;
}
.side {
  grid-area: side;
}
@media (max-width: 39.99rem) {
  .layout {
    gap: 0.75rem;
    padding: 0.5rem;
  }
}
.scan-head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  column-gap: 1rem;
  margin-bottom: 1rem;
}
.search-tabs {
  flex: 1 1 24rem;
  min-width: 0;
}
.saved-hint {
  max-width: 30rem;
}
.tools,
.tool-cards {
  display: grid;
  gap: 1rem;
  align-content: start;
}
.tools > *,
.tool-cards > * {
  min-width: 0;
}
.tools-bar {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 0.25rem 1.25rem;
}
.tool-group {
  display: inline-flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 0.25rem;
}
.tool-group > .muted {
  margin-right: 0.25rem;
}
/* Wide: the scan loop and the tools in the main column, the address list docked beside them,
   as tall as the window. From 1100px, so an 11-inch iPad in landscape (1194px) gets it too. */
@media (min-width: 1100px) {
  .layout {
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    grid-template-rows: auto 1fr;
    grid-template-areas: 'scan side' 'tools side';
    align-items: start;
  }
  .side {
    position: sticky;
    top: 1rem;
    max-height: calc(100dvh - 2rem);
    overflow: auto;
  }
  .under-strip .side {
    top: 3.75rem;
    max-height: calc(100dvh - 4.75rem);
  }
}
/* Wider and tall enough, while a tool is open: the left column becomes a pane of the window's
   height, the scan card on top and the tool cards under it scrolling on their own, so an open
   tool never pushes the scan form off screen. The scan card keeps its own height and gives
   way only so the tools keep half the pane. A shorter window cannot split its height
   usefully, so it keeps the layout above. */
@media (min-width: 100rem) and (min-height: 56rem) {
  .layout {
    grid-template-rows: auto;
    grid-template-areas: 'work side';
  }
  .work {
    grid-area: work;
    display: flex;
    flex-direction: column;
    gap: 1rem;
  }
  .work.with-tool {
    position: sticky;
    top: 1rem;
    height: calc(100dvh - 2rem);
  }
  .under-strip .work.with-tool {
    top: 3.75rem;
    height: calc(100dvh - 4.75rem);
  }
  .with-tool > .searches {
    flex: 0 1 auto;
    min-height: 0;
    overflow: auto;
  }
  .with-tool > .tools {
    display: flex;
    flex-direction: column;
    flex: 1 0 50%;
    min-height: 0;
  }
  .with-tool .tool-cards {
    min-height: 0;
    overflow: auto;
  }
}
</style>
