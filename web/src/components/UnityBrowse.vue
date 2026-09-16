<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import {
  api,
  errorText,
  type BrowseElement,
  type BrowseField,
  type BrowseView,
  type DictChoice,
  type GameAsset,
  type ListAction,
  type UnityOwner,
} from '../api'
import { addToList, can, findWhat, viewMemory } from '../actions'
import { watchSize } from '../format'
import { ask } from '../composables/ask'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { usePoll } from '../poll'
import { useWatchStore } from '../stores/watch'
import HelpNote from './HelpNote.vue'
import UnityAssetPicker from './UnityAssetPicker.vue'
import UnityDict from './UnityDict.vue'
import { backTo, vFocusSelect } from '../composables/focus'

// Walks the game's objects by name from a static field. The path it builds is what the
// address list stores, so entries made here are found by name again after an update.
const props = defineProps<{ start: string }>()
const emit = defineEmits<{ close: [] }>()
const w = useWatchStore()
const { busy, run } = usePending()
const { confirm } = useGuard()

const path = ref(props.start)
const draft = ref(props.start)
const view = ref<BrowseView | null>(null)
const error = ref('')
// Find owners: from an object upwards. `trail` is the way back down from the object
// whose owners are listed to the one browsed, so a static owner completes the path.
const owners = ref<{ object: string; trail: string; items: UnityOwner[] } | null>(null)

async function load() {
  if (!path.value) return
  try {
    view.value = await api.unityBrowse(path.value)
    error.value = ''
  } catch (e) {
    view.value = null
    error.value = errorText(e)
  }
}

const poll = usePoll(load, 1000, { visibleOnly: true })
function go(p: string) {
  path.value = p.trim()
  draft.value = path.value
  owners.value = null
  void poll.start()
}
watch(
  () => props.start,
  (s) => go(s),
  { immediate: true },
)
onBeforeUnmount(() => poll.stop())

