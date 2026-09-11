<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { api, type Module, type Op, type Regions, type Rounding, type ValueType } from '../api'
import { MAIN_TYPES, TEXT_TYPES, TYPE_LABELS, VARIANT_TYPES, isFloat, isInt, isRelative, needsValue, opsFor, showValue, wireValue } from '../format'
import { PAGE, useScanStore } from '../stores/scan'
import { useWatchStore } from '../stores/watch'

const scan = useScanStore()
const watchStore = useWatchStore()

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
const moduleFilter = ref('')
const moduleName = ref('')
const drafts = ref<Record<string, string>>({})

const firstScan = computed(() => scan.type === null)
const type = computed(() => scan.type ?? pickedType.value)
const ops = computed(() => opsFor(firstScan.value, type.value))
const intType = computed(() => isInt(type.value))
const hexOn = computed(() => scan.hex && intType.value)
const attached = computed(() => !!scan.status?.process)

watch(ops, (list) => {
  if (!list.some((o) => o.id === op.value)) op.value = 'eq'
})

const st = computed(() => scan.status)
const pct = computed(() => Math.round((st.value?.progress ?? 0) * 100))
const summary = computed(() => {
  const s = st.value
  if (!s) return ''
  if (s.scanning) return `Scanning… ${pct.value}%`
  if (s.type === null) return 'No scan yet.'
  const ms = s.durationMs
  const t = ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(2)} s`
  return `${s.count.toLocaleString()} ${s.count === 1 ? 'match' : 'matches'} in ${t}`
})

const relative = computed(() => isRelative(op.value))
const savedNames = computed(() => st.value?.saved ?? [])
const textType = computed(() => type.value === 'utf8' || type.value === 'utf16')
const allTypes = computed(() => type.value === 'all')

watch(savedNames, (names) => {
  if (compareTo.value !== FIRST && compareTo.value && !names.includes(compareTo.value)) compareTo.value = ''
})

async function save() {
  const n = saveName.value.trim()
  if (!n) return
  await scan.saveScan(n)
  if (savedNames.value.includes(n)) saveName.value = ''
}
const floatType = computed(() => isFloat(type.value))
const filteredModules = computed(() => {
  const f = moduleFilter.value.trim().toLowerCase()
  return f ? modules.value.filter((m) => m.name.toLowerCase().includes(f) || m.start === moduleName.value) : modules.value
})

async function loadModules() {
  try {
    modules.value = await api.modules()
  } catch {
    modules.value = []
  }
  moduleName.value = ''
}

function onToggle(e: Event) {
  if ((e.target as HTMLDetailsElement).open) void loadModules()
}

// A different process has different modules.
watch(
  () => st.value?.process?.pid,
  () => {
    modules.value = []
    moduleName.value = ''
  },
)

function pickModule() {
  const m = modules.value.find((x) => x.start === moduleName.value)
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

const from = computed(() => (scan.total ? scan.offset + 1 : 0))
const to = computed(() => Math.min(scan.offset + PAGE, scan.total))

// After an "All" scan each result has its own type.
const rowHex = (t: ValueType) => scan.hex && isInt(t)

async function writeRow(address: string, t: ValueType) {
  const v = drafts.value[address]
  if (v === undefined || v === '') return
  await scan.write(address, t, wireValue(v, t, rowHex(t)))
  delete drafts.value[address]
  await scan.refresh()
}
</script>

<template>
  <section class="card scan">
    <h2>Scan</h2>

    <form class="form" @submit.prevent="submit">
      <label>
        Value type
        <select v-model="pickedType" :disabled="!firstScan">
          <option v-for="t in MAIN_TYPES" :key="t" :value="t">{{ TYPE_LABELS[t] }}</option>
          <optgroup label="Unsigned / signed variants">
            <option v-for="t in VARIANT_TYPES" :key="t" :value="t">{{ TYPE_LABELS[t] }}</option>
          </optgroup>
          <optgroup label="Byte arrays and text">
            <option v-for="t in TEXT_TYPES" :key="t" :value="t">{{ TYPE_LABELS[t] }}</option>
          </optgroup>
        </select>
      </label>
      <label>
        Search
        <select v-model="op">
          <option v-for="o in ops" :key="o.id" :value="o.id">{{ o.label }}</option>
        </select>
      </label>
      <label v-if="needsValue(op)">
        {{ op === 'range' ? 'From' : 'Value' }}
        <input
          v-model="value"
          required
          autocomplete="off"
          spellcheck="false"
          class="mono"
          :placeholder="type === 'bytes' ? '12 ?? AB' : ''"
        />
      </label>
      <label v-if="op === 'range'">
        To
        <input v-model="value2" required autocomplete="off" spellcheck="false" class="mono" />
      </label>
      <label class="check"><input v-model="scan.hex" type="checkbox" :disabled="!intType" /> Hex</label>
      <label class="check"><input v-model="not" type="checkbox" :disabled="op === 'any'" /> Not</label>
      <label class="check"><input v-model="aligned" type="checkbox" :disabled="!firstScan" /> Aligned</label>
      <label v-if="floatType && needsValue(op)">
        Rounding
        <select v-model="rounding">
          <option value="rounded">Rounded (default)</option>
          <option value="extreme">Extreme</option>
          <option value="truncated">Truncated</option>
        </select>
      </label>
      <label v-if="!firstScan && relative">
        Compare to
        <select v-model="compareTo">
          <option value="">Previous scan</option>
          <option :value="FIRST" :disabled="!st?.canCompareFirst">First scan</option>
          <option v-for="n in savedNames" :key="n" :value="n">Saved: {{ n }}</option>
        </select>
      </label>
      <label v-if="textType && needsValue(op)" class="check">
        <input v-model="caseSensitive" type="checkbox" /> Case sensitive
      </label>
      <label class="check"><input v-model="pause" type="checkbox" /> Pause the game while scanning</label>
      <details v-if="firstScan" class="options" @toggle="onToggle">
        <summary>Memory scan options</summary>
        <div class="form">
          <label>
            Writable
            <select v-model="regions.writable">
              <option value="yes">Yes</option><option value="no">No</option><option value="any">Any</option>
            </select>
          </label>
          <label>
            Executable
            <select v-model="regions.executable">
              <option value="yes">Yes</option><option value="no">No</option><option value="any">Any</option>
            </select>
          </label>
          <label>
            CopyOnWrite
            <select v-model="regions.copyOnWrite">
              <option value="yes">Yes</option><option value="no">No</option><option value="any">Any</option>
            </select>
          </label>
          <label v-if="modules.length">
            Filter modules
            <input v-model="moduleFilter" autocomplete="off" spellcheck="false" />
          </label>
          <label v-if="modules.length">
            Module
            <select v-model="moduleName" @change="pickModule">
              <option value="">All memory</option>
              <option v-for="m in filteredModules" :key="m.start" :value="m.start">{{ m.name }}</option>
            </select>
          </label>
          <label>
            Start address (hex)
            <input v-model="start" class="mono" size="14" placeholder="0x0" autocomplete="off" spellcheck="false" />
          </label>
          <label>
            End address (hex)
            <input v-model="end" class="mono" size="14" placeholder="0x7fffffffffff" autocomplete="off" spellcheck="false" />
          </label>
          <label>
            Fast scan
            <select v-model="fast">
              <option value="off">Off</option>
              <option value="alignment">Alignment</option>
              <option value="lastDigits">Last digits</option>
            </select>
          </label>
          <label v-if="fast !== 'off'">
            {{ fast === 'alignment' ? 'Alignment (hex)' : 'Last digits (hex, 1-8)' }}
            <input v-model="fastValue" class="mono" size="10" required autocomplete="off" spellcheck="false" />
          </label>
        </div>
      </details>
      <button type="submit" class="primary" :disabled="!attached || scan.scanning">
        {{ firstScan ? 'First scan' : 'Next scan' }}
      </button>
      <button
        type="button"
        :disabled="scan.scanning || !st?.canUndo"
        title="Back to the results before the last next scan"
        @click="scan.undo()"
      >
        Undo scan
      </button>
      <button type="button" :disabled="!scan.scanning" @click="scan.stopScan()">Stop</button>
      <button type="button" :disabled="scan.scanning || firstScan" @click="scan.reset()">Reset</button>
    </form>

    <form v-if="!firstScan" class="form" aria-label="Saved scans" @submit.prevent="save">
      <label>
        Save these results as
        <input v-model="saveName" maxlength="40" size="12" autocomplete="off" placeholder="name" />
      </label>
      <button type="submit" :disabled="scan.scanning || !saveName.trim()">Save scan</button>
      <span v-for="n in savedNames" :key="n" class="saved">
        {{ n }}
        <button type="button" :aria-label="`Delete saved scan ${n}`" @click="scan.deleteSaved(n)">×</button>
      </span>
    </form>

    <p v-if="!attached" class="muted">Attach to a process to scan.</p>
    <p v-else-if="st?.process?.alive === false" class="error" role="alert">
      {{ st.process.name }} (PID {{ st.process.pid }}) is no longer running.
    </p>
    <p v-if="st?.error" class="error" role="alert">{{ st.error }}</p>

    <div class="progress">
      <progress :value="st?.scanning ? st.progress : 0" max="1" aria-label="Scan progress"></progress>
      <span role="status">{{ attached ? `${st?.process?.name} (PID ${st?.process?.pid}): ${summary}` : '' }}</span>
    </div>

    <div class="scroll">
      <table v-if="scan.items.length">
        <thead>
          <tr>
            <th scope="col">Address</th>
            <th v-if="allTypes" scope="col">Type</th>
            <th scope="col">Current</th>
            <th scope="col">Previous</th>
            <th scope="col">Write</th>
            <th scope="col"><span class="visually-hidden">Watch</span></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="r in scan.items" :key="r.address">
            <td class="mono">{{ r.address }}</td>
            <td v-if="allTypes">{{ TYPE_LABELS[r.type] }}</td>
            <td class="mono">{{ showValue(r.value, r.type, rowHex(r.type)) }}</td>
            <td class="mono muted">{{ showValue(r.previous, r.type, rowHex(r.type)) }}</td>
            <td class="write">
              <input
                v-model="drafts[r.address]"
                class="mono"
                size="10"
                :aria-label="`New value for ${r.address}`"
                autocomplete="off"
                @keydown.enter="writeRow(r.address, r.type)"
              />
              <button type="button" :disabled="!drafts[r.address]" @click="writeRow(r.address, r.type)">Write</button>
            </td>
            <td><button type="button" @click="watchStore.add(r.address, r.type, '')">Add to watch list</button></td>
          </tr>
        </tbody>
      </table>
    </div>

    <nav v-if="scan.total > PAGE" class="pager" aria-label="Result pages">
      <button :disabled="scan.offset === 0" @click="scan.page(-1)">Previous</button>
      <span class="muted">{{ from }}–{{ to }} of {{ scan.total.toLocaleString() }}</span>
      <button :disabled="to >= scan.total" @click="scan.page(1)">Next</button>
    </nav>
  </section>
</template>

<style scoped>
.scan {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  min-height: 0;
}
.form {
  display: flex;
  flex-wrap: wrap;
  align-items: end;
  gap: 0.75rem;
}
.form label {
  display: grid;
  gap: 0.25rem;
}
.form label.check {
  display: flex;
  align-items: center;
  gap: 0.35rem;
  padding-bottom: 0.4rem;
}
.options {
  flex-basis: 100%;
}
.saved {
  display: inline-flex;
  align-items: center;
  gap: 0.25rem;
}
.options .form {
  margin-top: 0.5rem;
}
.progress {
  display: flex;
  align-items: center;
  gap: 0.75rem;
}
progress {
  width: 12rem;
}
.write {
  display: flex;
  gap: 0.35rem;
}
.pager {
  display: flex;
  align-items: center;
  gap: 0.75rem;
}
p {
  margin: 0;
}
</style>
