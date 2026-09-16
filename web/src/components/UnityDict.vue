<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Paginator, { type PageState } from 'openvue/paginator'
import { api, errorText, type DictAction, type DictEntry, type DictView } from '../api'
import { addToList } from '../actions'
import { everyCopy } from '../composables/copies'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { usePoll } from '../poll'
import { pageLinks } from '../composables/pointer'
import { useWatchStore } from '../stores/watch'
import DictParts from './DictParts.vue'
import HelpNote from './HelpNote.vue'
import { backTo, vFocusSelect } from '../composables/focus'

// A .NET Dictionary held in the field at `at`: its entries by key, edited in place. Keys
// an enum names but the dictionary lacks are listed as missing, each with Add. `closable`: it
// has a Close of its own (in the class view; in the browser, leaving the path closes it).
const props = defineProps<{ at: string; title: string; closable?: boolean }>()
const emit = defineEmits<{ close: [] }>()
const w = useWatchStore()
const { confirm, undoable } = useGuard()
const { busy, run } = usePending()

const view = ref<DictView | null>(null)
const error = ref('')
const showMissing = ref(false)
// The value being typed, by entry index; the poll leaves that row alone.
const editing = ref<number | null>(null)
const draft = ref('')
const newKey = ref<string[]>([])
const newValue = ref('1')
const newParts = ref<string[]>([])
const missingValue = ref<Record<string, string>>({})
const missingParts = ref<Record<string, string[]>>({})
// A large dictionary (hundreds of assets) is shown a page at a time, filtered by key.
const PAGE = 50
const q = ref('')
const first = ref(0)

// The daemon pages and filters, so a large dictionary costs one page per poll. A reply for a
// page or filter already left is dropped.
let asked = 0
async function load() {
  const n = ++asked
  try {
    const v = await api.unityDict(props.at, first.value, PAGE, q.value.trim())
    if (n !== asked) return
    view.value = v
    error.value = ''
  } catch (e) {
    if (n !== asked) return
    view.value = null
    error.value = errorText(e)
  }
}

const poll = usePoll(load, 1000, { visibleOnly: true })
watch(
  () => props.at,
  () => {
    view.value = null
    newKey.value = []
    newParts.value = []
    q.value = ''
    first.value = 0
    void poll.start()
  },
  { immediate: true },
)
onBeforeUnmount(() => poll.stop())

const keyParts = computed(() => view.value?.key.parts ?? [])
/** A struct key's column names its parts, in the order the entries show them. */
const keyHeader = computed(() => (keyParts.value.length > 1 ? keyParts.value.map((p) => p.name).join(', ') : 'Key'))
const valueParts = computed(() => view.value?.value.parts ?? [])
/** A value of several parts names them in its column, in the order the entries show them. */
const valueHeader = computed(() => (valueParts.value.length > 1 ? valueParts.value.map((p) => p.name).join(', ') : 'Value'))
/** A value of several numbers is edited part by part. */
const multi = computed(() => valueParts.value.length > 1)
const valueType = computed(() => (view.value?.value.parts.length === 1 ? view.value.value.parts[0].type : null))
const editable = computed(() => keyParts.value.length > 0)
const structural = computed(() => editable.value && view.value?.free === 0)

// The part an enum names (the first with choices); other parts of a missing key are 0.
const named = computed(() => keyParts.value.findIndex((p) => p.choices.length > 0))
// Missing keys and the entries matching the filter come from the daemon.
const missingShown = computed(() => view.value?.missing ?? [])
const total = computed(() => view.value?.total ?? 0)
watch(q, () => {
  first.value = 0
  void load()
})
// Entries removed (here or by the game) can leave the page past the end.
watch(total, (n) => {
  if (first.value >= n && n > 0) {
    first.value = Math.floor((n - 1) / PAGE) * PAGE
    void load()
  }
})
const rows = computed(() => view.value?.entries ?? [])
function onPage(e: PageState) {
  first.value = e.first
  void load()
}

const keyFor = (choice: string) => keyParts.value.map((_, j) => (j === named.value ? choice : '0'))

