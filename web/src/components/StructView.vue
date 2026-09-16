<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import Button from 'openvue/button'
import Dialog from 'openvue/dialog'
import InputNumber from 'openvue/inputnumber'
import InputText from 'openvue/inputtext'
import Menu from 'openvue/menu'
import Message from 'openvue/message'
import Select from 'openvue/select'
import type { MenuItem } from 'openvue/menuitem'
import { api, type DissectField, type FieldType, type PointerTarget, type ValueType } from '../api'
import { can, closeTool, findPointers, findWhat, viewMemory } from '../actions'
import { ask } from '../composables/ask'
import { useGuard } from '../composables/guard'
import { NUMBER_TYPES, TEXT_TYPES, TYPE_LABELS, isText, toHex, watchSize } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { LENGTHS, MAX_COLUMNS, MAX_DEPTH, nodeKey, useStructStore, type StructNode } from '../stores/structs'
import { useWatchStore } from '../stores/watch'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'

// Cheat Engine's "Dissect data/structures": memory as fields with guessed types, a user
// structure's fields where it names them, several addresses side by side.
const s = useStructStore()
const daemon = useDaemonStore()
const watchStore = useWatchStore()
const { confirm } = useGuard()

const input = ref(s.columns[0] ?? '')
watch(
  () => s.columns[0],
  (a) => (input.value = a ?? ''),
)
const compare = ref('')

onMounted(s.startPolling)
onUnmounted(s.stopPolling)

const root = computed(() => s.root)
const structOptions = computed(() => [
  { label: 'None (guess every field)', value: null },
  ...s.defs.map((d) => ({ label: `${d.name} (${d.fields.length} ${d.fields.length === 1 ? 'field' : 'fields'})`, value: d.name })),
])
const lengthOptions = LENGTHS.map((n) => ({ label: `${n} bytes`, value: n }))

type Row =
  | { kind: 'field'; id: string; node: StructNode; field: DissectField; depth: number }
  | { kind: 'note'; id: string; depth: number; text: string }

const childOf = (n: StructNode, f: DissectField) => s.nodes[nodeKey([...n.offsets, f.offset])] ?? null

function flatten(n: StructNode, depth: number, out: Row[]) {
  const key = nodeKey(n.offsets)
  if (!n.data) {
    out.push({ kind: 'note', id: `${key}#note`, depth, text: n.error || 'Reading…' })
    return
  }
  if (depth && n.data.columns.every((c) => c.address === null)) {
    out.push({ kind: 'note', id: `${key}#note`, depth, text: 'The pointer is null or cannot be read.' })
    return
  }
  for (const f of n.data.fields) {
    out.push({ kind: 'field', id: `${key}|${f.offset}`, node: n, field: f, depth })
    const c = f.type === 'pointer' ? childOf(n, f) : null
    if (c) flatten(c, depth + 1, out)
  }
}

const rows = computed(() => {
  const out: Row[] = []
  if (root.value) flatten(root.value, 0, out)
  return out
})

const typeLabel = (f: DissectField) =>
  f.type === 'pointer' ? 'Pointer' : isText(f.type) ? `${TYPE_LABELS[f.type]} (${f.size})` : TYPE_LABELS[f.type]

function targetText(t: PointerTarget) {
  const parts: string[] = []
  if (t.static) parts.push(t.static)
  if (t.object) parts.push(t.object)
  if (t.class) parts.push(`class ${t.class}`)
  if (t.string !== undefined) parts.push(JSON.stringify(t.string))
  if (!t.static && !t.object && !t.class) parts.push(t.kind)
  return parts.join(' · ')
}

const cellId = (r: Row & { kind: 'field' }, i: number) => `${nodeKey(r.node.offsets)}|${r.field.offset}|${i}`
const isOpen = (r: Row & { kind: 'field' }) => !!childOf(r.node, r.field)
const ptrSize = (n: StructNode) => n.data?.pointerSize ?? 8
// The address list type for a field: a pointer as an integer of its size.
const valueType = (n: StructNode, f: DissectField): ValueType =>
  f.type === 'pointer' ? (ptrSize(n) === 4 ? 'uint32' : 'uint64') : f.type

