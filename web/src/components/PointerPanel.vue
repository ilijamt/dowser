<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import Column from 'openvue/column'
import DataTable from 'openvue/datatable'
import InputNumber from 'openvue/inputnumber'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import ProgressBar from 'openvue/progressbar'
import Select from 'openvue/select'
import Tab from 'openvue/tab'
import TabList from 'openvue/tablist'
import Tabs from 'openvue/tabs'
import { api, type Module, type PointerStatus, type PointerTargets, type ValueType } from '../api'
import { MAIN_TYPES, TYPE_LABELS, VARIANT_TYPES, pointerExpr, showValue } from '../format'
import { PATH_PAGE, usePointerStore } from '../stores/pointers'
import { useScanStore } from '../stores/scan'
import { useWatchStore } from '../stores/watch'
import SavedLists from './SavedLists.vue'

// Cheat Engine's "pointer scan for this address": paths from a module that lead to the
// address, so it can be found again after the game restarts.
const p = usePointerStore()
const scan = useScanStore()
const watchStore = useWatchStore()

const maxDepth = ref(5)
const maxOffset = ref('1000')
const maxResults = ref(100000)
const module = ref('')
const negative = ref(false)
const aligned = ref(true)
const modules = ref<Module[]>([])
const formError = ref('')
const rescanBy = ref<'value' | 'address'>('value')
const rescanInput = ref('')
const keepChecking = ref(false)
const checkSeconds = ref(60)
/** Seconds of the stability check last started, 0 for a plain rescan. */
const checking = ref(0)
const RESCAN_BY = [
  { value: 'value', label: 'Value is' },
  { value: 'address', label: 'Leads to address' },
]

function rescan() {
  const v = rescanInput.value.trim()
  if (!v) return
  const byAddress = rescanBy.value === 'address'
  checking.value = byAddress && keepChecking.value ? checkSeconds.value : 0
  void p.rescan(byAddress ? { address: v, seconds: checking.value || undefined } : { value: v })
}

const TYPES = [...MAIN_TYPES.filter((t) => t !== 'all'), ...VARIANT_TYPES].map((t) => ({
  value: t,
  label: TYPE_LABELS[t],
}))
// Wine games: the .exe and .dll images. Native games: every mapped file.
const moduleOptions = computed(() => {
  const pe = modules.value.filter((m) => /\.(exe|dll)$/i.test(m.name))
  return [{ name: '', label: 'Any module' }, ...(pe.length ? pe : modules.value).map((m) => ({ name: m.name, label: m.name }))]
})
const pct = computed(() => Math.round((scan.status?.progress ?? 0) * 100))
// An empty tab reports zeros; anything else means a scan ran or a list was loaded.
const info = computed(() => {
  const i = p.info
  return i && (i.count || i.address || i.error || i.file || i.durationMs) ? i : null
})
// A pointer scan that finished with nothing; rescans and loaded lists are not hinted.
const noPaths = computed(() => {
  const i = info.value
  return !!i && !p.running && !i.count && !i.rescans && !i.file && !i.stopped && !i.truncated && !!i.address
})
const saveName = ref('')
const compareWith = ref('')
const compareOptions = computed(() => p.files.map((f) => f.name).filter((n) => n !== info.value?.file))
watch(
  () => p.info?.file,
  (f) => {
    if (f) saveName.value = f
  },
)

function tabLabel(t: PointerStatus) {
  const empty = !(t.count || t.address || t.file || t.durationMs)
  return `${t.name || `Pointers ${t.id}`} (${empty ? 'new' : t.count.toLocaleString()})`
}

function renameTab() {
  const t = p.info
  if (!t) return
  const name = window.prompt('Name this pointer scan (empty for the default)', t.name || `Pointers ${t.id}`)
  if (name !== null) p.renameTab(name === `Pointers ${t.id}` ? '' : name)
}

async function loadModules() {
  try {
    modules.value = await api.modules()
  } catch {
    modules.value = []
  }
}
watch(
  () => scan.status?.process?.pid,
  () => {
    modules.value = []
    module.value = ''
  },
)

