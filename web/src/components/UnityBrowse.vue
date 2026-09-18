<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import { errorText } from '../api'
import { unityApi, type BrowseField, type BrowseView, type GameAsset, type ListAction } from '../api/unity'
import { can, findWhat, viewMemory } from '../actions'
import { watchSize } from '../format'
import { ask } from '../composables/ask'
import { everyCopy } from '../composables/copies'
import { vFocusSelect } from '../composables/focus'
import { useGuard } from '../composables/guard'
import { useInlineEdit } from '../composables/inlineEdit'
import { usePending } from '../composables/pending'
import { usePoll } from '../poll'
import { useToolsStore } from '../stores/tools'
import { useUnityStore, type Done } from '../stores/unity'
import { useWatchStore } from '../stores/watch'
import { addPath, crumbsOf, fieldStep, shortClass } from '../unityPath'
import BrowseElements from './BrowseElements.vue'
import BrowseFields from './BrowseFields.vue'
import BrowseOwners from './BrowseOwners.vue'
import BrowsePath from './BrowsePath.vue'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import UnityDict from './UnityDict.vue'

// Walks the game's objects by name from a static field, an asset or an object. The path it builds is what the
// address list stores, so entries made here are found by name again after an update.
// The Unity card's body: always there, empty until a path is typed or opened.
const props = defineProps<{ start: string }>()
const w = useWatchStore()
const tools = useToolsStore()
const unity = useUnityStore()
const { busy, run } = usePending()
const { undoable } = useGuard()

const path = ref(props.start)
const view = ref<BrowseView | null>(null)
// What the path shows now: it may stop resolving (the object went away), which is not an
// action's failure, so it is shown here rather than in the card's ErrorNote.
const error = ref('')
const owners = ref<InstanceType<typeof BrowseOwners> | null>(null)

async function load() {
  const p = path.value
  if (!p) return
  try {
    const v = await unityApi.browse(p)
    // A reply for a place already left would show (and poll) the wrong thing.
    if (p !== path.value) return
    view.value = v
    error.value = ''
  } catch (e) {
    if (p !== path.value) return
    view.value = null
    error.value = errorText(e)
  }
}

// A path that stopped resolving is retried every 5 s, not every second. A dictionary shown
// polls itself (a page at a time), so its path is not browsed again. Not while the Unity card
// is closed (it stays mounted).
const poll = usePoll(load, () => (error.value ? 5000 : 1000), {
  visibleOnly: true,
  active: () => tools.open.unity && !(view.value?.kind === 'dictionary' && view.value.path === path.value),
})
function go(p: string) {
  path.value = p.trim()
  owners.value?.close()
  void poll.start()
}
defineExpose({ go })
watch(
  () => props.start,
  (s) => go(s),
  { immediate: true },
)
onBeforeUnmount(() => poll.stop())

const crumbs = computed(() => crumbsOf(path.value))
const into = (step: string) => go(path.value + step)
// The Path field suggests the steps from here: the fields and elements shown.
const suggestions = computed(() => {
  const v = view.value
  if (!v) return []
  return [...v.fields.map((f) => `${path.value}${fieldStep(f)}`), ...v.elements.map((e) => `${path.value}[${e.index}]`)]
})
const title = computed(() => crumbs.value.at(-1)?.label.replace(/^\./, '') ?? path.value)
/** The last field with its indexes (`_playersMeta[0]`), to say what the copies are of. */
const subject = computed(() => {
  const c = crumbs.value
  let i = c.length - 1
  while (i > 0 && c[i].label.startsWith('[')) i--
  return c
    .slice(i)
    .map((x) => x.label)
    .join('')
    .replace(/^\./, '')
})
/** The object's own class, when it says more than the type (a subclass, say). */
const ownClass = computed(() => {
  const v = view.value
  if (!v?.class) return null
  const own = shortClass(v.class)
  return own === v.type.replace(/<.*$/, '') ? null : own
})

/** What a collection holds, as its row in the parent says it: a list items, an array
 * elements, a dictionary or set entries. */