function go() {
  void s.go(input.value)
}

function addCompare() {
  const a = compare.value.trim()
  if (!a) return
  compare.value = ''
  void s.compareWith(a)
}

// One menu for every row, as the address list has.
const menu = ref<InstanceType<typeof Menu> | null>(null)
const menuFor = ref<(Row & { kind: 'field' }) | null>(null)
const menuOpen = ref(false)
function openMenu(e: Event, r: Row & { kind: 'field' }, at?: HTMLElement) {
  const m = menu.value
  if (!m) return
  if (menuOpen.value && menuFor.value?.id === r.id && e.type === 'click') return m.hide()
  menuFor.value = r
  m.show(e, at ?? (e.currentTarget as HTMLElement))
}

const newStructName = () =>
  ask({
    title: 'New structure',
    label: 'Structure name',
    maxlength: 32,
    hint: 'Changes to fields are kept in a structure, saved with the address list.',
    suggestions: s.defs.map((d) => d.name),
  })

async function rename(r: Row & { kind: 'field' }) {
  const name = await ask({
    title: `Name the field at ${r.field.offset}`,
    label: 'Field name',
    value: r.field.name ?? '',
    maxlength: 32,
    empty: true,
  })
  if (name !== null) await s.editField(r.node, r.field, { name }, newStructName)
}

async function useStruct(r: Row & { kind: 'field' }) {
  const name = await ask({
    title: `Structure at ${r.field.offset}`,
    label: 'Read what it points to as',
    value: r.field.struct ?? '',
    maxlength: 32,
    empty: true,
    hint: 'A structure name (a new one is created when you change its fields); empty for guesses.',
    suggestions: s.defs.map((d) => d.name),
  })
  if (name === null) return
  if (name && !s.def(name)) {
    // An empty one, so what it points to can be edited.
    try {
      await api.setStruct(name, [])
    } catch {
      // editField's own request below reports what is wrong with the name.
    }
    await s.loadDefs()
  }
  await s.editField(r.node, r.field, { type: 'pointer', struct: name || undefined }, newStructName)
}

function addToList(r: Row & { kind: 'field' }) {
  const loc = s.locationOf(r.node, r.field, 0)
  if (!loc) return
  const t = valueType(r.node, r.field)
  void watchStore.add(loc.base, t, r.field.name ?? '', loc.offsets, isText(t) ? r.field.size : undefined)
}

const menuItems = computed<MenuItem[]>(() => {
  const r = menuFor.value
  if (!r) return []
  const f = r.field
  const a = s.addressOf(r.node, f, 0)
  const at = a === null ? null : toHex(a)
  const t = valueType(r.node, f)
  const target = f.cells[0]?.target
  const traceOff = !at || !watchSize(t) || daemon.running
  const editOff = !s.editable(r.node)
  const items: MenuItem[] = []
  if (f.type === 'pointer')
    items.push({
      label: isOpen(r) ? 'Close the structure it points to' : 'Open the structure it points to',
      disabled: !isOpen(r) && (r.node.offsets.length >= MAX_DEPTH || !target),
      command: () => s.toggle(r.node, f),
    })
  items.push({ label: 'Add to list', disabled: !s.locationOf(r.node, f, 0), command: () => addToList(r) })
  items.push({ label: 'View memory', disabled: !at, command: () => viewMemory(at!) })
  if (target) items.push({ label: 'View memory it points to', command: () => viewMemory(target.address) })
  if (can.pointers) items.push({ label: 'Find pointers', disabled: !at || isText(t), command: () => findPointers(at!, t) })
  if (can.trace)
    items.push(
      { label: 'Find what writes', disabled: traceOff, command: () => void findWhat(at!, t, 'write') },
      { label: 'Find what accesses', disabled: traceOff, command: () => void findWhat(at!, t, 'access') },
    )
  items.push(
    { separator: true },
    { label: 'Set type…', disabled: editOff, command: () => openTypes(r) },
    { label: 'Rename…', disabled: editOff, command: () => void rename(r) },
  )
  if (f.type === 'pointer') items.push({ label: 'Use structure…', disabled: editOff, command: () => void useStruct(r) })
  return items
})