/** Writes, then offers Undo (`undo`: the edit that takes it back) when there is one. */
async function edit(action: DictAction, key: string[], value: string | null, tag: unknown, undo?: { text: string; action: DictAction; value: string | null }) {
  const copies = everyCopy.value
  await run(tag, async () => {
    try {
      const r = await api.editUnityDict(props.at, action, key, value, copies)
      error.value = ''
      if (undo) {
        const n = r.changed > 1 ? ` in ${r.changed} copies` : ''
        undoable(`${undo.text}${n}.`, async () => {
          try {
            await api.editUnityDict(props.at, undo.action, key, undo.value, copies)
          } catch (e) {
            error.value = errorText(e)
          }
          await load()
        })
      }
    } catch (e) {
      error.value = errorText(e)
    }
    await load()
  })
}

// valueText holds the parts separated by ", ": a number, an enum's name, or a flags enum's
// names (and a hex rest) joined by " | ", which is put back together as a number.
function partNumbers(e: DictEntry): string[] {
  const t = e.valueText.split(', ')
  if (t.length !== valueParts.value.length) return valueParts.value.map(() => '0')
  const num = (x: string, i: number) => valueParts.value[i].choices.find((c) => c.name === x)?.value ?? x
  return t.map((x, i) => {
    if (!x.includes(' | ')) return num(x, i)
    let v = 0n
    for (const b of x.split(' | ')) {
      const n = num(b, i)
      if (!/^(-?\d+|0x[0-9a-f]+)$/i.test(n)) return x
      v |= BigInt(n)
    }
    return String(v)
  })
}
const joined = (arr: string[]) => valueParts.value.map((_, i) => (arr[i] ?? '').trim() || '0').join(',')

const partsDraft = ref<string[]>([])
const form = ref<HTMLElement | null>(null)
function startEdit(e: DictEntry) {
  editing.value = e.index
  draft.value = e.value ?? ''
  if (multi.value) {
    partsDraft.value = partNumbers(e)
    void nextTick(() => form.value?.querySelector<HTMLInputElement>('input')?.select())
  }
}
function leaveForm(ev: FocusEvent) {
  if (!(ev.currentTarget as HTMLElement).contains(ev.relatedTarget as Node | null)) cancelEdit()
}
async function saveParts(e: DictEntry) {
  const v = joined(partsDraft.value)
  const old = joined(partNumbers(e))
  cancelEdit(true)
  if (v === old) return
  await edit('set', e.key, v, `set${e.index}`, { text: `${props.title}[${e.text}] set to ${v.replaceAll(',', ', ')}`, action: 'set', value: old })
  backTo(root.value, e.index)
}
const root = ref<HTMLElement | null>(null)
function cancelEdit(back = false) {
  const i = editing.value
  editing.value = null
  if (back && i !== null) backTo(root.value, i)
}
async function saveEdit(e: DictEntry) {
  const v = draft.value.trim()
  cancelEdit(true)
  if (!v || v === e.value) return
  await edit('set', e.key, v, `set${e.index}`, { text: `${props.title}[${e.text}] set to ${v}`, action: 'set', value: e.value })
  backTo(root.value, e.index)
}

function remove(ev: Event, e: DictEntry) {
  confirm(ev, `Remove ${e.text} from the dictionary? Entries after it move up one place.`, 'Remove', () =>
    edit('remove', e.key, null, `rm${e.index}`),
  )
}

const added = (key: string[]) => ({ text: `${key.join(', ')} added to ${props.title}`, action: 'remove' as const, value: null })

async function addNew() {
  const key = newKey.value.map((k) => k ?? '')
  await edit('add', key, multi.value ? joined(newParts.value) : newValue.value.trim(), 'add', added(key))
}

const addMissing = (value: string) => {
  const key = keyFor(value)
  const name = keyParts.value[named.value]?.choices.find((c) => c.value === value)?.name ?? value
  const v = multi.value ? joined(missingParts.value[value] ?? []) : (missingValue.value[value] ?? '1').trim()
  return edit('add', key, v, `miss${value}`, { ...added(key), text: `${name} added to ${props.title}` })
}

async function addEntryToList(e: DictEntry) {
  if (!valueType.value) return
  await addToList(props.at, valueType.value, e.offsets)
  const added = w.items.at(-1)
  if (added && !added.label) await w.patch(added.id, { label: `${props.title}[${e.text}]`.slice(0, 64) })
}
</script>