const noun = computed(() => {
  const v = view.value
  if (!v) return ''
  const one = v.length === 1
  // An engine's component storage (`Hittable components`), indexed by entity.
  if (v.type.endsWith(' components')) return one ? 'entity' : 'entities'
  // An engine's collections (`QList<T>`, `QDictionary<K, V>`) are arrays by kind.
  if (v.kind === 'dictionary' || /Set|Dictionary/.test(v.class ?? '') || /(Set|Dictionary)<.*>$/.test(v.type))
    return one ? 'entry' : 'entries'
  if (v.kind === 'array' && !/List<.*>$/.test(v.type)) return one ? 'element' : 'elements'
  return one ? 'item' : 'items'
})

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
// picker, a list's elements. With "Every copy" (the card's header) writes also go to the
// copies a game keeps of the object; each write offers Undo afterwards.
// How many objects a write reaches, found on demand (a scan of memory): after moving to
// another place or an edit, while Every copy is on.
const copyCount = ref<number | null>(null)
let countFor = ''
async function countCopies() {
  const p = path.value
  // Not for a dictionary: its edits find their own copies, and the count is never shown.
  if (!everyCopy.value || !p || countFor === p || view.value?.path !== p || view.value.kind === 'dictionary') return
  countFor = p
  copyCount.value = null
  try {
    const r = await unityApi.copies(p)
    if (path.value === p) copyCount.value = r.count
  } catch {
    if (path.value === p) copyCount.value = null
  }
}
watch([() => view.value?.path, everyCopy], () => void countCopies())
/** What Enter writes to, said while a value is being typed. */
const reach = computed(() => (everyCopy.value && copyCount.value && copyCount.value > 1 ? `Enter writes ${copyCount.value} copies` : ''))
async function refresh() {
  await load()
  countFor = ''
  void countCopies()
}
const editNote = ref('')

/** Offers Undo for a done edit, then reads the place again. */
function offerUndo(d: Done, text: string) {
  if (d.undo) {
    const undo = d.undo
    const n = d.changed > 1 ? ` in ${d.changed} copies` : ''
    undoable(`${text}${n}.`, async () => {
      await undo()
      await refresh()
    })
  }
}

/** Writes `value` at `p`, then offers Undo. `label` names it in the message; `shown` turns a
 * value as written into one as shown (a fixed-point number's raw integer). */
async function write(p: string, value: string, tag: string, label: string, shown = (x: string) => x) {
  let ok = false
  await run(tag, async () => {
    const r = await unity.write(p, value, everyCopy.value)
    if (r) {
      ok = true
      editNote.value = ''
      if (r.previous !== undefined) offerUndo(r, `${label} set to ${shown(value)} (was ${shown(r.previous)})`)
      if (w.recording) {
        const name = w.recording
        try {
          await w.record(p, value)
          editNote.value = `Added to preset ${name}.`
        } catch (e) {
          unity.say(`Written, but not added to preset ${name}: ${errorText(e)}`, 'browse')
        }
      }
    }
    await refresh()
  })
  return ok
}

/** Writes typed text: an engine's boolean as 0 or 1, its fixed-point number as the raw
 * integer, anything else as typed. False when nothing was written (the field stays open). */
async function save(tag: string, p: string, text: string, old: string | null, label: string, f?: Pick<BrowseField, 'fixed' | 'boolean'>) {
  const v = text.trim()
  if (!v || v === old) return true
  if (f?.boolean) {
    const b = ({ false: '0', '0': '0', true: '1', '1': '1' } as Record<string, string>)[v.toLowerCase()]
    if (!b) {
      unity.say(`${label}: type false or true`, 'browse')
      return false
    }
    if ((b === '1') === (old === 'true')) return true
    return write(p + f.boolean, b, tag, label, (raw) => (raw === '0' ? 'false' : 'true'))
  }
  if (f?.fixed) {
    const n = Number(v)
    if (!Number.isFinite(n)) {
      unity.say(`${label}: ${v} is not a number`, 'browse')
      return false
    }
    const scale = 2 ** f.fixed.bits
    return write(p + f.fixed.steps, String(Math.round(n * scale)), tag, label, (raw) => String(Number(raw) / scale))
  }
  return write(p, v, tag, label)
}

async function writeAsset(f: BrowseField, a: GameAsset) {
  if (!f.asset) return
  const names = new Map([[a.id, a.title ?? a.name]])
  if (f.asset.id) names.set(f.asset.id, f.asset.title ?? f.asset.name ?? f.asset.id)
  await write(path.value + fieldStep(f) + f.asset.steps, a.id, `a${f.name}`, f.name, (id) => names.get(id) ?? id)
}

// The value a path leads to, edited in place like a field.
const root = ref<HTMLElement | null>(null)
const valueEdit = useInlineEdit<string>({
  root: () => root.value,
  commit: (_, text) => save('w', path.value, text, view.value?.value ?? null, title.value),
})

async function listEdit(action: ListAction, index: number, to: number) {
  const p = path.value
  const length = view.value?.length ?? 0
  await run(`l${action}${index}`, async () => {
    const r = await unity.editList(p, action, index, to, length, everyCopy.value)
    if (r) {
      // Moves and duplicates say it in their Undo toast; a removal has none.
      editNote.value = action === 'remove' && r.changed > 1 ? `Removed in ${r.changed} copies.` : ''
      if (action === 'move') offerUndo(r, `[${index}] moved to [${to}]`)
      else if (action === 'add') offerUndo(r, `[${index}] duplicated as [${length}]`)
    }
    await refresh()
  })
}
</script>

