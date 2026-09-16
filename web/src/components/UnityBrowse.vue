<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Menu from 'openvue/menu'
import type { MenuItem } from 'openvue/menuitem'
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
import { everyCopy } from '../composables/copies'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { usePoll } from '../poll'
import { useWatchStore } from '../stores/watch'
import HelpNote from './HelpNote.vue'
import UnityAssetPicker from './UnityAssetPicker.vue'
import UnityDict from './UnityDict.vue'
import { backTo, vFocusSelect } from '../composables/focus'

// Walks the game's objects by name from a static field, an asset or an object. The path it builds is what the
// address list stores, so entries made here are found by name again after an update.
// The Unity card's body: always there, empty until a path is typed or opened.
const props = defineProps<{ start: string }>()
const w = useWatchStore()
const { busy, run } = usePending()
const { confirm, undoable } = useGuard()

const path = ref(props.start)
const draft = ref(props.start)
const view = ref<BrowseView | null>(null)
const error = ref('')
// Find owners: from an object upwards. `trail` is the way back down from the object
// whose owners are listed to the one browsed, so a static owner completes the path.
const owners = ref<{ object: string; trail: string; items: UnityOwner[] } | null>(null)

async function load() {
  const p = path.value
  if (!p) return
  try {
    const v = await api.unityBrowse(p)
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

// A path that stopped resolving (the object went away) is retried every 5 s, not every second.
// A dictionary shown polls itself (a page at a time), so its path is not browsed again.
const poll = usePoll(load, () => (error.value ? 5000 : 1000), {
  visibleOnly: true,
  enabled: () => !(view.value?.kind === 'dictionary' && view.value.path === path.value),
})
// Narrow, the breadcrumbs stand in for the Path field until Edit path opens it.
const editPath = ref(false)
function go(p: string) {
  path.value = p.trim()
  draft.value = path.value
  owners.value = null
  editPath.value = false
  void poll.start()
  void toEnd()
}
defineExpose({ go })
/** The end of a long path is the part that matters: the field shows it. */
async function toEnd() {
  await nextTick()
  const el = document.getElementById('ub-path') as HTMLInputElement | null
  if (el && document.activeElement !== el) el.scrollLeft = el.scrollWidth
}
async function openPath() {
  editPath.value = true
  await nextTick()
  document.getElementById('ub-path')?.focus()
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
  const root = p.startsWith('$')
    ? /^\$[A-Za-z_]\w*/.exec(p)
    : p.startsWith('@')
      ? /^@[^.[]+/.exec(p)
      : /^.*?::[^.[]+/.exec(p)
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

// Fields in memory order by default, as the memory viewer and Cheat Engine's dissector show
// them; by name on request. A collection's `[i]` rows keep their order.
const order = ref<'offset' | 'name'>('offset')
const offsetOf = (f: BrowseField) => (/^0x[0-9a-f]+$/i.test(f.offset) ? BigInt(f.offset) : null)
const fields = computed(() => {
  const fs = view.value?.fields ?? []
  if (fs.some((f) => f.name.startsWith('['))) return fs
  const by =
    order.value === 'name'
      ? (a: BrowseField, b: BrowseField) => a.name.localeCompare(b.name)
      : (a: BrowseField, b: BrowseField) => {
          const x = offsetOf(a)
          const y = offsetOf(b)
          // Engine members without an offset (a component's collections) after the fields.
          return x === null ? (y === null ? 0 : 1) : y === null ? -1 : x < y ? -1 : x > y ? 1 : 0
        }
  return [...fs].sort(by)
})
const sorted = computed(() => !(view.value?.fields ?? []).some((f) => f.name.startsWith('[')))
// The Path field suggests the steps from here: the fields and elements shown.
const suggestions = computed(() => {
  const v = view.value
  if (!v) return []
  return [
    ...v.fields.map((f) => `${path.value}${fieldStep(f)}`),
    ...v.elements.map((e) => `${path.value}[${e.index}]`),
  ]
})
/** The choices' names, for the typed value's suggestions. */
const choiceNames = (c: DictChoice[]) => c.map((x) => x.name)
// A collection's elements shown as fields are named `[i]`, an index step.
const fieldStep = (f: BrowseField) => (f.name.startsWith('[') ? f.name : `.${f.name}`)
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
/** A runtime class as C# names it: no namespace, no generic arity (`List\`1` is `List`). */
const shortClass = (c: string) => (c.split('.').at(-1) ?? c).replace(/`\d+$/, '')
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
    const r = await api.unityCopies(p)
    if (path.value === p) copyCount.value = r.count
  } catch {
    if (path.value === p) copyCount.value = null
  }
}
watch([() => view.value?.path, everyCopy], () => void countCopies())
/** What Enter writes to, said while a value is being typed. */
const reach = computed(() => (everyCopy.value && copyCount.value && copyCount.value > 1 ? `Enter writes ${copyCount.value} copies` : ''))
function recount() {
  countFor = ''
  void countCopies()
}
const editing = ref<string | null>(null)
const draftValue = ref('')
const editError = ref('')
const editNote = ref('')

/** Writes `value` at `p`, then offers Undo. `label` names it in the message; `shown` turns a
 * value as written into one as shown (a fixed-point number's raw integer). */
async function write(p: string, value: string, tag: string, label: string, shown = (x: string) => x) {
  const copies = everyCopy.value
  await run(tag, async () => {
    try {
      const r = await api.setUnityPath(p, value, copies)
      editNote.value = ''
      editError.value = ''
      const old = r.previous
      if (old !== undefined && old !== value) {
        const n = r.changed > 1 ? ` in ${r.changed} copies` : ''
        undoable(`${label} set to ${shown(value)}${n} (was ${shown(old)}).`, async () => {
          try {
            await api.setUnityPath(p, old, copies)
            editError.value = ''
          } catch (e) {
            editError.value = `Not put back: ${errorText(e)}`
          }
          await load()
          recount()
        })
      }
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
async function saveEdit(key: string, p: string, old: string | null, label: string, f?: Pick<BrowseField, 'fixed' | 'boolean'>) {
  const v = draftValue.value.trim()
  endEdit(key)
  if (!v || v === old) return
  const fixed = f?.fixed
  if (f?.boolean) {
    // The engine keeps it as an integer: 0 false, 1 true.
    const b = { false: '0', '0': '0', true: '1', '1': '1' }[v.toLowerCase()]
    if (!b) {
      editError.value = `${label}: type false or true`
      return
    }
    if ((b === '1') === (old === 'true')) return
    await write(p + f.boolean, b, `w${key}`, label, (raw) => (raw === '0' ? 'false' : 'true'))
  } else if (fixed) {
    // The engine stores the value times 2^bits; written as that integer.
    const n = Number(v)
    if (!Number.isFinite(n)) {
      editError.value = `${label}: ${v} is not a number`
      return
    }
    const scale = 2 ** fixed.bits
    const shown = (raw: string) => String(Number(raw) / scale)
    await write(p + fixed.steps, String(Math.round(n * scale)), `w${key}`, label, shown)
  } else {
    await write(p, v, `w${key}`, label)
  }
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
  if (!f?.asset) return
  const names = new Map([[a.id, a.title ?? a.name]])
  if (f.asset.id) names.set(f.asset.id, f.asset.title ?? f.asset.name ?? f.asset.id)
  await write(path.value + fieldStep(f) + f.asset.steps, a.id, `a${f.name}`, f.name, (id) => names.get(id) ?? id)
}

async function listEdit(action: ListAction, index: number, to = 0) {
  const copies = everyCopy.value
  const p = path.value
  const length = view.value?.length ?? 0
  await run(`l${action}${index}`, async () => {
    try {
      const r = await api.editUnityList(p, action, index, to, copies)
      // Moves and duplicates say it in their Undo toast; a removal has none.
      editNote.value = action === 'remove' && r.changed > 1 ? `Removed in ${r.changed} copies.` : ''
      editError.value = ''
      // A move goes back the other way; a duplicate (put at the end) is removed again.
      const back: [string, ListAction, number, number] | null =
        action === 'move'
          ? [`[${index}] moved to [${to}]`, 'move', to, index]
          : action === 'add'
            ? [`[${index}] duplicated as [${length}]`, 'remove', length, 0]
            : null
      if (back) {
        const n = r.changed > 1 ? ` in ${r.changed} copies` : ''
        undoable(`${back[0]}${n}.`, async () => {
          try {
            await api.editUnityList(p, back[1], back[2], back[3], copies)
            editError.value = ''
          } catch (e) {
            editError.value = `Not put back: ${errorText(e)}`
          }
          await load()
          recount()
        })
      }
    } catch (e) {
      editError.value = errorText(e)
    }
    await load()
    recount()
  })
}
/** A list element the list editor acts on: its index and what it shows. */
type ListItem = Pick<BrowseElement, 'index' | 'text'>
/** An engine's list shows its elements as `[i]` field rows (numbers and assets edit in
 * place); the list editor acts on those too. */
function fieldItem(f: BrowseField): ListItem | null {
  if (view.value?.kind !== 'list') return null
  const m = /^\[(\d+)\]$/.exec(f.name)
  if (!m) return null
  return { index: Number(m[1]), text: f.asset?.title ?? f.asset?.name ?? f.value ?? f.points ?? '' }
}
function removeElement(ev: Event | HTMLElement, e: ListItem) {
  confirm(ev, `Remove [${e.index}] ${e.text}? Elements after it move up one place.`, 'Remove', () =>
    listEdit('remove', e.index),
  )
}
const full = computed(() => !!view.value && view.value.capacity !== null && view.value.length === view.value.capacity)
const last = computed(() => (view.value?.length ?? view.value?.elements.length ?? 0) - 1)

// Narrow: an element's actions sit in one menu (its "…" button), as address list rows do.
const menu = ref<InstanceType<typeof Menu> | null>(null)
const menuFor = ref<ListItem | null>(null)
// The "…" button that opened it: Remove asks next to it (the menu item is gone by then).
let menuButton: HTMLElement | null = null
function openMenu(ev: Event, e: ListItem) {
  menuFor.value = e
  menuButton = ev.currentTarget as HTMLElement
  menu.value?.toggle(ev)
}
const menuItems = computed<MenuItem[]>(() => {
  const e = menuFor.value
  if (!e) return []
  return [
    { label: 'Move up', disabled: e.index === 0, command: () => listEdit('move', e.index, e.index - 1) },
    { label: 'Move down', disabled: e.index === last.value, command: () => listEdit('move', e.index, e.index + 1) },
    { label: 'Duplicate', disabled: full.value, command: () => listEdit('add', e.index) },
    { label: 'Remove…', command: () => menuButton && removeElement(menuButton, e) },
  ]
})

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
    </header>
    <HelpNote lead="Click into fields, lists and dictionaries; the path builds itself.">
      Address list entries and variables made here store the path by name, so they find the value again after the game
      restarts or updates (offsets and addresses may change, names rarely do). A path starts at a static field
      (<span class="mono">Class::field</span>), an asset by id or name (<span class="mono">@Sword</span>), an object
      (<span class="mono">@0x…</span>, for this session only) or a variable holding one, then
      <span class="mono">.field</span>, <span class="mono">[index]</span> or <span class="mono">[Key]</span> steps.
    </HelpNote>
    <form class="row pathform" :class="{ folds: crumbs.length > 1 && !editPath }" @submit.prevent="go(draft)">
      <div class="field grow">
        <label for="ub-path">Path</label>
        <InputText
          id="ub-path"
          v-model="draft"
          class="mono"
          autocomplete="off"
          spellcheck="false"
          placeholder="Class::field.field[0] or @asset.field"
          list="ub-steps"
        />
        <datalist id="ub-steps">
          <option v-for="s in suggestions" :key="s" :value="s" />
        </datalist>
      </div>
      <Button type="submit" label="Go" size="small" />
    </form>
    <div v-if="crumbs.length > 1" class="where">
      <nav aria-label="Path" class="crumbs mono">
        <template v-for="(c, i) in crumbs" :key="c.path">
          <button v-if="i < crumbs.length - 1" type="button" class="link" @click="go(c.path)">{{ c.label }}</button>
          <span v-else aria-current="location" class="here">{{ c.label }}</span>
        </template>
      </nav>
      <Button v-if="!editPath" label="Edit path" size="small" text class="edit-path" @click="openPath()" />
    </div>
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
          <span v-if="editing === ''" class="editor">
            <InputText
              v-model="draftValue"
              class="mono w-val"
              size="small"
              v-focus-select
              :list="view.choices.length ? listId('') : undefined"
              :aria-label="`New value of ${title}`"
              @keydown.enter.prevent="saveEdit('', path, view.value, title)"
              @keydown.esc.prevent="endEdit('')"
              @blur="editing = null"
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
            @click="startEdit('', view.value)"
          >
            {{ view.value ?? '?' }}
          </button>
          <datalist v-if="view.choices.length" :id="listId('')">
            <option v-for="c in choiceNames(view.choices)" :key="c" :value="c" />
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
          :disabled="busy('owners')"
          @click="findOwners(view.object, '')"
        />
      </div>
      <Message v-if="editError" severity="error" closable @close="editError = ''">{{ editError }}</Message>
      <p v-else-if="editNote" class="muted small" role="status">{{ editNote }}</p>

      <div v-if="view.fields.length" class="table-scroll">
        <table class="ut ft">
          <!-- Fixed widths, so a long name or type shortens instead of pushing the value and
               the actions out of the card (the full type in its tooltip). -->
          <colgroup>
            <col class="w-off" />
            <col class="w-nm" />
            <col class="w-ty" />
            <col />
            <col class="w-acts" />
          </colgroup>
          <thead>
            <tr>
              <th v-for="c in ['offset', 'name'] as const" :key="c" scope="col" :aria-sort="sorted && order === c ? 'ascending' : undefined">
                <button v-if="sorted" type="button" class="sort" :title="`Order by ${c}`" @click="order = c">
                  {{ c === 'offset' ? 'Offset' : 'Name' }}<span v-if="order === c" aria-hidden="true"> ▴</span>
                </button>
                <template v-else>{{ c === 'offset' ? 'Offset' : 'Name' }}</template>
              </th>
              <th scope="col">Type</th>
              <th scope="col">Value</th>
              <th scope="col"><span class="sr-only">Actions</span></th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="f in fields" :key="f.name">
              <td class="mono muted off">{{ f.offset }}</td>
              <td class="mono nm">
                <button v-if="f.open" type="button" class="link" @click="into(fieldStep(f))">{{ f.name }}</button>
                <template v-else>{{ f.name }}</template>
              </td>
              <td class="mono muted ty" :title="f.type">{{ f.type }}</td>
              <td class="mono val">
                <template v-if="f.asset">
                  <span :title="f.asset.id ?? ''">
                    <template v-if="f.asset.title">
                      <span class="sans">{{ f.asset.title }}</span>
                      <span v-if="f.asset.name !== f.asset.title" class="muted aname">{{ f.asset.name }}</span>
                    </template>
                    <template v-else>{{ f.asset.name ?? (f.asset.id === '0' ? 'none' : f.asset.id) }}</template>
                  </span>
                </template>
                <template v-else-if="f.value !== null && (f.valueType || f.fixed || f.boolean || f.choices.length)">
                  <span v-if="editing === f.name" class="editor">
                    <InputText
                      v-model="draftValue"
                      class="mono w-val"
                      size="small"
                      v-focus-select
                      :list="f.choices.length ? listId(f.name) : undefined"
                      :aria-label="`New value of ${f.name}`"
                      @keydown.enter.prevent="saveEdit(f.name, path + fieldStep(f), f.value, f.name, f)"
                      @keydown.esc.prevent="endEdit(f.name)"
                      @blur="editing = null"
                    />
                    <span v-if="reach" class="muted small reach">{{ reach }}</span>
                  </span>
                  <button
                    v-else
                    type="button"
                    :data-edit="f.name"
                    class="cell mono"
                    :aria-label="`Edit ${f.name}: ${f.value}`"
                    :disabled="busy(`w${f.name}`)"
                    @click="startEdit(f.name, f.value)"
                  >
                    {{ f.value }}
                  </button>
                  <datalist v-if="f.choices.length" :id="listId(f.name)">
                    <option v-for="c in choiceNames(f.choices)" :key="c" :value="c" />
                  </datalist>
                </template>
                <template v-else-if="f.points !== null">{{ f.points }}</template>
                <template v-else-if="f.value !== null">{{ f.value }}</template>
                <!-- A struct with no numbers or assets to sum up (a fixed buffer), or a value
                     that could not be read. -->
                <span v-else class="muted">{{ f.open ? 'struct' : '?' }}</span>
              </td>
              <td class="acts">
                <Button
                  v-if="f.asset && f.asset.id !== null"
                  label="Change"
                  size="small"
                  text
                  :aria-label="`Change ${f.name}: ${f.asset.name ?? f.asset.id}`"
                  :disabled="busy(`a${f.name}`)"
                  @click="openPicker(f)"
                />
                <template v-for="e in [fieldItem(f)]" :key="f.name">
                  <span v-if="e" class="list-inline">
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
                      :disabled="e.index === last || busy(`lmove${e.index}`)"
                      @click="listEdit('move', e.index, e.index + 1)"
                    />
                    <Button
                      label="Duplicate"
                      size="small"
                      text
                      :title="full ? 'The list is full: the game would have to grow it' : 'Add a copy of this element at the end, then change it'"
                      :aria-label="`Duplicate [${e.index}] at the end`"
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
                  </span>
                  <Button
                    v-if="e"
                    size="small"
                    text
                    severity="secondary"
                    class="more list-more"
                    :aria-label="`Actions for [${e.index}]`"
                    aria-haspopup="menu"
                    @click="openMenu($event, e)"
                  >
                    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
                      <circle cx="3" cy="8" r="1.5" />
                      <circle cx="8" cy="8" r="1.5" />
                      <circle cx="13" cy="8" r="1.5" />
                    </svg>
                  </Button>
                </template>
                <Button
                  v-if="f.valueType"
                  label="Add to list"
                  size="small"
                  text
                  :aria-label="`Add to list: ${f.name}`"
                  @click="addPath(path + fieldStep(f), f.valueType, `${title}${fieldStep(f)}`)"
                />
              </td>
            </tr>
          </tbody>
        </table>
      </div>

      <div v-if="view.elements.length" class="table-scroll">
        <table class="ut">
          <tbody>
            <tr v-for="e in view.elements" :key="e.index" class="el">
              <td class="mono muted">[{{ e.index }}]</td>
              <td class="mono sum">
                <button
                  v-if="e.open"
                  type="button"
                  class="link"
                  :title="e.text"
                  :aria-label="`Open [${e.index}]: ${e.text.split(' · ')[0]}`"
                  @click="into(`[${e.index}]`)"
                >
                  {{ e.text }}
                </button>
                <span v-else :title="e.text">{{ e.text }}</span>
              </td>
              <td v-if="view.kind === 'list'" class="acts more-cell">
                <Button
                  size="small"
                  text
                  severity="secondary"
                  class="more"
                  :aria-label="`Actions for [${e.index}]`"
                  aria-haspopup="menu"
                  @click="openMenu($event, e)"
                >
                  <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
                    <circle cx="3" cy="8" r="1.5" />
                    <circle cx="8" cy="8" r="1.5" />
                    <circle cx="13" cy="8" r="1.5" />
                  </svg>
                </Button>
              </td>
              <td v-if="view.kind === 'list'" class="acts inline">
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
                  :disabled="e.index === last || busy(`lmove${e.index}`)"
                  @click="listEdit('move', e.index, e.index + 1)"
                />
                <Button
                  label="Duplicate"
                  size="small"
                  text
                  :title="full ? 'The list is full: the game would have to grow it' : 'Add a copy of this element at the end, then change it'"
                  :aria-label="`Duplicate [${e.index}] at the end`"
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
        <p v-if="view.length !== null && view.length > view.elements.length" class="muted small">
          The first {{ view.elements.length }}; type <span class="mono">[n]</span> in the path for others.
        </p>
      </div>
      <p v-if="view.kind === 'list' && view.capacity !== null" class="muted small">
        {{ view.length }} of {{ view.capacity }} places used. To add one, duplicate an element like it and change the
        duplicate.
      </p>
      <Menu ref="menu" :model="menuItems" popup :aria-label="menuFor ? `Actions for [${menuFor.index}]` : undefined" />

      <UnityAssetPicker
        v-if="picker?.asset"
        v-model:open="pickerOpen"
        :kind="picker.asset.kind"
        :field="picker.name"
        :current="picker.asset.id"
        :current-name="picker.asset.title ?? picker.asset.name"
        :like="picker.asset.class"
        :copies="everyCopy ? copyCount : 1"
        @pick="pickAsset"
      />

      <!-- The path the view was read for, so a path typed meanwhile (not a dictionary, maybe)
           is never asked for as one. -->
      <UnityDict v-if="view.kind === 'dictionary'" :at="view.path" :title="title" />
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
/* The asset's own name after the game's title for it. */
.aname {
  margin-inline-start: 0.5em;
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
  container: browse / inline-size;
  border-top: 1px solid var(--p-content-border-color);
  padding-top: 0.75rem;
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
/* The path is where the browser is, so it reads larger than the section labels; inline
   text, so a long one wraps in reading order. */
.where {
  display: flex;
  align-items: baseline;
  gap: 0.5rem;
}
.crumbs {
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
}
.here {
  font-weight: 600;
}
.edit-path {
  display: none;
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
/* Every row's actions end at the same edge, Add to list last, so they line up; a list
   element's several buttons wrap within the column. */
.ft .acts {
  text-align: right;
  white-space: normal;
}
.ft {
  table-layout: fixed;
}
.w-off {
  width: 4.5rem;
}
.w-nm {
  width: 24%;
}
.w-ty {
  width: 20%;
}
.w-acts {
  width: 12rem;
}
.ft .nm {
  overflow-wrap: anywhere;
}
.ft .ty {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ft .val {
  overflow-wrap: anywhere;
}
.sort {
  white-space: nowrap;
  border: 0;
  padding: 0;
  background: none;
  color: inherit;
  font: inherit;
  cursor: pointer;
}
/* The index on the line of its summary, also when the summary is a tall touch target. */
.ut .el td {
  vertical-align: baseline;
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
/* Wide: an element's actions as buttons; narrow: in its "…" menu, the summary on one line. */
.more-cell,
.list-more {
  display: none;
}
@container browse (max-width: 34rem) {
  .pathform.folds {
    display: none;
  }
  .edit-path {
    display: inline-flex;
  }
  .el .inline,
  .list-inline {
    display: none;
  }
  .list-more {
    display: inline-flex;
  }
  .el .more-cell {
    display: table-cell;
    width: 1%;
  }
  .el .sum {
    max-width: 0;
    width: 100%;
  }
  .el .sum > * {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
}
/* Narrow (a phone, or the docked pane): a field on two lines, its value and Add to list on
   the second, so neither needs a sideways scroll. */
@container browse (max-width: 56rem) {
  .ft thead,
  .ft colgroup {
    display: none;
  }
  .ft,
  .ft tbody {
    display: block;
  }
  .ft tr {
    display: grid;
    grid-template-columns: max-content minmax(0, max-content) minmax(0, 1fr) auto;
    grid-template-areas: 'off nm ty ty' 'val val val acts';
    column-gap: 0.5rem;
    align-items: baseline;
    padding: 0.25rem 0;
    border-bottom: 1px solid var(--p-content-border-color);
  }
  .ft td {
    padding: 0;
    border: 0;
    min-width: 0;
    overflow-wrap: break-word;
  }
  .ft .off {
    grid-area: off;
  }
  .ft .nm {
    grid-area: nm;
  }
  .ft .nm .link {
    overflow-wrap: anywhere;
  }
  .ft .ty {
    grid-area: ty;
    text-align: right;
  }
  .ft .val {
    grid-area: val;
  }
  .ft .acts {
    grid-area: acts;
    justify-self: end;
  }
}
@media (pointer: coarse) {
  .link {
    min-height: 40px;
  }
  /* A wrapped path would read as separate lines at 40px each; still above WCAG's 24px. */
  .crumbs .link {
    min-height: 0;
    padding-block: 0.3rem;
  }
}
</style>