<template>
  <section ref="root" class="dict" :class="{ boxed: closable }" aria-labelledby="ud-title">
    <header class="toolbar">
      <h4 id="ud-title" class="mono">{{ title }}</h4>
      <span v-if="view" class="muted small">
        <span class="mono">{{ view.name }}</span> · {{ view.count.toLocaleString() }}
        {{ view.count === 1 ? 'entry' : 'entries' }}, room for {{ view.capacity.toLocaleString() }}
      </span>
      <span class="push"></span>
      <Button
        v-if="closable"
        label="Close"
        size="small"
        text
        severity="secondary"
        :aria-label="`Close ${title}`"
        @click="emit('close')"
      />
    </header>
    <Message v-if="error" severity="error" closable @close="error = ''">{{ error }}</Message>

    <template v-if="view">
      <HelpNote lead="Click a value to change it; Enter writes it.">
        Adding or removing rewrites the dictionary the way the game's own code would, with the game paused for the
        moment it takes. Entries after a removed one move up, so address list entries made from them point one place
        off. Some games keep several copies of their state (one per frame); with "Every copy" (at the top of the card)
        the others with the same keys change too, which takes a few seconds. A change or an add can be taken back with
        Undo in the message after it.
      </HelpNote>
      <div v-if="(named >= 0 && structural) || view.count > PAGE" class="row">
        <div v-if="view.count > PAGE" class="field">
          <label for="ud-q">Filter by key or value</label>
          <InputText id="ud-q" v-model="q" class="w-key" size="small" autocomplete="off" spellcheck="false" />
        </div>
        <label v-if="named >= 0 && structural" class="check">
          <Checkbox v-model="showMissing" binary /> Show missing ({{ missingShown.length }})
        </label>
        <span v-if="q.trim()" class="muted small" role="status">
          {{ total.toLocaleString() }} of {{ view.count.toLocaleString() }} match
        </span>
      </div>
      <p v-if="editable && !structural" class="muted small">
        It has removed entries in it, so entries can be changed but not added or removed.
      </p>
      <p v-else-if="!editable" class="muted small">Its keys are not numbers, so it can be read and its values changed only.</p>

      <div class="table-scroll">
        <table class="ut dt">
          <thead>
            <tr>
              <th scope="col">{{ keyHeader }}</th>
              <th scope="col">{{ valueHeader }}</th>
              <th scope="col"><span class="sr-only">Actions</span></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="e in rows" :key="e.index">
              <td class="mono key">
                <template v-if="e.asset">
                  <span class="sans">{{ e.asset }}</span>
                  <span class="muted id">{{ e.text }}</span>
                </template>
                <template v-else>{{ e.text }}</template>
              </td>
              <td class="mono val">
                <form
                  v-if="editing === e.index && multi"
                  ref="form"
                  class="parts"
                  :aria-label="`Value of ${e.text}`"
                  @submit.prevent="saveParts(e)"
                  @keydown.esc.prevent="cancelEdit(true)"
                  @focusout="leaveForm"
                >
                  <DictParts v-model="partsDraft" :parts="valueParts" :id-prefix="`ud-e${e.index}`" :label="`Value of ${e.text}`" />
                  <Button type="submit" label="Save" size="small" :aria-label="`Save value of ${e.text}`" />
                </form>
                <InputText
                  v-else-if="editing === e.index"
                  v-model="draft"
                  class="mono w-val"
                  size="small"
                  v-focus-select
                  :aria-label="`Value of ${e.text}`"
                  @keydown.enter.prevent="saveEdit(e)"
                  @keydown.esc.prevent="cancelEdit(true)"
                  @blur="cancelEdit()"
                />
                <button
                  v-else-if="e.value !== null || (multi && editable)"
                  type="button"
                  :data-edit="e.index"
                  class="cell mono"
                  :aria-label="`Change value of ${e.text}: ${e.valueText}`"
                  :disabled="busy(`set${e.index}`)"
                  @click="startEdit(e)"
                >
                  {{ e.valueText }}
                </button>
                <span v-else>{{ e.valueText }}</span>
              </td>
              <td class="acts">
                <Button
                  v-if="valueType"
                  label="Add to list"
                  size="small"
                  text
                  :aria-label="`Add to list: ${e.text}`"
                  @click="addEntryToList(e)"
                />
                <Button
                  v-if="structural"
                  label="Remove"
                  size="small"
                  text
                  severity="secondary"
                  :aria-label="`Remove ${e.text}`"
                  :disabled="busy(`rm${e.index}`)"
                  @click="remove($event, e)"
                />
              </td>
            </tr>
            <template v-if="showMissing && structural">
              <tr v-for="c in missingShown" :key="`m${c.value}`" class="missing">
                <td class="mono key">{{ c.name }}</td>
                <td class="mono val">
                  <DictParts
                    v-if="multi"
                    :model-value="missingParts[c.value] ?? []"
                    :parts="valueParts"
                    :id-prefix="`ud-m${c.value}`"
                    :label="`Value for ${c.name}`"
                    @update:model-value="(v) => (missingParts[c.value] = v)"
                    @keydown.enter.prevent="addMissing(c.value)"
                  />
                  <InputText
                    v-else
                    :model-value="missingValue[c.value] ?? '1'"
                    class="mono w-val"
                    size="small"
                    :aria-label="`Value for ${c.name}`"
                    @update:model-value="(v) => (missingValue[c.value] = v ?? '')"
                    @keydown.enter.prevent="addMissing(c.value)"
                  />
                </td>
                <td class="acts">
                  <Button
                    label="Add"
                    size="small"
                    outlined
                    :aria-label="`Add ${c.name}`"
                    :disabled="busy(`miss${c.value}`)"
                    @click="addMissing(c.value)"
                  />
                </td>
              </tr>
            </template>
          </tbody>
        </table>
      </div>
      <Paginator
        v-if="total > PAGE"
        :rows="PAGE"
        :first="first"
        :total-records="total"
        :page-link-size="pageLinks"
        @page="onPage"
      />

      <form v-if="structural" class="row" @submit.prevent="addNew()">
        <div v-for="(p, i) in keyParts" :key="p.name" class="field">
          <label :for="`ud-k${i}`">{{ keyParts.length > 1 ? p.name : 'Key' }}</label>
          <InputText
            :id="`ud-k${i}`"
            v-model="newKey[i]"
            class="mono w-key"
            :list="p.choices.length ? `ud-c${i}` : undefined"
            :placeholder="p.choices.length ? 'Name or number' : p.type"
            autocomplete="off"
            spellcheck="false"
            required
          />
          <datalist v-if="p.choices.length" :id="`ud-c${i}`">
            <option v-for="c in p.choices" :key="c.value" :value="c.name" />
          </datalist>
        </div>
        <div class="field">
          <label for="ud-v">Value</label>
          <InputText v-if="!multi" id="ud-v" v-model="newValue" class="mono w-val" autocomplete="off" spellcheck="false" required />
          <DictParts v-else id="ud-v" v-model="newParts" :parts="valueParts" id-prefix="ud-nv" label="Value" />
        </div>
        <Button type="submit" label="Add entry" size="small" outlined :disabled="busy('add')" />
      </form>
    </template>
  </section>
