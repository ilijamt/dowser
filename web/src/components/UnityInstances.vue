<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import Message from 'openvue/message'
import MultiSelect from 'openvue/multiselect'
import { api, errorText, type UnityClassItem, type UnityField, type UnityInstance } from '../api'
import { usePending } from '../composables/pending'
import HelpNote from './HelpNote.vue'

// The objects of a class in the game's memory, as a table: chosen fields as columns,
// sortable, each row opening the browser at the object (or at its asset, which follows
// the asset when the game reloads it).
const props = defineProps<{ index: number; name: string; fields: UnityField[]; parent: UnityClassItem | null }>()
const emit = defineEmits<{ browse: [path: string]; close: [] }>()
const { busy, run } = usePending()

const MAX = 2000
const chosen = ref<string[]>([])
const sub = ref(false)
const items = ref<UnityInstance[]>([])
const total = ref<number | null>(null)
const error = ref('')
// The columns of the last search (the choice may change before the next one).
const columns = ref<string[]>([])

// A property's backing field reads as the property.
const stepName = (n: string) => /^<(.+)>k__BackingField$/.exec(n)?.[1] ?? n
// Parents' instance fields too (an object has them all); the root classes add none.
const inherited = ref<{ field: UnityField; from: string }[]>([])
const ROOTS = new Set(['System.Object', 'System.ValueType', 'UnityEngine.Object'])
async function loadInherited() {
  const index = props.index
  const out: { field: UnityField; from: string }[] = []
  let p = props.parent
  try {
    for (let depth = 0; p && p.address && depth < 16; depth++) {
      const full = p.namespace ? `${p.namespace}.${p.name}` : p.name
      if (ROOTS.has(full)) break
      const c = await api.unityClass(p.index)
      for (const f of c.fields) if (!f.static) out.push({ field: f, from: c.name })
      p = c.parent
    }
  } catch {
    // A parent not readable now: offer the fields found so far.
  }
  if (index === props.index) inherited.value = out
}
const fieldOptions = computed(() => {
  const own = new Set(props.fields.map((f) => f.name))
  return [
    ...props.fields.map((f) => ({ label: `${stepName(f.name)} (${f.type})`, value: f.name })),
    ...inherited.value
      .filter((i) => !own.has(i.field.name))
      .map((i) => ({ label: `${stepName(i.field.name)} (${i.field.type}, from ${i.from})`, value: i.field.name })),
  ]
})

watch(
  () => props.index,
  () => {
    items.value = []
    total.value = null
    chosen.value = []
    columns.value = []
    error.value = ''
    inherited.value = []
    void loadInherited()
  },
  { immediate: true },
)

async function find() {
  await run('find', async () => {
    try {
      const fields = [...chosen.value]
      const r = await api.unityInstances(props.index, fields, sub.value)
      items.value = r.items
      total.value = r.total
      // With none chosen the daemon picks the fields that tell objects apart.
      columns.value = r.columns
      error.value = ''
    } catch (e) {
      error.value = errorText(e)
    }
  })
}

const showClass = computed(() => items.value.some((i) => i.class !== items.value[0]?.class))
const showAsset = computed(() => items.value.some((i) => i.asset))

// Sorting: by a column key (`address`, `class`, `asset`, or a field name), numbers as numbers.
const sortBy = ref('address')
const desc = ref(false)
function sortOn(key: string) {
  if (sortBy.value === key) desc.value = !desc.value
  else {
    sortBy.value = key
    desc.value = false
  }
}
const ariaSort = (key: string) => (sortBy.value === key ? (desc.value ? 'descending' : 'ascending') : undefined)
const assetName = (i: UnityInstance) => (i.asset ? (i.asset.title ?? i.asset.name) : '')
function cell(i: UnityInstance, key: string): string {
  if (key === 'address') return i.address
  if (key === 'class') return i.class
  if (key === 'asset') return assetName(i)
  return i.values[key] ?? ''
}
const asNumber = (s: string) => (/^-?\d+(\.\d+)?$/.test(s) ? Number(s) : null)
const rows = computed(() => {
  const key = sortBy.value
  const out = [...items.value]
  out.sort((a, b) => {
    let r: number
    if (key === 'address') {
      const d = BigInt(a.address) - BigInt(b.address)
      r = d < 0n ? -1 : d > 0n ? 1 : 0
    } else {
      const x = cell(a, key)
      const y = cell(b, key)
      const nx = asNumber(x)
      const ny = asNumber(y)
      r = nx !== null && ny !== null ? nx - ny : x.localeCompare(y, undefined, { numeric: true })
    }
    return desc.value ? -r : r
  })
  return out
})