// Set type: the readings of the field's bytes, then every other type.
const typesFor = ref<(Row & { kind: 'field' }) | null>(null)
const typesOpen = computed({
  get: () => typesFor.value !== null,
  set: (v) => {
    if (!v) typesFor.value = null
  },
})
const textLength = ref(4)
const ALL_TYPES: FieldType[] = ['pointer', ...(NUMBER_TYPES as FieldType[]), ...(TEXT_TYPES as FieldType[])]
const typeChoices = computed(() => {
  const r = typesFor.value
  if (!r) return []
  const seen = new Map(r.field.candidates.map((c) => [c.type, c.text]))
  return ALL_TYPES.map((t) => ({
    type: t,
    label: t === 'pointer' ? 'Pointer' : TYPE_LABELS[t],
    preview: seen.get(t) ?? '',
  })).sort((a, b) => Number(!!b.preview) - Number(!!a.preview))
})

function openTypes(r: Row & { kind: 'field' }) {
  textLength.value = Math.max(1, r.field.size)
  typesFor.value = r
}

async function setType(t: FieldType) {
  const r = typesFor.value
  typesFor.value = null
  if (!r) return
  await s.editField(r.node, r.field, t !== 'pointer' && isText(t) ? { type: t, length: textLength.value } : { type: t }, newStructName)
}

function deleteStruct(e: Event) {
  const name = s.struct
  if (!name) return
  confirm(e, `Delete the structure ${name}? Its field names and types are lost.`, 'Delete', () => s.deleteDef(name))
}

// Rows move with the arrows; Enter opens a pointer; the menu key or Shift+F10 opens the menu.
function rowKey(e: KeyboardEvent, r: Row & { kind: 'field' }) {
  const tr = e.currentTarget as HTMLElement
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
    e.preventDefault()
    const next = (e.key === 'ArrowDown' ? tr.nextElementSibling : tr.previousElementSibling) as HTMLElement | null
    next?.focus()
  } else if (e.key === 'Enter' && r.field.type === 'pointer' && e.target === tr) {
    e.preventDefault()
    s.toggle(r.node, r.field)
  } else if (e.key === 'ContextMenu' || (e.key === 'F10' && e.shiftKey)) {
    e.preventDefault()
    openMenu(e, r, tr.querySelector<HTMLElement>('.more') ?? tr)
  }
}

function onContext(e: MouseEvent, r: Row & { kind: 'field' }) {
  e.preventDefault()
  openMenu(e, r, (e.currentTarget as HTMLElement).querySelector<HTMLElement>('.more') ?? undefined)
}
</script>

