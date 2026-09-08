<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { Op, ValueType } from '../api'
import { MAIN_TYPES, TYPE_LABELS, VARIANT_TYPES, isInt, needsValue, opsFor, showValue, wireValue } from '../format'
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
const drafts = ref<Record<string, string>>({})

const firstScan = computed(() => scan.type === null)
const type = computed(() => scan.type ?? pickedType.value)
const ops = computed(() => opsFor(firstScan.value))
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
  })
}

const from = computed(() => (scan.total ? scan.offset + 1 : 0))
const to = computed(() => Math.min(scan.offset + PAGE, scan.total))

async function writeRow(address: string) {
  const v = drafts.value[address]
  if (v === undefined || v === '') return
  await scan.write(address, type.value, wireValue(v, type.value, hexOn.value))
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
        <input v-model="value" required autocomplete="off" spellcheck="false" class="mono" />
      </label>
      <label v-if="op === 'range'">
        To
        <input v-model="value2" required autocomplete="off" spellcheck="false" class="mono" />
      </label>
      <label class="check"><input v-model="scan.hex" type="checkbox" :disabled="!intType" /> Hex</label>
      <label class="check"><input v-model="not" type="checkbox" :disabled="op === 'any'" /> Not</label>
      <label class="check"><input v-model="aligned" type="checkbox" :disabled="!firstScan" /> Aligned</label>
      <template v-if="firstScan">
        <label>
          Start address (hex)
          <input v-model="start" class="mono" size="14" placeholder="0x0" autocomplete="off" spellcheck="false" />
        </label>
        <label>
          End address (hex)
          <input v-model="end" class="mono" size="14" placeholder="0x7fffffffffff" autocomplete="off" spellcheck="false" />
        </label>
      </template>
      <button type="submit" class="primary" :disabled="!attached || scan.scanning">
        {{ firstScan ? 'First scan' : 'Next scan' }}
      </button>
      <button type="button" :disabled="!scan.scanning" @click="scan.stopScan()">Stop</button>
      <button type="button" :disabled="scan.scanning || firstScan" @click="scan.reset()">Reset</button>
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
            <th scope="col">Current</th>
            <th scope="col">Previous</th>
            <th scope="col">Write</th>
            <th scope="col"><span class="visually-hidden">Watch</span></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="r in scan.items" :key="r.address">
            <td class="mono">{{ r.address }}</td>
            <td class="mono">{{ showValue(r.value, type, hexOn) }}</td>
            <td class="mono muted">{{ showValue(r.previous, type, hexOn) }}</td>
            <td class="write">
              <input
                v-model="drafts[r.address]"
                class="mono"
                size="10"
                :aria-label="`New value for ${r.address}`"
                autocomplete="off"
                @keydown.enter="writeRow(r.address)"
              />
              <button type="button" :disabled="!drafts[r.address]" @click="writeRow(r.address)">Write</button>
            </td>
            <td><button type="button" @click="watchStore.add(r.address, type, '')">Add to watch list</button></td>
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