function submit() {
  formError.value = ''
  const off = Number.parseInt(maxOffset.value.trim().replace(/^0x/i, ''), 16)
  if (!/^(0x)?[0-9a-f]+$/i.test(maxOffset.value.trim()) || !(off > 0)) {
    formError.value = 'The largest offset must be a hex number like 1000.'
    return
  }
  void p.start({
    maxDepth: maxDepth.value,
    maxOffset: off,
    maxResults: maxResults.value,
    module: module.value || undefined,
    negative: negative.value,
    aligned: aligned.value,
  })
}

const summary = computed(() => {
  if (p.running) {
    const phase = scan.status?.phase
    if (phase === 'rescan') {
      return checking.value
        ? `Checking the paths about once a second for ${checking.value} s; keep playing… ${pct.value}%`
        : `Checking every path… ${pct.value}%`
    }
    return phase === 'paths'
      ? `Following pointers… ${pct.value}%`
      : `Reading memory into the pointer map… ${pct.value}%`
  }
  const i = info.value
  if (!i) return ''
  const secs = (i.durationMs / 1000).toFixed(1)
  const from = i.file ? ` from "${i.file}"` : ''
  if (i.rescans) {
    return `${i.count.toLocaleString()} paths${from} left after ${i.rescans} rescan${i.rescans > 1 ? 's' : ''} (last took ${secs} s)`
  }
  if (!i.durationMs) return `${i.count.toLocaleString()} paths${from}`
  const map = i.entries ? `, ${i.entries.toLocaleString()} pointers in memory` : ''
  return `${i.count.toLocaleString()} paths to ${i.address} in ${secs} s${map}`
})

// Where the paths lead now; on demand only, since it resolves every path.
const targets = ref<PointerTargets | null>(null)
const targetsBusy = ref(false)
watch(
  [() => p.tab, () => info.value?.count, () => info.value?.durationMs, () => info.value?.rescans, () => p.running],
  () => (targets.value = null),
)
const elsewhere = computed(() =>
  targets.value ? targets.value.resolved - targets.value.targets.reduce((n, t) => n + t.count, 0) : 0,
)
async function loadTargets() {
  const tab = p.tab
  targetsBusy.value = true
  await scan.act(async () => {
    const t = await api.pointerTargets(tab)
    if (tab === p.tab) targets.value = t
  })
  targetsBusy.value = false
}

function onPage(e: { first: number }) {
  void p.goto(e.first)
}
</script>