<template>
  <section id="structure" class="card sv">
    <header class="toolbar">
      <h2>Structure</h2>
      <Button
        label="Close"
        size="small"
        text
        severity="secondary"
        class="close"
        aria-label="Close structure"
        @click="closeTool('struct')"
      />
    </header>
    <form class="row" @submit.prevent="go">
      <InputText
        v-model="input"
        class="mono addr-input"
        size="small"
        autocomplete="off"
        spellcheck="false"
        placeholder="0x7f12ab, Game.dll+0x1A2B or $player"
        aria-label="Address of the structure"
      />
      <Button type="submit" label="Dissect" size="small" :disabled="!input.trim()" />
      <Select
        :model-value="s.struct"
        :options="structOptions"
        option-label="label"
        option-value="value"
        size="small"
        aria-label="Structure"
        title="Read the memory as one of your structures: its fields where it names them, guesses between them"
        @update:model-value="s.setStruct"
      />
      <Select
        :model-value="s.length"
        :options="lengthOptions"
        option-label="label"
        option-value="value"
        size="small"
        aria-label="Bytes shown"
        @update:model-value="s.setLength"
      />
      <Button v-if="s.struct" type="button" label="Delete structure" size="small" text severity="danger" @click="deleteStruct" />
    </form>
    <form v-if="s.columns.length" class="row" @submit.prevent="addCompare">
      <InputText
        v-model="compare"
        class="mono addr-input"
        size="small"
        autocomplete="off"
        spellcheck="false"
        placeholder="Another address of the same kind"
        aria-label="Address to compare with"
      />
      <Button
        type="submit"
        label="Compare"
        size="small"
        outlined
        :disabled="!compare.trim() || s.columns.length >= MAX_COLUMNS"
        :title="`Show another address side by side (at most ${MAX_COLUMNS}); fields that differ are tinted`"
      />
    </form>
    <ErrorNote at="struct" />
    <Message v-if="root?.error" severity="error" size="small">{{ root.error }}</Message>
    <p v-if="!s.columns.length" class="muted">
      Type an address, or use <em>Dissect</em> in the memory viewer or <em>Dissect structure</em> on an address list
      entry.
    </p>

    <div v-if="root?.data" class="table-scroll">
      <table class="st">
        <thead>
          <tr>
            <th scope="col">Offset</th>
            <th scope="col">Name</th>
            <th scope="col">Type</th>
            <th v-for="(c, i) in s.columns" :key="i" scope="col" class="col">
              <span class="mono">{{ c }}</span>
              <small class="muted mono">{{ root.data.columns[i]?.address ?? 'not resolved' }}</small>
              <Button
                v-if="s.columns.length > 1"
                label="Remove"
                size="small"
                text
                severity="secondary"
                :aria-label="`Remove ${c} from the comparison`"
                @click="s.removeColumn(i)"
              />
            </th>
            <th scope="col"><span class="visually-hidden">Actions</span></th>
          </tr>
        </thead>
        <tbody>
          <template v-for="r in rows" :key="r.id">
            <tr v-if="r.kind === 'note'" class="note">
              <td :colspan="4 + s.columns.length" class="muted" :style="{ paddingLeft: `${r.depth * 1.25 + 0.4}rem` }">
                {{ r.text }}
              </td>
            </tr>
            <tr
              v-else
              tabindex="0"
              :class="{
                differs: r.field.differs && s.columns.length > 1,
                guessed: !r.field.defined,
                nested: r.depth > 0,
              }"
              :aria-label="`${r.field.offset} ${r.field.name ?? ''} ${typeLabel(r.field)}`"
              :aria-expanded="r.field.type === 'pointer' ? isOpen(r) : undefined"
              @keydown="rowKey($event, r)"
              @contextmenu="onContext($event, r)"
            >
              <td class="off mono" :style="{ paddingLeft: `${r.depth * 1.25}rem` }">
                <Button
                  v-if="r.field.type === 'pointer'"
                  size="small"
                  text
                  class="twisty"
                  tabindex="-1"
                  :label="isOpen(r) ? '▾' : '▸'"
                  :aria-label="`${isOpen(r) ? 'Close' : 'Open'} the structure at ${r.field.offset}`"
                  :disabled="!isOpen(r) && (r.depth >= MAX_DEPTH || !r.field.cells[0]?.target)"
                  @click="s.toggle(r.node, r.field)"
                />
                <span v-else class="twisty-space" aria-hidden="true" />
                {{ r.field.offset }}
              </td>
              <td class="name">{{ r.field.name }}</td>
              <td class="type">
                {{ typeLabel(r.field) }}<span v-if="r.field.struct" class="muted"> → {{ r.field.struct }}</span>
              </td>
              <td
                v-for="(c, i) in r.field.cells"
                :key="i"
                class="val mono"
                :class="{
                  changed: s.changed.has(cellId(r, i)),
                  unread: c.text === null,
                  zero: c.text === '0' && !r.field.defined,
                }"
              >
                {{ c.text ?? '??' }}
                <small v-if="c.target" class="muted target">{{ targetText(c.target) }}</small>
              </td>
              <td class="c-more">
                <Button
                  size="small"
                  text
                  severity="secondary"
                  class="more"
                  tabindex="-1"
                  :aria-label="`Actions for the field at ${r.field.offset}`"
                  aria-haspopup="menu"
                  :aria-expanded="menuOpen && menuFor?.id === r.id"
                  title="More: add to list, view memory, set type, ..."
                  @click="openMenu($event, r)"
                >
                  <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
                    <circle cx="3" cy="8" r="1.5" />
                    <circle cx="8" cy="8" r="1.5" />
                    <circle cx="13" cy="8" r="1.5" />
                  </svg>
                </Button>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
    </div>
    <Menu
      ref="menu"
      :model="menuItems"
      popup
      :aria-label="menuFor ? `Actions for the field at ${menuFor.field.offset}` : undefined"
      @show="menuOpen = true"
      @hide="menuOpen = false"
    />
    <Dialog
      v-model:visible="typesOpen"
      modal
      :header="typesFor ? `Type of the field at ${typesFor.field.offset}` : ''"
      :draggable="false"
    >
      <div class="types">
        <label for="st-len" class="len">
          Length of bytes and text
          <InputNumber v-model="textLength" input-id="st-len" :min="1" :max="256" size="small" />
        </label>
        <Button
          v-for="(c, i) in typeChoices"
          :key="c.type"
          :autofocus="i === 0"
          text
          size="small"
          class="choice"
          :class="{ current: typesFor?.field.type === c.type }"
          :aria-current="typesFor?.field.type === c.type ? 'true' : undefined"
          @click="setType(c.type)"
        >
          <span>{{ c.label }}</span>
          <span class="mono muted">{{ c.preview }}</span>
        </Button>
      </div>
    </Dialog>
    <HelpNote v-if="root?.data" lead="Guessed types are muted; open a row's menu (…, right-click) to change one.">
      Fields your structure names are in normal text, the rest are guesses from the first address: pointers (with where
      they lead: <code>module+offset</code>, code or data, an IL2CPP object's class), floats, fixed-point numbers, text,
      and 4-byte integers. Set type… and Rename… keep the change in a structure (the first change asks for its name),
      saved with the address list. ▸ opens what a pointer leads to, {{ MAX_DEPTH }} levels deep; a field's Add to list
      then follows the same pointers from the address you typed. Compare shows the same fields at other addresses and
      tints those that differ; the actions use the first address. Arrows move between rows, Enter opens a pointer, the
      menu key or Shift+F10 opens the actions. <code>??</code> marks memory that cannot be read; changed values are
      highlighted.
    </HelpNote>
  </section>
</template>

<style scoped>
.close {
  margin-left: auto;
}
.sv {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  align-items: center;
}
.addr-input {
  width: min(20rem, 100%);
}
.st {
  border-collapse: collapse;
  font-size: var(--text-meta);
  width: 100%;
}
.st th {
  text-align: left;
  font-weight: 500;
  color: var(--p-text-muted-color);
  padding: 0.2rem 0.5rem;
  vertical-align: bottom;
}
.st th.col small {
  display: block;
}
.st td {
  padding: 0.1rem 0.5rem;
  white-space: nowrap;
}
.st tbody tr:focus-visible {
  outline: 2px solid var(--p-primary-color);
  outline-offset: -2px;
}
.st tr.guessed .type,
.st tr.guessed .name {
  color: var(--p-text-muted-color);
}
.st tr.differs {
  background: color-mix(in srgb, var(--p-primary-color) 14%, transparent);
}
.off {
  color: var(--p-text-muted-color);
}
.twisty,
.twisty-space {
  display: inline-block;
  width: 1.75rem;
  padding: 0;
}
.val .target {
  margin-left: 0.5rem;
}
.unread,
.zero {
  color: var(--p-text-muted-color);
}
.changed {
  color: var(--danger-text);
}
.types {
  display: grid;
  gap: 0.1rem;
  min-width: min(24rem, calc(100vw - 4rem));
}
.len {
  display: flex;
  gap: 0.5rem;
  align-items: center;
  margin-bottom: 0.5rem;
}
.choice {
  display: flex;
  justify-content: space-between;
  gap: 1rem;
}
.choice.current {
  font-weight: 600;
}
.choice .muted {
  overflow: hidden;
  text-overflow: ellipsis;
  max-width: 14rem;
}
</style>