<template>
  <section ref="root" class="br" aria-labelledby="ub-title">
    <header class="toolbar">
      <h3 id="ub-title">Browse</h3>
      <span class="push"></span>
      <span v-if="w.recording" class="rec small" role="status">Recording edits to {{ w.recording }}</span>
      <Button v-if="w.recording" label="Stop recording" size="small" text @click="w.recording = null" />
    </header>
    <HelpNote lead="Click into fields, lists and dictionaries; the path builds itself.">
      Address list entries and variables made here store the path by name, so they find the value again after the game
      restarts or updates (offsets and addresses may change, names rarely do). A path starts at a static field
      (<span class="mono">Class::field</span>), an asset by id or name (<span class="mono">@Sword</span>), an object
      (<span class="mono">@0x…</span>, for this session only) or a variable holding one, then
      <span class="mono">.field</span>, <span class="mono">[index]</span> or <span class="mono">[Key]</span> steps.
    </HelpNote>
    <BrowsePath :path="path" :suggestions="suggestions" @go="go" />
    <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>

    <template v-if="view">
      <p class="small">
        <span class="mono">{{ view.type }}</span>
        <template v-if="ownClass"> · <span class="mono" :title="view.class ?? ''">{{ ownClass }}</span></template>
        <template v-if="view.length !== null"> · {{ view.length.toLocaleString() }} {{ noun }}</template>
        · <span class="mono muted">{{ view.object ?? view.address }}</span>
        <template v-if="view.kind === 'null'"> · <span class="muted">null</span></template>
      </p>
      <div class="row">
        <template v-if="view.kind === 'value' && view.valueType">
          <span v-if="valueEdit.editing.value === ''" class="editor">
            <InputText
              v-model="valueEdit.draft.value"
              class="mono w-val"
              size="small"
              v-focus-select
              :list="view.choices.length ? 'ub-c-' : undefined"
              :aria-label="`New value of ${title}`"
              @keydown="valueEdit.onKeydown"
              @blur="valueEdit.onBlur('')"
            />
            <span v-if="reach" class="muted small reach">{{ reach }}</span>
          </span>
          <button
            v-else
            type="button"
            data-edit=""
            class="cell mono val"
            :aria-label="`Edit ${title}: ${view.value ?? '?'}`"
            :disabled="busy('w')"
            @click="valueEdit.start('', view.value ?? '')"
          >
            {{ view.value ?? '?' }}
          </button>
          <datalist v-if="view.choices.length" id="ub-c-">
            <option v-for="c in view.choices" :key="c.name" :value="c.name" />
          </datalist>
          <Button label="Add to list" size="small" outlined :aria-label="`Add to list: ${path}`" @click="addPath(path, view.valueType, title)" />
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
        <span v-if="everyCopy && view.kind !== 'null' && view.kind !== 'dictionary'" class="muted small reach">
          <template v-if="copyCount === null">Counting copies of {{ subject }}…</template>
          <template v-else-if="copyCount > 1">Edits here reach {{ copyCount }} copies of {{ subject }}</template>
          <template v-else>No other copies of {{ subject }} found</template>
        </span>
        <Button
          v-if="view.object"
          label="Find owners"
          size="small"
          text
          title="What else points at this object: walk up from it to a static field"
          :disabled="owners?.busy()"
          @click="owners?.find(view.object)"
        />
      </div>
      <ErrorNote at="browse" />
      <p v-if="editNote" class="muted small" role="status">{{ editNote }}</p>

      <BrowseFields
        v-if="view.fields.length"
        :view="view"
        :path="path"
        :title="title"
        :reach="reach"
        :copies="everyCopy ? copyCount : 1"
        :busy="busy"
        :save="save"
        :write-asset="writeAsset"
        @into="into"
        @list="listEdit"
      />
      <BrowseElements v-if="view.elements.length" :view="view" :busy="busy" @into="into" @list="listEdit" />
      <p v-if="view.kind === 'list' && view.capacity !== null" class="muted small">
        {{ view.length }} of {{ view.capacity }} places used. To add one, duplicate an element like it and change the
        duplicate.
      </p>

      <!-- The path the view was read for, so a path typed meanwhile (not a dictionary, maybe)
           is never asked for as one. -->
      <UnityDict v-if="view.kind === 'dictionary'" :at="view.path" :title="title" />
    </template>
    <ErrorNote v-else at="browse" />

    <BrowseOwners ref="owners" @go="go" />
  </section>
</template>

<style scoped>
.br {
  container: browse / inline-size;
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
  border-top: 1px solid var(--p-content-border-color);
  padding-top: 0.75rem;
}
.rec {
  color: var(--p-primary-color);
}
/* The input with "Enter writes N copies" under it, on one line. */
.editor {
  display: inline-flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 0.15rem;
}
.reach {
  white-space: nowrap;
}
.toolbar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
h3 {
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
.val {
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
</style>