/** An asset's object by its id, so the path follows the asset; any other by its address. */
const browsePath = (i: UnityInstance) => (i.asset ? `@${i.asset.id}` : `@${i.address}`)
</script>

<template>
  <section class="inst" aria-labelledby="ui-title">
    <header class="toolbar">
      <h4 id="ui-title">Instances of {{ name }}</h4>
      <span class="push"></span>
      <Button label="Close" size="small" text severity="secondary" :aria-label="`Close instances of ${name}`" @click="emit('close')" />
    </header>
    <HelpNote lead="Every object of the class in the game's memory, with the fields you pick.">
      A search of writable memory for the class pointer at the start of objects; each hit is checked before it is
      listed. Browse opens one in the browser: an object by its address (for this session), an asset by its id (found
      again after a restart).
    </HelpNote>
    <form class="row" @submit.prevent="find()">
      <div class="field grow">
        <label for="ui-fields">Columns</label>
        <MultiSelect
          v-model="chosen"
          input-id="ui-fields"
          :options="fieldOptions"
          option-label="label"
          option-value="value"
          filter
          placeholder="Default: its name and asset"
          :max-selected-labels="3"
          class="w-fields"
        />
      </div>
      <label class="check"><Checkbox v-model="sub" binary /> Also classes deriving from it</label>
      <Button type="submit" label="Find" size="small" outlined :loading="busy('find')" :disabled="busy('find')" />
    </form>
    <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>
    <p v-if="total !== null" class="muted small" role="status">
      {{ total.toLocaleString() }} {{ total === 1 ? 'object' : 'objects' }}<template v-if="items.length < total">, the first {{ items.length.toLocaleString() }} shown</template><template v-if="total >= MAX">; pick a narrower class</template>
    </p>
    <div v-if="items.length" class="table-scroll list">
      <table class="ut">
        <thead>
          <tr>
            <th scope="col" :aria-sort="ariaSort('address')"><button type="button" class="sort" @click="sortOn('address')">Address</button></th>
            <th v-if="showClass" scope="col" :aria-sort="ariaSort('class')"><button type="button" class="sort" @click="sortOn('class')">Class</button></th>
            <th v-if="showAsset" scope="col" :aria-sort="ariaSort('asset')"><button type="button" class="sort" @click="sortOn('asset')">Asset</button></th>
            <th v-for="c in columns" :key="c" scope="col" :aria-sort="ariaSort(c)">
              <button type="button" class="sort mono" @click="sortOn(c)">{{ stepName(c) }}</button>
            </th>
            <th scope="col"><span class="sr-only">Actions</span></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="i in rows" :key="i.address">
            <td class="mono">{{ i.address }}</td>
            <td v-if="showClass" class="mono small">{{ i.class }}</td>
            <td v-if="showAsset">{{ assetName(i) }}</td>
            <td v-for="c in columns" :key="c" class="mono">{{ i.values[c] ?? '–' }}</td>
            <td class="acts">
              <Button
                label="Browse"
                size="small"
                text
                :aria-label="`Browse ${i.asset ? assetName(i) : i.address}`"
                @click="emit('browse', browsePath(i))"
              />
            </td>
          </tr>
        </tbody>
      </table>
    </div>
  </section>
</template>

<style scoped>
.inst {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}
.push {
  flex: 1;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem 1rem;
  align-items: end;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.grow {
  flex: 1 1 16rem;
}
.w-fields {
  width: 100%;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.list {
  max-height: 24rem;
  overflow-y: auto;
}
.ut {
  width: 100%;
  border-collapse: collapse;
}
.ut th,
.ut td {
  text-align: left;
  padding: 0.25rem 0.5rem 0.25rem 0;
  border-bottom: 1px solid var(--p-content-border-color);
  vertical-align: top;
}
.ut th {
  position: sticky;
  top: 0;
  background: var(--p-content-background);
  font-size: var(--text-meta);
}
.sort {
  background: none;
  border: 0;
  padding: 0;
  font: inherit;
  font-weight: 600;
  color: inherit;
  cursor: pointer;
}
th[aria-sort='ascending'] .sort::after {
  content: ' ▲';
}
th[aria-sort='descending'] .sort::after {
  content: ' ▼';
}
@media (pointer: coarse) {
  .sort {
    min-height: 40px;
  }
}
.acts {
  white-space: nowrap;
}
h4 {
  margin: 0;
  font-size: var(--text-meta);
  font-weight: 600;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}
</style>
