<script setup lang="ts">
import { computed, onActivated, onDeactivated, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import ProgressBar from 'openvue/progressbar'
import Select from 'openvue/select'
import type { Op, Regions, Rounding, ValueType } from '../api'
import { formatDuration, hexInput, isFloat, isInt, isRelative, needsValue, opsFor, percent, typeOptions, wireValue } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useScanStore } from '../stores/scan'
import ResultsTable from './ResultsTable.vue'
import SavedScans from './SavedScans.vue'
import ScanOptions, { type FastScan } from './ScanOptions.vue'

const scan = useScanStore()
const daemon = useDaemonStore()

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
// The module picked in the scan options; a different process has different modules.
const moduleStart = ref('')
watch(
  () => daemon.proc?.pid,
  () => (moduleStart.value = ''),
)
// '' = the previous scan, FIRST = the first scan, otherwise a saved scan's name.
const FIRST = '\u0000first'
const compareTo = ref('')
const caseSensitive = ref(true)
const pause = ref(false)
const rounding = ref<Rounding>('rounded')
const regions = ref<Regions>({ writable: 'yes', executable: 'any', copyOnWrite: 'any' })
const fast = ref<FastScan>('off')
const fastValue = ref('')
const optionsOpen = ref(false)

const st = computed(() => daemon.status)
const firstScan = computed(() => scan.type === null)
const type = computed(() => scan.type ?? pickedType.value)
const ops = computed(() => opsFor(firstScan.value, type.value))
const intType = computed(() => isInt(type.value))
const hexOn = computed(() => scan.hex && intType.value)
const attached = computed(() => !!st.value?.process)
const otherScanning = computed(() => daemon.scanning && !scan.busy)

watch(ops, (list) => {
  if (active.value && !list.some((o) => o.id === op.value)) op.value = 'eq'
})

const TYPE_GROUPS = typeOptions({ all: true, text: true, grouped: true })
const ROUNDING = [
  { value: 'rounded', label: 'Rounded (default)' },
  { value: 'extreme', label: 'Extreme' },
  { value: 'truncated', label: 'Truncated' },
]

const pct = computed(() => percent(daemon.progress))
const summary = computed(() => {
  const s = st.value
  if (!s) return ''
  if (scan.busy) return `Scanning… ${pct.value}%`
  if (s.type === null) return otherScanning.value ? 'Another scan tab is scanning.' : 'No scan yet.'
  return `${s.count.toLocaleString()} ${s.count === 1 ? 'match' : 'matches'} in ${formatDuration(s.durationMs)}`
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
const floatType = computed(() => isFloat(type.value))

watch(savedNames, (names) => {
  if (active.value && compareTo.value !== FIRST && compareTo.value && !names.includes(compareTo.value)) compareTo.value = ''
})

function submit() {
  void scan.startScan({
    type: type.value,
    op: op.value,
    value: needsValue(op.value) ? wireValue(value.value, type.value, hexOn.value) : '',
    value2: op.value === 'range' ? wireValue(value2.value, type.value, hexOn.value) : '',
    aligned: firstScan.value ? aligned.value : (st.value?.aligned ?? aligned.value),
    not: op.value !== 'any' && not.value,
    start: firstScan.value ? hexInput(start.value) : '',
    end: firstScan.value ? hexInput(end.value) : '',
    compareFirst: !firstScan.value && relative.value && compareTo.value === FIRST,
    compareTo: !firstScan.value && relative.value && compareTo.value && compareTo.value !== FIRST ? compareTo.value : undefined,
    caseSensitive: textType.value ? caseSensitive.value : undefined,
    regions: firstScan.value ? { ...regions.value } : undefined,
    rounding: floatType.value && needsValue(op.value) ? rounding.value : undefined,
    alignment: firstScan.value && fast.value === 'alignment' ? hexInput(fastValue.value) : undefined,
    lastDigits: firstScan.value && fast.value === 'lastDigits' ? fastValue.value.trim() : undefined,
    pause: pause.value,
  })
}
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

      <ScanOptions
        v-if="firstScan"
        v-model:open="optionsOpen"
        v-model:regions="regions"
        v-model:start="start"
        v-model:end="end"
        v-model:module="moduleStart"
        v-model:fast="fast"
        v-model:fastValue="fastValue"
        class="options"
      />

      <div class="actions">
        <Button
          type="submit"
          :label="firstScan ? 'First scan' : 'Next scan'"
          :disabled="!attached || daemon.running"
          :title="otherScanning ? 'Another scan tab is scanning' : daemon.job === 'pointers' ? 'A pointer scan is running' : undefined"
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

    <SavedScans v-if="!firstScan" />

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

    <ResultsTable v-if="scan.total" />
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
.progress {
  display: flex;
  align-items: center;
  gap: 0.75rem;
}
.bar {
  width: 12rem;
  height: 0.5rem;
}
</style>