</template>

<style scoped>
.dict {
  container: dict / inline-size;
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}
/* A box of its own under a class; in the browser it is what the path shows, so no box. */
.boxed {
  border: 1px solid var(--p-content-border-color);
  border-radius: var(--p-content-border-radius);
  padding: 0.75rem;
}
.toolbar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
h4 {
  margin: 0;
  font-size: var(--text-meta);
  font-weight: 600;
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
.parts {
  display: flex;
  flex-wrap: wrap;
  align-items: end;
  gap: 0.4rem 0.75rem;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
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
  vertical-align: middle;
}
/* An asset's name for a key that is its id; the id after it. */
.sans {
  font-family: system-ui, sans-serif;
}
.id {
  margin-inline-start: 0.5em;
}
.missing td:first-child {
  color: var(--p-text-muted-color);
}
.acts {
  white-space: nowrap;
}
.cell {
  background: none;
  border: 0;
  padding: 0.25rem 0;
  font: inherit;
  color: inherit;
  cursor: text;
  min-width: 4rem;
  text-align: left;
}
.cell:hover {
  text-decoration: underline dotted;
}
.w-val {
  width: 8rem;
}
.w-key {
  width: 14rem;
  max-width: 100%;
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}
@media (pointer: coarse) {
  .cell {
    min-height: 40px;
  }
}
/* Narrow: the key on its own line, the value and its actions under it. */
@container dict (max-width: 30rem) {
  .dt thead {
    display: none;
  }
  .dt,
  .dt tbody {
    display: block;
  }
  .dt tr {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    grid-template-areas: 'key key' 'val acts';
    align-items: center;
    padding: 0.25rem 0;
    border-bottom: 1px solid var(--p-content-border-color);
  }
  .dt td {
    padding: 0;
    border: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .dt .key {
    grid-area: key;
  }
  .dt .val {
    grid-area: val;
  }
  .dt .acts {
    grid-area: acts;
  }
}
</style>