/** The path's prefixes, root first, for the breadcrumbs. */
const crumbs = computed(() => {
  const p = path.value
  const root = p.startsWith('$') ? /^\$[A-Za-z_]\w*/.exec(p) : /^.*?::[^.[]+/.exec(p)
  if (!root) return [{ label: p, path: p }]
  const out = [{ label: root[0], path: root[0] }]
  let i = root[0].length
  while (i < p.length) {
    const end = p[i] === '[' ? p.indexOf(']', i) + 1 || p.length : nextStep(p, i + 1)
    out.push({ label: p.slice(i, end), path: p.slice(0, end) })
    i = end
  }
  return out
})
function nextStep(p: string, from: number) {
  const m = /[.[]/.exec(p.slice(from))
  return m ? from + m.index : p.length
}

const into = (step: string) => go(path.value + step)
// The Path field suggests the steps from here: the fields and elements shown.
const suggestions = computed(() => {
  const v = view.value
  if (!v) return []
  return [
    ...v.fields.map((f) => `${path.value}.${f.name}`),
    ...v.elements.map((e) => `${path.value}[${e.index}]`),
  ]
})
/** The choices' names, for the typed value's suggestions. */
const choiceNames = (c: DictChoice[]) => c.map((x) => x.name)
const fieldStep = (f: BrowseField) => `.${f.name}`
const title = computed(() => crumbs.value.at(-1)?.label.replace(/^\./, '') ?? path.value)

async function addPath(p: string, type: NonNullable<BrowseField['valueType']>, label: string) {
  await addToList(p, type)
  const added = w.items.at(-1)
  if (added && !added.label) await w.patch(added.id, { label: label.slice(0, 64) })
}

async function saveVar() {
  const name = await ask({
    title: 'Save the path as a variable',
    label: 'Variable name',
    value: title.value.replace(/[^A-Za-z0-9_]/g, '_').replace(/^[^A-Za-z_]/, '_').slice(0, 32).toLowerCase(),
    ok: 'Save',
    hint: `$name then stands for ${path.value}; address list entries can continue it, like $name.field. A letter or _, then letters, digits or _.`,
    pattern: '[A-Za-z_][A-Za-z0-9_]{0,31}',
  })
  if (name) await run('var', () => w.setVar(name, path.value, []))
}

// Editing: a number or enum in place (Enter writes, Esc cancels), an asset through the
// picker, a list's elements. "Every copy" also writes the copies a game keeps of the object
// (one per frame, say), which otherwise overwrite the change.
const copies = ref(true)
// How many objects "Every copy" writes, found on demand (a scan of memory): after moving to
// another place or an edit, while the box is ticked.
const copyCount = ref<number | null>(null)
let countFor = ''
async function countCopies() {
  const p = path.value
  if (!copies.value || !p || countFor === p) return
  countFor = p
  copyCount.value = null
  try {
    const r = await api.unityCopies(p)
    if (path.value === p) copyCount.value = r.count
  } catch {
    if (path.value === p) copyCount.value = null
  }
}
watch([path, copies], () => void countCopies())
function recount() {
  countFor = ''
  void countCopies()
}
const editing = ref<string | null>(null)
const draftValue = ref('')
const editError = ref('')
const editNote = ref('')

async function write(p: string, value: string, tag: string) {
  await run(tag, async () => {
    try {
      const r = await api.setUnityPath(p, value, copies.value)
      editNote.value = r.changed > 1 ? `Written in ${r.changed} copies.` : ''
      editError.value = ''
      if (w.recording) {
        const name = w.recording
        try {
          await w.record(p, value)
          editNote.value = `${editNote.value} Added to preset ${name}.`.trim()
        } catch (e) {
          editError.value = `Written, but not added to preset ${name}: ${errorText(e)}`
        }
      }
    } catch (e) {
      editError.value = errorText(e)
    }
    await load()
    recount()
  })
}
function startEdit(key: string, value: string | null) {
  editing.value = key
  draftValue.value = value ?? ''
}
const root = ref<HTMLElement | null>(null)
function endEdit(key: string) {
  editing.value = null
  backTo(root.value, key)
}
async function saveEdit(key: string, p: string, old: string | null) {
  const v = draftValue.value.trim()
  endEdit(key)
  if (!v || v === old) return
  await write(p, v, `w${key}`)
  // The cell was disabled while writing, which took the focus away.
  backTo(root.value, key)
}
const listId = (key: string) => `ub-c-${key.replace(/\W/g, '_')}`

const picker = ref<BrowseField | null>(null)
const pickerOpen = ref(false)
function openPicker(f: BrowseField) {
  picker.value = f
  pickerOpen.value = true
}
async function pickAsset(a: GameAsset) {
  const f = picker.value
  if (f?.asset) await write(path.value + fieldStep(f) + f.asset.steps, a.id, `a${f.name}`)
}

async function listEdit(action: ListAction, index: number, to = 0) {
  await run(`l${action}${index}`, async () => {
    try {
      const r = await api.editUnityList(path.value, action, index, to, copies.value)
      editNote.value = r.changed > 1 ? `Changed in ${r.changed} copies.` : ''
      editError.value = ''
    } catch (e) {
      editError.value = errorText(e)
    }
    await load()
    recount()
  })
}
function removeElement(ev: Event, e: BrowseElement) {
  confirm(ev, `Remove [${e.index}] ${e.text}? Elements after it move up one place.`, 'Remove', () =>
    listEdit('remove', e.index),
  )
}
const full = computed(() => !!view.value && view.value.capacity !== null && view.value.length === view.value.capacity)

const ownersError = ref('')
async function findOwners(object: string, trail: string) {
  ownersError.value = ''
  await run('owners', async () => {
    try {
      owners.value = { object, trail, items: await api.unityOwners(object) }
    } catch (e) {
      ownersError.value = errorText(e)
    }
  })
}
/** A List's backing array is reached as `list._items[i]`; the path says `list[i]`. */
function stepUp(o: UnityOwner, trail: string) {
  const list = o.class.startsWith('System.Collections.Generic.List`1') && o.step === '._items'
  return (list ? '' : o.step) + trail
}
function ownerText(o: UnityOwner) {
  if (o.kind === 'static') return o.path ?? `${o.class}${o.step.replace('.', '::')}`
  return `${o.class.split('.').at(-1)} ${o.object}${o.step}`
}
</script>

<template>
  <section ref="root" class="br" aria-labelledby="ub-title">
    <header class="toolbar">
      <h3 id="ub-title">Browse</h3>
      <span class="push"></span>
      <span v-if="w.recording" class="rec small" role="status">Recording edits to {{ w.recording }}</span>
      <Button v-if="w.recording" label="Stop recording" size="small" text @click="w.recording = null" />
      <Button label="Close" size="small" text severity="secondary" aria-label="Close the browser" @click="emit('close')" />
    </header>
    <HelpNote lead="Click into fields, lists and dictionaries; the path builds itself.">
      Address list entries and variables made here store the path by name, so they find the value again after the game
      restarts or updates (offsets and addresses may change, names rarely do). A path starts at a static field
      (<span class="mono">Class::field</span>) or a variable holding one, then <span class="mono">.field</span>,
      <span class="mono">[index]</span> or <span class="mono">[Key]</span> steps.
    </HelpNote>
    <form class="row" @submit.prevent="go(draft)">
      <div class="field grow">
        <label for="ub-path">Path</label>
        <InputText
          id="ub-path"
          v-model="draft"
          class="mono"
          autocomplete="off"
          spellcheck="false"
          placeholder="Class::field.field[0]"
          list="ub-steps"
        />
        <datalist id="ub-steps">
          <option v-for="s in suggestions" :key="s" :value="s" />
        </datalist>
      </div>
      <Button type="submit" label="Go" size="small" />
    </form>
    <nav v-if="crumbs.length > 1" aria-label="Path" class="crumbs mono small">
      <template v-for="(c, i) in crumbs" :key="c.path">
        <button v-if="i < crumbs.length - 1" type="button" class="link" @click="go(c.path)">{{ c.label }}</button>
        <span v-else aria-current="location">{{ c.label }}</span>
      </template>
    </nav>
    <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>

    <template v-if="view">
      <p class="small">
        <span class="mono">{{ view.type }}</span>
        <template v-if="view.class && view.class !== view.type"> · <span class="mono">{{ view.class }}</span></template>
        <template v-if="view.length !== null"> · {{ view.length.toLocaleString() }} {{ view.kind === 'dictionary' ? 'entries' : 'elements' }}</template>
        · <span class="mono muted">{{ view.object ?? view.address }}</span>
        <template v-if="view.kind === 'null'"> · <span class="muted">null</span></template>
      </p>
      <div class="row">
        <template v-if="view.kind === 'value' && view.valueType">
          <InputText
            v-if="editing === ''"
            v-model="draftValue"
            class="mono w-val"
            size="small"
            v-focus-select
            :list="view.choices.length ? listId('') : undefined"
            :aria-label="`New value of ${title}`"
            @keydown.enter.prevent="saveEdit('', path, view.value)"
            @keydown.esc.prevent="endEdit('')"
            @blur="editing = null"
          />
          <button
            v-else
            type="button"
            data-edit=""
            class="cell mono val"
            :aria-label="`Change ${title}: ${view.value ?? '?'}`"
            :disabled="busy('w')"
            @click="startEdit('', view.value)"
          >
            {{ view.value ?? '?' }}
          </button>
          <datalist v-if="view.choices.length" :id="listId('')">
            <option v-for="c in choiceNames(view.choices)" :key="c" :value="c" />
          </datalist>
          <Button label="Add to list" size="small" outlined :aria-label="`Add to list: ${path}`" @click="addPath(path, view.valueType, path)" />
          <Button
            v-if="can.trace && watchSize(view.valueType)"
            label="Find what writes"
            size="small"
            text
            @click="findWhat(view.address, view.valueType, 'write')"
          />
        </template>
        <Button v-if="view.kind !== 'value'" label="Save as variable" size="small" text :disabled="busy('var')" @click="saveVar()" />
        <Button v-if="can.viewMemory" label="View memory" size="small" text @click="viewMemory(view.object ?? view.address)" />
        <label v-if="view.kind !== 'null' && view.kind !== 'dictionary'" class="check">
          <Checkbox v-model="copies" binary /> Every copy
          <span v-if="copies" class="muted small">
            <template v-if="copyCount === null">(counting…)</template>
            <template v-else-if="copyCount > 1">({{ copyCount }} found)</template>
            <template v-else>(none found)</template>
          </span>
        </label>
        <Button
          v-if="view.object"
          label="Find owners"
          size="small"
          text
          title="What else points at this object: walk up from it to a static field"
          :disabled="busy('owners')"
          @click="findOwners(view.object, '')"
        />
      </div>
      <Message v-if="editError" severity="error" closable @close="editError = ''">{{ editError }}</Message>
      <p v-else-if="editNote" class="muted small" role="status">{{ editNote }}</p>

      <div v-if="view.fields.length" class="table-scroll">
        <table class="ut">
          <thead>
            <tr><th scope="col">Offset</th><th scope="col">Name</th><th scope="col">Type</th><th scope="col">Value</th><th scope="col"><span class="sr-only">Actions</span></th></tr>
          </thead>
          <tbody>
            <tr v-for="f in view.fields" :key="f.name">
              <td class="mono muted">{{ f.offset }}</td>
              <td class="mono">
                <button v-if="f.open" type="button" class="link" @click="into(fieldStep(f))">{{ f.name }}</button>
                <template v-else>{{ f.name }}</template>
              </td>
              <td class="mono muted">{{ f.type }}</td>
              <td class="mono">
                <template v-if="f.asset">
                  <span :title="f.asset.id ?? ''">
                    <template v-if="f.asset.title">
                      <span class="sans">{{ f.asset.title }}</span> <span class="muted">{{ f.asset.name }}</span>
                    </template>
                    <template v-else>{{ f.asset.name ?? (f.asset.id === '0' ? 'none' : f.asset.id) }}</template>
                  </span>
                  <Button
                    v-if="f.asset.id !== null"
                    label="Change"
                    size="small"
                    text
                    :aria-label="`Change ${f.name}: ${f.asset.name ?? f.asset.id}`"
                    :disabled="busy(`a${f.name}`)"
                    @click="openPicker(f)"
                  />
                </template>
                <template v-else-if="f.value !== null && f.valueType">
                  <InputText
                    v-if="editing === f.name"
                    v-model="draftValue"
                    class="mono w-val"
                    size="small"
                    v-focus-select
                    :list="f.choices.length ? listId(f.name) : undefined"
                    :aria-label="`New value of ${f.name}`"
                    @keydown.enter.prevent="saveEdit(f.name, path + fieldStep(f), f.value)"
                    @keydown.esc.prevent="endEdit(f.name)"
                    @blur="editing = null"
                  />
                  <button
                    v-else
                    type="button"
                    :data-edit="f.name"
                    class="cell mono"
                    :aria-label="`Change ${f.name}: ${f.value}`"
                    :disabled="busy(`w${f.name}`)"
                    @click="startEdit(f.name, f.value)"
                  >
                    {{ f.value }}
                  </button>
                  <datalist v-if="f.choices.length" :id="listId(f.name)">
                    <option v-for="c in choiceNames(f.choices)" :key="c" :value="c" />
                  </datalist>
                </template>
                <template v-else>{{ f.points ?? '' }}</template>
              </td>
              <td class="acts">
                <Button
                  v-if="f.valueType"
                  label="Add to list"
                  size="small"
                  text
                  :aria-label="`Add to list: ${f.name}`"
                  @click="addPath(path + fieldStep(f), f.valueType, `${title}.${f.name}`)"
                />
              </td>
            </tr>
          </tbody>
        </table>
      </div>

      <div v-if="view.elements.length" class="table-scroll">
        <table class="ut">
          <tbody>
            <tr v-for="e in view.elements" :key="e.index">
              <td class="mono muted">[{{ e.index }}]</td>
              <td class="mono">
                <button v-if="e.open" type="button" class="link" @click="into(`[${e.index}]`)">{{ e.text }}</button>
                <template v-else>{{ e.text }}</template>
              </td>
              <td v-if="view.kind === 'list'" class="acts">
                <Button
                  label="Up"
                  size="small"
                  text
                  severity="secondary"
                  :aria-label="`Move [${e.index}] up`"
                  :disabled="e.index === 0 || busy(`lmove${e.index}`)"
                  @click="listEdit('move', e.index, e.index - 1)"
                />
                <Button
                  label="Down"
                  size="small"
                  text
                  severity="secondary"
                  :aria-label="`Move [${e.index}] down`"
                  :disabled="e.index === (view.length ?? view.elements.length) - 1 || busy(`lmove${e.index}`)"
                  @click="listEdit('move', e.index, e.index + 1)"
                />
                <Button
                  label="Copy"
                  size="small"
                  text
                  :title="full ? 'The list is full: the game would have to grow it' : 'Add a copy of this element at the end, then change it'"
                  :aria-label="`Add a copy of [${e.index}] at the end`"
                  :disabled="full || busy(`ladd${e.index}`)"
                  @click="listEdit('add', e.index)"
                />
                <Button
                  label="Remove"
                  size="small"
                  text
                  severity="danger"
                  :aria-label="`Remove [${e.index}]`"
                  :disabled="busy(`lremove${e.index}`)"
                  @click="removeElement($event, e)"
                />
              </td>
            </tr>
          </tbody>
        </table>
        <p v-if="view.kind === 'list' && view.capacity !== null" class="muted small">
          {{ view.length }} of {{ view.capacity }} places used. To add one, copy an element like it and change the copy.
        </p>
        <p v-if="view.length !== null && view.length > view.elements.length" class="muted small">
          The first {{ view.elements.length }}; type <span class="mono">[n]</span> in the path for others.
        </p>
      </div>

      <UnityAssetPicker
        v-if="picker?.asset"
        v-model:open="pickerOpen"
        :kind="picker.asset.kind"
        :field="picker.name"
        :current="picker.asset.id"
        :current-name="picker.asset.title ?? picker.asset.name"
        @pick="pickAsset"
      />

      <UnityDict v-if="view.kind === 'dictionary'" :at="path" :title="title" @close="go(crumbs.at(-2)?.path ?? path)" />
    </template>

    <Message v-if="ownersError" severity="error" closable @close="ownersError = ''">{{ ownersError }}</Message>
    <section v-if="owners" class="owners" aria-labelledby="ub-owners">
      <header class="toolbar">
        <h4 id="ub-owners">Owners of <span class="mono">{{ owners.object }}</span></h4>
        <span v-if="owners.trail" class="mono muted small">then {{ owners.trail }}</span>
        <span class="push"></span>
        <Button label="Close" size="small" text severity="secondary" aria-label="Close the owners" @click="owners = null" />
      </header>
      <p v-if="!owners.items.length" class="muted small">
        Nothing the game's classes describe points at it: it may be held only by native code or the stack.
      </p>
      <table v-else class="ut">
        <tbody>
          <tr v-for="(o, i) in owners.items" :key="i">
            <td class="muted small">{{ o.kind === 'static' ? 'static field' : o.kind === 'field' ? 'field' : 'element' }}</td>
            <td class="mono">{{ ownerText(o) }}</td>
            <td class="acts">
              <Button
                v-if="o.kind === 'static' && o.path"
                label="Use this path"
                size="small"
                outlined
                @click="go(o.path + owners.trail)"
              />
              <Button
                v-else-if="o.object"
                label="Owners of this"
                size="small"
                text
                :disabled="busy('owners')"
                @click="findOwners(o.object, stepUp(o, owners.trail))"
              />
            </td>
          </tr>
        </tbody>
      </table>
    </section>
  </section>
</template>

<style scoped>
/* An asset's name in the game's own text, in a monospace cell. */
.sans {
  font-family: system-ui, sans-serif;
}
.br,
.owners {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}
.rec {
  color: var(--p-primary-color);
}
.br {
  border-top: 1px solid var(--p-content-border-color);
  padding-top: 0.75rem;
}
.owners {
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
h3,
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
.grow {
  flex: 1 1 20rem;
}
.crumbs {
  display: flex;
  flex-wrap: wrap;
  overflow-wrap: anywhere;
}
.val {
  align-self: center;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  align-self: center;
}
.cell {
  background: none;
  border: 0;
  padding: 0.25rem 0;
  font: inherit;
  color: inherit;
  cursor: text;
  min-width: 3rem;
  text-align: left;
}
.cell:hover {
  text-decoration: underline dotted;
}
.w-val {
  width: 9rem;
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
  vertical-align: top;
}
.acts {
  white-space: nowrap;
}
.link {
  background: none;
  border: 0;
  padding: 0;
  font: inherit;
  color: var(--p-primary-color);
  cursor: pointer;
  text-align: left;
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}
@media (pointer: coarse) {
  .link {
    min-height: 40px;
  }
}
</style>