<template>
  <section id="pointer-scan" class="card pointers">
    <header class="toolbar">
      <h2>Pointer scan</h2>
    </header>
    <div class="tabbar">
      <Tabs :value="p.tab" scrollable @update:value="p.tab = Number($event)">
        <TabList>
          <Tab v-for="t in p.tabs" :key="t.id" :value="t.id">
            {{ tabLabel(t) }}
            <span v-if="scan.status?.pointerTab === t.id" class="dot" title="Running"></span>
          </Tab>
        </TabList>
      </Tabs>
      <Button
        label="New pointer scan"
        size="small"
        text
        :disabled="p.tabs.length >= 8"
        title="Another independent list of paths"
        @click="p.addTab()"
      />
      <Button label="Rename" size="small" text severity="secondary" @click="renameTab" />
      <Button
        v-if="p.tabs.length > 1"
        label="Close"
        size="small"
        text
        severity="secondary"
        :disabled="p.running"
        @click="p.closeTab()"
      />
    </div>
    <p class="muted intro">
      Finds chains of pointers from a game module to an address. Unlike the address itself, a chain usually still
      works after the game restarts. Use <em>Find pointers</em> on an address list entry, or type the address.
    </p>

    <form class="form" @submit.prevent="submit">
      <div class="row">
        <div class="field">
          <label for="ps-addr">Address</label>
          <InputText
            id="ps-addr"
            v-model="p.address"
            class="mono"
            required
            autocomplete="off"
            spellcheck="false"
            placeholder="0x2d3f0d528"
          />
        </div>
        <div class="field">
          <label for="ps-type">Value type</label>
          <Select v-model="p.type" input-id="ps-type" :options="TYPES" option-label="label" option-value="value" />
        </div>
        <div class="field">
          <label for="ps-module">Starting in</label>
          <Select
            v-model="module"
            input-id="ps-module"
            :options="moduleOptions"
            option-label="label"
            option-value="name"
            placeholder="Any module"
            filter
            @show="modules.length || loadModules()"
          />
        </div>
      </div>
      <div class="row">
        <div class="field">
          <label for="ps-depth">Most pointers in a chain</label>
          <InputNumber v-model="maxDepth" input-id="ps-depth" :min="1" :max="10" show-buttons :use-grouping="false" />
        </div>
        <div class="field">
          <label for="ps-off">Largest offset (hex)</label>
          <InputText id="ps-off" v-model="maxOffset" class="mono w-off" autocomplete="off" spellcheck="false" />
        </div>
        <div class="field">
          <label for="ps-max">Stop after</label>
          <InputNumber v-model="maxResults" input-id="ps-max" :min="1" :max="1000000" suffix=" paths" />
        </div>
      </div>
      <div class="row checks">
        <label class="check"><Checkbox v-model="aligned" binary /> Offsets are multiples of 4</label>
        <label class="check"><Checkbox v-model="negative" binary /> Allow negative offsets</label>
      </div>
      <div class="row">
        <Button type="submit" label="Scan for pointers" :disabled="!scan.status?.process || scan.running" />
        <Button type="button" label="Stop" severity="danger" outlined :disabled="!p.running" @click="p.stop()" />
        <Button
          type="button"
          label="Clear"
          severity="secondary"
          outlined
          :disabled="p.running || !info"
          @click="p.clear()"
        />
      </div>
    </form>

    <form v-if="info && !info.error?.startsWith('the pointer map')" class="form rescan" @submit.prevent="rescan">
      <p class="muted intro">
        After the game restarts (attach to the new process; the paths stay) or reloads the object, keep only the
        paths that still find it. Repeat until a few are left.
      </p>
      <div class="row">
        <div class="field">
          <label for="ps-by">Keep paths whose</label>
          <Select v-model="rescanBy" input-id="ps-by" :options="RESCAN_BY" option-label="label" option-value="value" />
        </div>
        <div class="field">
          <label for="ps-want">{{ rescanBy === 'address' ? 'Address' : `Value (${TYPE_LABELS[p.type]})` }}</label>
          <InputText
            id="ps-want"
            v-model="rescanInput"
            class="mono"
            autocomplete="off"
            spellcheck="false"
            :placeholder="rescanBy === 'address' ? '0x2d3f0d528' : '12345'"
          />
        </div>
        <div v-if="rescanBy === 'address'" class="keep">
          <label class="check">
            <Checkbox v-model="keepChecking" binary /> Keep checking for
          </label>
          <InputNumber
            v-model="checkSeconds"
            :min="1"
            :max="300"
            suffix=" s"
            :disabled="!keepChecking"
            class="w-secs"
            aria-label="Seconds to keep checking"
          />
        </div>
        <Button
          type="submit"
          label="Rescan pointers"
          severity="secondary"
          :disabled="!scan.status?.process || scan.running || !info.count || !rescanInput.trim()"
        />
      </div>
      <small v-if="rescanBy === 'address' && keepChecking" class="muted">
        Drops paths that break while you play: a game sometimes clears a link in the chain for a moment, so the paths
        that lead to the address the whole time are the reliable ones. Stop ends it early and keeps the paths that held
        until then.
      </small>
    </form>

    <div class="files">
      <form v-if="info?.count" class="row" @submit.prevent="p.save(saveName)">
        <div class="field">
          <label for="ps-save">Save these paths as</label>
          <InputText id="ps-save" v-model="saveName" autocomplete="off" spellcheck="false" placeholder="name" />
        </div>
        <Button type="submit" label="Save" severity="secondary" :disabled="p.running || !saveName.trim()" />
      </form>
      <SavedLists
        v-if="scan.status?.process && !p.filesError"
        kind="pointers"
        :files="p.files"
        :game="scan.status.process.name"
        load-label="Load into this tab"
        load-title="Replaces this tab's paths"
        :disabled="p.running"
        @load="p.loadFile"
        @remove="p.deleteFile"
        @uploaded="p.loadFiles"
      />
      <form v-if="info?.count && compareOptions.length" class="row" @submit.prevent="p.compare(compareWith)">
        <div class="field">
          <label for="ps-compare">Keep only paths also in</label>
          <Select
            v-model="compareWith"
            input-id="ps-compare"
            :options="compareOptions"
            placeholder="a saved list"
          />
        </div>
        <Button
          type="submit"
          label="Compare"
          severity="secondary"
          :disabled="p.running || !compareOptions.includes(compareWith)"
        />
        <small class="muted hint">
          Saved a list in an earlier game session? Paths found in both sessions usually survive restarts.
        </small>
      </form>
      <small v-if="p.filesError && scan.status?.process" class="muted">Saving is unavailable: {{ p.filesError }}</small>
    </div>

    <Message v-if="formError" severity="error">{{ formError }}</Message>
    <Message v-if="info?.error" severity="error">{{ info.error }}</Message>
    <Message v-else-if="info?.truncated" severity="warn">
      Stopped at the path limit. Lower the depth or the largest offset, or pick a module, to see fewer and shorter
      paths.
    </Message>
    <Message v-else-if="noPaths" severity="info">
      No paths found. Raise the largest offset (to 10000, say: a value deep in an array or a large object sits
      thousands of bytes into it) or the number of pointers in a chain, and scan again. Some values have no stable
      pointer at all.
    </Message>
    <Message v-else-if="info?.stopped" severity="warn">
      {{
        info.rescans
          ? 'Stopped before the end; these paths held until then.'
          : 'Stopped before the end; these are the paths found so far.'
      }}
    </Message>

    <div v-if="p.running || info" class="progress">
      <ProgressBar :value="p.running ? pct : 0" :show-value="false" class="bar" aria-label="Pointer scan progress" />
      <span role="status">{{ summary }}</span>
      <Button v-if="info?.count" type="button" label="Refresh values" size="small" text @click="p.load()" />
      <Button
        v-if="info?.count && !p.running"
        type="button"
        label="Where do they lead?"
        size="small"
        text
        :loading="targetsBusy"
        title="Resolves every path now and counts the addresses they lead to"
        @click="loadTargets"
      />
    </div>
    <ul v-if="targets && !p.running" class="targets">
      <li v-for="t in targets.targets" :key="t.address">
        {{ t.count.toLocaleString() }} path{{ t.count === 1 ? '' : 's' }} →
        <span class="mono">{{ t.address }}</span>
      </li>
      <li v-if="elsewhere" class="muted">{{ elsewhere.toLocaleString() }} more lead elsewhere</li>
      <li v-if="targets.unresolved" class="muted">{{ targets.unresolved.toLocaleString() }} unresolved</li>
    </ul>

    <DataTable
      v-if="info?.count && !p.running"
      :value="p.items"
      lazy
      :paginator="info.count > PATH_PAGE"
      :rows="PATH_PAGE"
      :first="p.offset"
      :total-records="info.count"
      size="small"
      striped-rows
      scrollable
      scroll-height="28rem"
      @page="onPage"
    >
      <Column header="Path">
        <template #body="{ data }"><span class="mono">{{ pointerExpr(data.base, data.offsets) }}</span></template>
      </Column>
      <Column header="Leads to">
        <template #body="{ data }">
          <span class="mono" :class="{ muted: data.address !== info.address }">{{ data.address ?? '?' }}</span>
        </template>
      </Column>
      <Column header="Value">
        <template #body="{ data }"><span class="mono">{{ showValue(data.value, p.type as ValueType, false) }}</span></template>
      </Column>
      <Column>
        <template #header><span class="visually-hidden">Add</span></template>
        <template #body="{ data }">
          <Button
            type="button"
            label="Add to address list"
            size="small"
            text
            @click="watchStore.add(data.base, p.type, '', data.offsets)"
          />
        </template>
      </Column>
    </DataTable>
  </section>
</template>

<style scoped>
.pointers {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.intro {
  margin: 0;
  max-width: 60rem;
}
.form {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
  align-items: end;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: 0.85rem;
  color: var(--p-text-muted-color);
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.tabbar {
  display: flex;
  align-items: center;
  gap: 0.25rem;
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
.files {
  display: flex;
  flex-wrap: wrap;
  gap: 1.5rem;
  align-items: end;
}
.w-off {
  width: 8rem;
}
.keep {
  display: inline-flex;
  align-items: center;
  gap: 0.5rem;
}
.hint {
  flex-basis: 100%;
}
.w-secs :deep(input) {
  width: 5rem;
}
.targets {
  margin: 0;
  padding-left: 1.25rem;
  font-size: 0.9rem;
}
.progress {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  flex-wrap: wrap;
}
.bar {
  width: 10rem;
  height: 0.4rem;
}
</style>
