<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import { api, errorText, type DictAction, type DictEntry, type DictView } from '../api'
import { addToList } from '../actions'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { usePoll } from '../poll'
import { useWatchStore } from '../stores/watch'
import HelpNote from './HelpNote.vue'
import { backTo, vFocusSelect } from '../composables/focus'

// A .NET Dictionary held in the field at `at`: its entries by key, edited in place. Keys
// an enum names but the dictionary lacks are listed as missing, each with Add.
const props = defineProps<{ at: string; title: string }>()
const emit = defineEmits<{ close: [] }>()
const w = useWatchStore()
const { confirm } = useGuard()
const { busy, run } = usePending()

const view = ref<DictView | null>(null)
const error = ref('')
const copies = ref(true)
const showMissing = ref(false)
// The value being typed, by entry index; the poll leaves that row alone.
const editing = ref<number | null>(null)
const draft = ref('')
const newKey = ref<string[]>([])
const newValue = ref('1')
const missingValue = ref<Record<string, string>>({})

async function load() {
  try {
    view.value = await api.unityDict(props.at)
    error.value = ''
  } catch (e) {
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
    void poll.start()
  },
  { immediate: true },
)
onBeforeUnmount(() => poll.stop())

const keyParts = computed(() => view.value?.key.parts ?? [])
const valueType = computed(() => (view.value?.value.parts.length === 1 ? view.value.value.parts[0].type : null))
const editable = computed(() => keyParts.value.length > 0)
const structural = computed(() => editable.value && view.value?.free === 0)

// The part an enum names (the first with choices); other parts of a missing key are 0.
const named = computed(() => keyParts.value.findIndex((p) => p.choices.length > 0))
const missing = computed(() => {
  const v = view.value
  const i = named.value
  if (!v || i < 0) return []
  const zero = (k: string[]) => k.every((x, j) => j === i || x === '0')
  const have = new Set(v.entries.filter((e) => zero(e.key)).map((e) => e.key[i]))
  return keyParts.value[i].choices.filter((c) => !have.has(c.value))
})
const keyFor = (choice: string) => keyParts.value.map((_, j) => (j === named.value ? choice : '0'))

async function edit(action: DictAction, key: string[], value: string | null, tag: unknown) {
  await run(tag, async () => {
    try {
      await api.editUnityDict(props.at, action, key, value, copies.value)
      error.value = ''
    } catch (e) {
      error.value = errorText(e)
    }
    await load()
  })
}

function startEdit(e: DictEntry) {
  editing.value = e.index
  draft.value = e.value ?? ''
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
  await edit('set', e.key, v, `set${e.index}`)
  backTo(root.value, e.index)
}

function remove(ev: Event, e: DictEntry) {
  confirm(ev, `Remove ${e.text} from the dictionary? Entries after it move up one place.`, 'Remove', () =>
    edit('remove', e.key, null, `rm${e.index}`),
  )
}

async function addNew() {
  await edit('add', newKey.value.map((k) => k ?? ''), newValue.value.trim(), 'add')
}

const addMissing = (value: string) =>
  edit('add', keyFor(value), (missingValue.value[value] ?? '1').trim(), `miss${value}`)

async function addEntryToList(e: DictEntry) {
  if (!valueType.value) return
  await addToList(props.at, valueType.value, e.offsets)
  const added = w.items.at(-1)
  if (added && !added.label) await w.patch(added.id, { label: `${props.title}[${e.text}]`.slice(0, 64) })
}
</script>

<template>
  <section ref="root" class="dict" aria-labelledby="ud-title">
    <header class="toolbar">
      <h4 id="ud-title" class="mono">{{ title }}</h4>
      <span v-if="view" class="mono muted small">{{ view.name }} · {{ view.count }} of {{ view.capacity }}</span>
      <span class="push"></span>
      <Button label="Close" size="small" text severity="secondary" :aria-label="`Close ${title}`" @click="emit('close')" />
    </header>
    <Message v-if="error" severity="error" closable @close="error = ''">{{ error }}</Message>

    <template v-if="view">
      <HelpNote lead="Click a value to change it; Enter writes it.">
        Adding or removing rewrites the dictionary the way the game's own code would, with the game paused for the
        moment it takes. Entries after a removed one move up, so address list entries made from them point one place
        off. Some games keep several copies of their state (one per frame); "Every copy" finds the others with the same
        keys and changes them too, which takes a few seconds.
      </HelpNote>
      <div class="row">
        <label class="check"><Checkbox v-model="copies" binary /> Every copy in memory</label>
        <label v-if="named >= 0 && structural" class="check">
          <Checkbox v-model="showMissing" binary /> Show missing ({{ missing.length }})
        </label>
      </div>
      <p v-if="editable && !structural" class="muted small">
        It has removed entries in it, so entries can be changed but not added or removed.
      </p>
      <p v-else-if="!editable" class="muted small">Its keys are not numbers, so it can be read and its values changed only.</p>

      <div class="table-scroll">
        <table class="ut">
          <thead>
            <tr>
              <th scope="col">Key</th>
              <th scope="col">Value</th>
              <th scope="col"><span class="sr-only">Actions</span></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="e in view.entries" :key="e.index">
              <td class="mono">{{ e.text }}</td>
              <td class="mono val">
                <InputText
                  v-if="editing === e.index"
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
                  v-else-if="e.value !== null"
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
                  severity="danger"
                  :aria-label="`Remove ${e.text}`"
                  :disabled="busy(`rm${e.index}`)"
                  @click="remove($event, e)"
                />
              </td>
            </tr>
            <template v-if="showMissing && structural">
              <tr v-for="c in missing" :key="`m${c.value}`" class="missing">
                <td class="mono">{{ c.name }}</td>
                <td class="mono val">
                  <InputText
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
          <InputText id="ud-v" v-model="newValue" class="mono w-val" autocomplete="off" spellcheck="false" required />
        </div>
        <Button type="submit" label="Add entry" size="small" outlined :disabled="busy('add')" />
      </form>
    </template>
  </section>
</template>

<style scoped>
.dict {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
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
</style>
