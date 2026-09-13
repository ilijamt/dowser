<script setup lang="ts">
import { computed, onActivated, onDeactivated, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import Column from 'openvue/column'
import DataTable, { type DataTablePageEvent } from 'openvue/datatable'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Panel from 'openvue/panel'
import ProgressBar from 'openvue/progressbar'
import Select from 'openvue/select'
import Tag from 'openvue/tag'
import { api, type Module, type Op, type Regions, type Rounding, type Tri, type ValueType } from '../api'
import { MAIN_TYPES, TEXT_TYPES, TYPE_LABELS, VARIANT_TYPES, isFloat, isInt, isRelative, needsValue, opsFor, showValue, wireValue } from '../format'
import { PAGE, useScanStore } from '../stores/scan'
import { useWatchStore } from '../stores/watch'

const scan = useScanStore()
const watchStore = useWatchStore()

// Each tab keeps its own panel (KeepAlive); a hidden one must not react to another tab's status.
const active = ref(true)
onActivated(() => (active.value = true))
onDeactivated(() => (active.value = false))

const pickedType = ref<ValueType>('int32')
const op = ref<Op>('eq')
const value = ref('')
const value2 = ref('')
const aligned = ref(true)
const not = ref(false)
const start = ref('')
const end = ref('')
// '' = the previous scan, FIRST = the first scan, otherwise a saved scan's name.
const FIRST = '\u0000first'
const compareTo = ref('')
const saveName = ref('')
const caseSensitive = ref(true)
const pause = ref(false)
const rounding = ref<Rounding>('rounded')
const regions = ref<Regions>({ writable: 'yes', executable: 'any', copyOnWrite: 'any' })
const fast = ref<'off' | 'alignment' | 'lastDigits'>('off')
const fastValue = ref('')
const modules = ref<Module[]>([])
const moduleStart = ref('')
const drafts = ref<Record<string, string>>({})
const optionsOpen = ref(false)

const st = computed(() => scan.status)
const firstScan = computed(() => scan.type === null)
const type = computed(() => scan.type ?? pickedType.value)
const ops = computed(() => opsFor(firstScan.value, type.value))
const intType = computed(() => isInt(type.value))
const hexOn = computed(() => scan.hex && intType.value)
const attached = computed(() => !!st.value?.process)
const otherScanning = computed(() => scan.scanning && !scan.busy)

watch(ops, (list) => {
  if (active.value && !list.some((o) => o.id === op.value)) op.value = 'eq'
})

const TYPE_GROUPS = [
  { label: 'Common', items: MAIN_TYPES },
  { label: 'Unsigned / signed variants', items: VARIANT_TYPES },
  { label: 'Byte arrays and text', items: TEXT_TYPES },
].map((g) => ({ label: g.label, items: g.items.map((t) => ({ value: t, label: TYPE_LABELS[t] })) }))
const TRI: { value: Tri; label: string }[] = [
  { value: 'yes', label: 'Yes' },
  { value: 'no', label: 'No' },
  { value: 'any', label: 'Any' },
]
const ROUNDING = [
  { value: 'rounded', label: 'Rounded (default)' },
  { value: 'extreme', label: 'Extreme' },
  { value: 'truncated', label: 'Truncated' },
]
const FAST = [
  { value: 'off', label: 'Off' },
  { value: 'alignment', label: 'Alignment' },
  { value: 'lastDigits', label: 'Last digits' },
]

const pct = computed(() => Math.round((st.value?.progress ?? 0) * 100))
const summary = computed(() => {
  const s = st.value
  if (!s) return ''
  if (scan.busy) return `Scanning… ${pct.value}%`
  if (s.type === null) return otherScanning.value ? 'Another scan tab is scanning.' : 'No scan yet.'
  const ms = s.durationMs
  const t = ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(2)} s`
  return `${s.count.toLocaleString()} ${s.count === 1 ? 'match' : 'matches'} in ${t}`
})

// A few results that kept the same value through several scans are often copies (a
// display copy, a cached one) of one real value.
const copies = computed(() => {
  const s = st.value
  const items = scan.items
  if (!s || scan.busy || s.scans < 2 || s.count < 2 || s.count > 10 || items.length !== s.count) return false
  const v = items[0].value
  return v !== null && items.every((i) => i.value === v)
})

const relative = computed(() => isRelative(op.value))
const savedNames = computed(() => st.value?.saved ?? [])
const compareOptions = computed(() => [
  { value: '', label: 'Previous scan' },
  { value: FIRST, label: 'First scan', disabled: !st.value?.canCompareFirst },
  ...savedNames.value.map((n) => ({ value: n, label: `Saved: ${n}` })),
])
const textType = computed(() => type.value === 'utf8' || type.value === 'utf16')
const allTypes = computed(() => type.value === 'all')
const floatType = computed(() => isFloat(type.value))

watch(savedNames, (names) => {
  if (active.value && compareTo.value !== FIRST && compareTo.value && !names.includes(compareTo.value)) compareTo.value = ''
})

async function save() {
  const n = saveName.value.trim()
  if (!n) return
  await scan.saveScan(n)
  if (savedNames.value.includes(n)) saveName.value = ''
}

const moduleOptions = computed(() => [{ start: '', name: 'All memory' }, ...modules.value])

async function loadModules() {
  try {
    modules.value = await api.modules()
  } catch {
    modules.value = []
  }
  moduleStart.value = ''
}

watch(optionsOpen, (open) => {
  if (open) void loadModules()
})

// A different process has different modules.
watch(
  () => st.value?.process?.pid,
  () => {
    modules.value = []
    moduleStart.value = ''
  },
)

function pickModule() {
  const m = modules.value.find((x) => x.start === moduleStart.value)
  start.value = m?.start ?? ''
  end.value = m?.end ?? ''
}

const addr = (v: string) => (v.trim() ? wireValue(v, 'uint64', true) : '')

function submit() {
  void scan.startScan({
    type: type.value,
    op: op.value,
    value: needsValue(op.value) ? wireValue(value.value, type.value, hexOn.value) : '',
    value2: op.value === 'range' ? wireValue(value2.value, type.value, hexOn.value) : '',
    aligned: firstScan.value ? aligned.value : (st.value?.aligned ?? aligned.value),
    not: op.value !== 'any' && not.value,
    start: firstScan.value ? addr(start.value) : '',
    end: firstScan.value ? addr(end.value) : '',
    compareFirst: !firstScan.value && relative.value && compareTo.value === FIRST,
    compareTo: !firstScan.value && relative.value && compareTo.value && compareTo.value !== FIRST ? compareTo.value : undefined,
    caseSensitive: textType.value ? caseSensitive.value : undefined,
    regions: firstScan.value ? { ...regions.value } : undefined,
    rounding: floatType.value && needsValue(op.value) ? rounding.value : undefined,
    alignment: firstScan.value && fast.value === 'alignment' ? addr(fastValue.value) : undefined,
    lastDigits: firstScan.value && fast.value === 'lastDigits' ? fastValue.value.trim() : undefined,
    pause: pause.value,
  })
}

// After an "All" scan each result has its own type.
const rowHex = (t: ValueType) => scan.hex && isInt(t)

async function writeRow(address: string, t: ValueType) {
  const v = drafts.value[address]
  if (v === undefined || v === '') return
  await scan.write(address, t, wireValue(v, t, rowHex(t)))
  delete drafts.value[address]
  await scan.refresh()
}

const onPage = (e: DataTablePageEvent) => scan.goto(e.first)
</script>

<template>
  <div class="scan">
    <form class="form" @submit.prevent="submit">
      <div class="field">
        <label for="vt">Value type</label>
        <Select
          v-model="pickedType"
          input-id="vt"
          :options="TYPE_GROUPS"
          option-group-label="label"
          option-group-children="items"
          option-label="label"
          option-value="value"
          :disabled="!firstScan"
          class="w-type"
        />
      </div>
      <div class="field">
        <label for="op">Search</label>
        <Select v-model="op" input-id="op" :options="ops" option-label="label" option-value="id" class="w-op" />
      </div>
      <div v-if="needsValue(op)" class="field">
        <label for="v1">{{ op === 'range' ? 'From' : 'Value' }}</label>
        <InputText
          id="v1"
          v-model="value"
          required
          autocomplete="off"
          spellcheck="false"
          class="mono"
          :placeholder="type === 'bytes' ? '12 ?? AB' : ''"
        />
      </div>
      <div v-if="op === 'range'" class="field">
        <label for="v2">To</label>
        <InputText id="v2" v-model="value2" required autocomplete="off" spellcheck="false" class="mono" />
      </div>
      <div v-if="floatType && needsValue(op)" class="field">
        <label for="rnd">Rounding</label>
        <Select v-model="rounding" input-id="rnd" :options="ROUNDING" option-label="label" option-value="value" />
      </div>
      <div v-if="!firstScan && relative" class="field">
        <label for="cmp">Compare to</label>
        <Select
          v-model="compareTo"
          input-id="cmp"
          :options="compareOptions"
          option-label="label"
          option-value="value"
          option-disabled="disabled"
        />
      </div>

      <div class="checks">
        <label class="check"><Checkbox v-model="scan.hex" binary :disabled="!intType" /> Hex</label>
        <label class="check"><Checkbox v-model="not" binary :disabled="op === 'any'" /> Not</label>
        <label class="check"><Checkbox v-model="aligned" binary :disabled="!firstScan" /> Aligned</label>
        <label v-if="textType && needsValue(op)" class="check">
          <Checkbox v-model="caseSensitive" binary /> Case sensitive
        </label>
        <label class="check"><Checkbox v-model="pause" binary /> Pause the game while scanning</label>
      </div>

      <Panel
        v-if="firstScan"
        header="Memory scan options"
        toggleable
        :collapsed="!optionsOpen"
        class="options"
        @update:collapsed="optionsOpen = !$event"
      >
        <div class="form">
          <div class="field">
            <label for="rw">Writable</label>
            <Select v-model="regions.writable" input-id="rw" :options="TRI" option-label="label" option-value="value" />
          </div>
          <div class="field">
            <label for="rx">Executable</label>
            <Select v-model="regions.executable" input-id="rx" :options="TRI" option-label="label" option-value="value" />
          </div>
          <div class="field">
            <label for="cow">CopyOnWrite</label>
            <Select v-model="regions.copyOnWrite" input-id="cow" :options="TRI" option-label="label" option-value="value" />
          </div>
          <div v-if="modules.length" class="field">
            <label for="mod">Module</label>
            <Select
              v-model="moduleStart"
              input-id="mod"
              :options="moduleOptions"
              option-label="name"
              option-value="start"
              filter
              filter-placeholder="Filter modules"
              class="w-mod"
              @change="pickModule"
            />
          </div>
          <div class="field">
            <label for="sa">Start address (hex)</label>
            <InputText id="sa" v-model="start" class="mono" size="14" placeholder="0x0" autocomplete="off" spellcheck="false" />
          </div>
          <div class="field">
            <label for="ea">End address (hex)</label>
            <InputText id="ea" v-model="end" class="mono" size="14" placeholder="0x7fffffffffff" autocomplete="off" spellcheck="false" />
          </div>
          <div class="field">
            <label for="fast">Fast scan</label>
            <Select v-model="fast" input-id="fast" :options="FAST" option-label="label" option-value="value" />
          </div>
          <div v-if="fast !== 'off'" class="field">
            <label for="fv">{{ fast === 'alignment' ? 'Alignment (hex)' : 'Last digits (hex, 1-8)' }}</label>
            <InputText id="fv" v-model="fastValue" class="mono" size="10" required autocomplete="off" spellcheck="false" />
          </div>
        </div>
      </Panel>

      <div class="actions">
        <Button
          type="submit"
          :label="firstScan ? 'First scan' : 'Next scan'"
          :disabled="!attached || scan.running"
          :title="otherScanning ? 'Another scan tab is scanning' : st?.job === 'pointers' ? 'A pointer scan is running' : undefined"
        />
        <Button
          type="button"
          label="Undo scan"
          severity="secondary"
          :disabled="scan.busy || !st?.canUndo"
          title="Back to the results before the last next scan"
          @click="scan.undo()"
        />
        <Button type="button" label="Stop" severity="danger" outlined :disabled="!scan.busy" @click="scan.stopScan()" />
        <Button type="button" label="Reset" severity="secondary" outlined :disabled="scan.busy || firstScan" @click="scan.reset()" />
      </div>
    </form>

    <form v-if="!firstScan" class="form saved" aria-label="Saved scans" @submit.prevent="save">
      <div class="field">
        <label for="sn">Save these results as</label>
        <InputText id="sn" v-model="saveName" maxlength="40" size="12" autocomplete="off" placeholder="name" />
      </div>
      <Button type="submit" label="Save scan" severity="secondary" :disabled="scan.busy || !saveName.trim()" />
      <Tag v-for="n in savedNames" :key="n" severity="secondary" class="saved-tag">
        {{ n }}
        <button type="button" class="x" :aria-label="`Delete saved scan ${n}`" @click="scan.deleteSaved(n)">×</button>
      </Tag>
    </form>

    <Message v-if="!attached" severity="secondary" variant="simple">Attach to a process to scan.</Message>
    <Message v-else-if="st?.process?.alive === false" severity="error">
      {{ st.process.name }} (PID {{ st.process.pid }}) is no longer running.
    </Message>
    <Message v-if="st?.error" severity="error">{{ st.error }}</Message>
    <Message v-else-if="copies" severity="info">
      These addresses move together, so they are probably copies of one value. Write a new value to one of them and see
      whether the game uses it.
    </Message>

    <div class="progress">
      <ProgressBar :value="scan.busy ? pct : 0" :show-value="false" class="bar" aria-label="Scan progress" />
      <span role="status">{{ attached ? summary : '' }}</span>
    </div>

    <DataTable
      v-if="scan.total"
      :value="scan.items"
      data-key="address"
      lazy
      :paginator="scan.total > PAGE"
      :rows="PAGE"
      :first="scan.offset"
      :total-records="scan.total"
      size="small"
      striped-rows
      scrollable
      scroll-height="28rem"
      @page="onPage"
    >
      <Column field="address" header="Address">
        <template #body="{ data }">
          <span class="mono">{{ data.address }}</span>
          <Tag
            v-if="data.static"
            :value="data.static"
            severity="success"
            class="static mono"
            title="Inside a module: this address stays the same after the game restarts"
          />
        </template>
      </Column>
      <Column v-if="allTypes" header="Type">
        <template #body="{ data }">{{ TYPE_LABELS[data.type as ValueType] }}</template>
      </Column>
      <Column header="Current">
        <template #body="{ data }"><span class="mono">{{ showValue(data.value, data.type, rowHex(data.type)) }}</span></template>
      </Column>
      <Column header="Previous">
        <template #body="{ data }">
          <span class="mono muted">{{ showValue(data.previous, data.type, rowHex(data.type)) }}</span>
        </template>
      </Column>
      <Column header="Write">
        <template #body="{ data }">
          <div class="write">
            <InputText
              v-model="drafts[data.address]"
              class="mono"
              size="small"
              :aria-label="`New value for ${data.address}`"
              autocomplete="off"
              @keydown.enter="writeRow(data.address, data.type)"
            />
            <Button
              type="button"
              label="Write"
              size="small"
              severity="secondary"
              :disabled="!drafts[data.address]"
              @click="writeRow(data.address, data.type)"
            />
          </div>
        </template>
      </Column>
      <Column>
        <template #header><span class="visually-hidden">Add</span></template>
        <template #body="{ data }">
          <Button type="button" label="Add to address list" size="small" text @click="watchStore.add(data.static ?? data.address, data.type, '')" />
        </template>
      </Column>
    </DataTable>
  </div>
</template>

<style scoped>
.scan {
  display: flex;
  flex-direction: column;
  gap: 1rem;
  min-height: 0;
}
.form {
  display: flex;
  flex-wrap: wrap;
  align-items: end;
  gap: 0.75rem 1rem;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: 0.85rem;
  color: var(--p-text-muted-color);
}
.w-type {
  min-width: 12rem;
}
.w-op {
  min-width: 13rem;
}
.w-mod {
  min-width: 16rem;
}
.checks {
  display: flex;
  flex-wrap: wrap;
  gap: 1rem;
  flex-basis: 100%;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  cursor: pointer;
}
.options {
  flex-basis: 100%;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  flex-basis: 100%;
}
.saved {
  align-items: center;
}
.saved-tag {
  gap: 0.25rem;
}
.x {
  border: 0;
  background: none;
  color: inherit;
  cursor: pointer;
  padding: 0 0.15rem;
  font: inherit;
}
.progress {
  display: flex;
  align-items: center;
  gap: 0.75rem;
}
.bar {
  width: 12rem;
  height: 0.5rem;
}
.static {
  margin-left: 0.5rem;
  font-size: 0.75rem;
}
.write {
  display: flex;
  gap: 0.35rem;
}
.write :deep(input) {
  width: 8rem;
}
</style>
