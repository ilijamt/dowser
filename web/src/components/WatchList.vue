<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import ToggleSwitch from 'openvue/toggleswitch'
import { TYPE_LABELS, isInt, isText, pointerExpr, showValue, wireValue } from '../format'
import LocationDialog from './LocationDialog.vue'
import SavedLists from './SavedLists.vue'
import VarList from './VarList.vue'
import { usePointerStore } from '../stores/pointers'
import { useScanStore } from '../stores/scan'
import { useTraceStore, watchSize } from '../stores/trace'
import { useViewerStore } from '../stores/viewer'
import { useWatchStore } from '../stores/watch'
import type { WatchItem } from '../api'

const w = useWatchStore()
const pointers = usePointerStore()
const scan = useScanStore()
const viewer = useViewerStore()
const trace = useTraceStore()

function viewMemory(it: WatchItem) {
  if (!it.address) return
  viewer.go(it.address)
  document.getElementById('memory-viewer')?.scrollIntoView({ behavior: 'smooth' })
}
// Text being edited, keyed by id; keeps the 500 ms refresh from overwriting it.
const values = ref<Record<number, string>>({})
const labels = ref<Record<number, string>>({})
const dialog = ref(false)
const saveName = ref('')
const editing = ref<WatchItem | null>(null)

function openDialog(it: WatchItem | null) {
  editing.value = it
  dialog.value = true
}

onMounted(() => w.start())
onUnmounted(() => w.stop())

function findPointers(it: WatchItem) {
  if (!it.address) return
  pointers.target(it.address, it.type)
  document.getElementById('pointer-scan')?.scrollIntoView({ behavior: 'smooth' })
}

async function commitValue(it: WatchItem) {
  const v = values.value[it.id]
  delete values.value[it.id]
  if (v === undefined || v === '') return
  await w.patch(it.id, { value: wireValue(v, it.type, scan.hex && isInt(it.type)) })
}

async function commitLabel(it: WatchItem) {
  const l = labels.value[it.id]
  delete labels.value[it.id]
  if (l !== undefined && l !== it.label) await w.patch(it.id, { label: l })
}

// Groups are a name on each entry; a section per group, in the order they first appear.
// Groups made with "New group" live here until an entry is moved into them.
const pending = ref<string[]>([])
const COLLAPSED_KEY = 'dowser.collapsedGroups'
const collapsed = ref(new Set<string>(JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? '[]') as string[]))

interface Section {
  name: string
  items: WatchItem[]
}
const sections = computed<Section[]>(() => {
  const map = new Map<string, WatchItem[]>()
  for (const it of w.items) {
    const list = map.get(it.group)
    if (list) list.push(it)
    else map.set(it.group, [it])
  }
  for (const g of pending.value) if (!map.has(g)) map.set(g, [])
  // Ungrouped entries need a section to be dropped into once groups exist.
  if (map.size && !map.has('') && [...map.keys()].some(Boolean)) map.set('', [])
  return [...map].map(([name, items]) => ({ name, items }))
})
const grouped = computed(() => sections.value.some((s) => s.name))
const shown = (s: Section) => !grouped.value || !collapsed.value.has(s.name)

function toggle(name: string) {
  const c = new Set(collapsed.value)
  if (!c.delete(name)) c.add(name)
  collapsed.value = c
  localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...c]))
}

function askName(title: string, current = ''): string | null {
  const n = window.prompt(title, current)?.trim()
  if (!n) return null
  if (n.length > 32) {
    window.alert('Group names are at most 32 characters.')
    return null
  }
  return n
}

function newGroup() {
  const n = askName('Name of the new group')
  if (n && !sections.value.some((s) => s.name === n)) pending.value = [...pending.value, n]
}

function setGroup(from: string, to: string) {
  pending.value = pending.value.filter((g) => g !== from)
  if (to && !w.items.some((it) => it.group === from)) pending.value = [...pending.value, to]
  void w.arrange(w.items.map((it) => (it.group === from ? { ...it, group: to } : it)))
}

function renameGroup(name: string) {
  const n = askName('Rename the group', name)
  if (n && n !== name) setGroup(name, n)
}

// Dragging: a whole row, or a group by its header. Not from inside a field or button,
// so text in the inputs can still be selected.
type Drag = { kind: 'row'; id: number } | { kind: 'group'; name: string }
const drag = ref<Drag | null>(null)
const over = ref<{ key: string; after: boolean } | null>(null)

function arm(e: MouseEvent) {
  const t = e.target as HTMLElement
  ;(e.currentTarget as HTMLElement).draggable = !t.closest('input, textarea, select, button, a, [role="switch"]')
}

function start(e: DragEvent, d: Drag) {
  drag.value = d
  if (e.dataTransfer) {
    e.dataTransfer.effectAllowed = 'move'
    e.dataTransfer.setData('text/plain', d.kind === 'row' ? String(d.id) : d.name)
  }
}

function hover(e: DragEvent, key: string) {
  if (!drag.value) return
  e.preventDefault()
  const r = (e.currentTarget as HTMLElement).getBoundingClientRect()
  over.value = { key, after: e.clientY > r.top + r.height / 2 }
}

function end() {
  drag.value = null
  over.value = null
}

const marker = (key: string) =>
  over.value?.key === key ? (over.value.after ? 'drop-after' : 'drop-before') : undefined

function drop(target: { section: string; id?: number }) {
  const d = drag.value
  const after = over.value?.after ?? false
  end()
  if (!d) return
  const secs = sections.value.map((s) => ({ name: s.name, items: [...s.items] }))
  if (d.kind === 'row') {
    const from = secs.find((s) => s.items.some((it) => it.id === d.id))
    if (!from || d.id === target.id) return
    const i = from.items.findIndex((it) => it.id === d.id)
    const [moved] = from.items.splice(i, 1)
    const to = secs.find((s) => s.name === target.section)
    if (!to) return
    const at = target.id === undefined ? 0 : to.items.findIndex((it) => it.id === target.id) + (after ? 1 : 0)
    to.items.splice(at, 0, { ...moved, group: to.name })
    pending.value = pending.value.filter((g) => g !== to.name)
  } else {
    if (d.name === target.section) return
    const i = secs.findIndex((s) => s.name === d.name)
    const [moved] = secs.splice(i, 1)
    const j = secs.findIndex((s) => s.name === target.section)
    secs.splice(j + (j >= i ? 1 : 0), 0, moved)
  }
  void w.arrange(secs.flatMap((s) => s.items))
}

// Keyboard: Alt+Up/Down moves the focused entry within its group.
function nudge(e: KeyboardEvent, it: WatchItem, by: number) {
  e.preventDefault()
  const list = [...w.items]
  const i = list.findIndex((x) => x.id === it.id)
  let j = i + by
  while (list[j] && list[j].group !== it.group) j += by
  if (!list[j]) return
  list.splice(i, 1)
  list.splice(j, 0, it)
  void w.arrange(list)
}
</script>

<template>
  <section class="card watch">
    <header class="toolbar">
      <h2>Address list</h2>
      <Button label="Add address" size="small" severity="secondary" @click="openDialog(null)" />
      <Button label="New group" size="small" severity="secondary" text @click="newGroup" />
    </header>
    <div class="files">
      <form v-if="w.items.length" class="row" @submit.prevent="w.save(saveName)">
        <div class="field">
          <label for="wl-save">Save this list as</label>
          <InputText id="wl-save" v-model="saveName" size="small" autocomplete="off" spellcheck="false" placeholder="name" />
        </div>
        <Button type="submit" label="Save" size="small" severity="secondary" :disabled="!saveName.trim()" />
      </form>
      <SavedLists
        v-if="scan.status?.process && !w.filesError"
        kind="watch"
        :files="w.files"
        :game="scan.status.process.name"
        load-label="Load"
        load-title="Replaces the address list; freezes are not restored"
        @load="w.loadFile"
        @remove="w.deleteFile"
        @uploaded="w.loadFiles"
      />
      <small v-if="w.filesError && scan.status?.process" class="muted">Saving is unavailable: {{ w.filesError }}</small>
    </div>
    <LocationDialog v-model:visible="dialog" :entry="editing" />
    <VarList />
    <table class="wl">
      <thead>
        <tr>
          <th scope="col">Label</th>
          <th scope="col">Address</th>
          <th scope="col">Type</th>
          <th scope="col">Value</th>
          <th scope="col">Freeze</th>
          <th scope="col"><span class="visually-hidden">Actions</span></th>
        </tr>
      </thead>
      <tbody v-for="sec in sections" :key="'g:' + sec.name">
        <tr
          v-if="grouped"
          class="group"
          :class="marker('g:' + sec.name)"
          :draggable="!!sec.name"
          @mousedown="sec.name && arm($event)"
          @dragstart="start($event, { kind: 'group', name: sec.name })"
          @dragover="hover($event, 'g:' + sec.name)"
          @dragleave="over = null"
          @drop.prevent="drop({ section: sec.name })"
          @dragend="end"
        >
          <th colspan="6" scope="rowgroup">
            <div class="ghead">
              <button type="button" class="toggle" :aria-expanded="!collapsed.has(sec.name)" @click="toggle(sec.name)">
                <span aria-hidden="true">{{ collapsed.has(sec.name) ? '▸' : '▾' }}</span>
                {{ sec.name || 'No group' }}
                <span class="muted count">{{ sec.items.length }}</span>
              </button>
              <template v-if="sec.name">
                <Button label="Rename" size="small" text severity="secondary" @click="renameGroup(sec.name)" />
                <Button
                  label="Ungroup"
                  size="small"
                  text
                  severity="secondary"
                  title="Move its addresses out of the group"
                  @click="setGroup(sec.name, '')"
                />
              </template>
            </div>
          </th>
        </tr>
        <template v-if="shown(sec)">
          <tr
            v-for="data in sec.items"
            :key="data.id"
            class="entry"
            :class="marker('r:' + data.id)"
            draggable="true"
            @mousedown="arm"
            @dragstart="start($event, { kind: 'row', id: data.id })"
            @dragover="hover($event, 'r:' + data.id)"
            @dragleave="over = null"
            @drop.prevent="drop({ section: sec.name, id: data.id })"
            @dragend="end"
            @keydown.alt.up="nudge($event, data, -1)"
            @keydown.alt.down="nudge($event, data, 1)"
          >
            <td>
              <InputText
                :model-value="labels[data.id] ?? data.label"
                size="small"
                :aria-label="`Label for ${data.address}`"
                @update:model-value="labels[data.id] = $event ?? ''"
                @change="commitLabel(data)"
              />
            </td>
            <td>
              <button
                type="button"
                class="loc"
                :title="'Edit the address' + (data.offsets.length ? ' and pointer offsets' : '')"
                @click="openDialog(data)"
              >
                <span class="mono">{{ pointerExpr(data.base, data.offsets) }}</span>
              </button>
              <div v-if="data.offsets.length || !data.base.startsWith('0x')" class="mono muted small">
                {{ data.address ? `→ ${data.address}` : '→ ? (not resolved)' }}
              </div>
            </td>
            <td>{{ TYPE_LABELS[data.type] }}</td>
            <td>
              <InputText
                class="mono"
                size="small"
                :model-value="values[data.id] ?? showValue(data.value, data.type, scan.hex && isInt(data.type))"
                :aria-label="`Value of ${data.address}`"
                @update:model-value="values[data.id] = $event ?? ''"
                @change="commitValue(data)"
                @blur="delete values[data.id]"
              />
            </td>
            <td>
              <ToggleSwitch
                :model-value="data.frozen"
                :aria-label="`Freeze ${data.address}`"
                @update:model-value="w.patch(data.id, { frozen: $event })"
              />
            </td>
            <td>
              <div class="actions">
                <Button
                  label="View memory"
                  size="small"
                  text
                  :disabled="!data.address"
                  title="Show the bytes at this address in the memory viewer"
                  @click="viewMemory(data)"
                />
                <Button
                  label="Find pointers"
                  size="small"
                  text
                  :disabled="!data.address || isText(data.type)"
                  title="Fill in the pointer scan with this address"
                  @click="findPointers(data)"
                />
                <Button
                  label="Find what writes"
                  size="small"
                  text
                  :disabled="!data.address || !watchSize(data.type) || scan.running"
                  title="Watch this address for a few seconds and list the instructions that write it"
                  @click="trace.start(data.address!, watchSize(data.type)!, 'write')"
                />
                <Button
                  label="Find what accesses"
                  size="small"
                  text
                  :disabled="!data.address || !watchSize(data.type) || scan.running"
                  title="List the instructions that read or write this address (filter to reads afterwards)"
                  @click="trace.start(data.address!, watchSize(data.type)!, 'access')"
                />
                <Button label="Remove" size="small" severity="danger" text @click="w.remove(data.id)" />
              </div>
            </td>
          </tr>
          <tr v-if="grouped && !sec.items.length">
            <td colspan="6" class="muted">Drag addresses here.</td>
          </tr>
        </template>
      </tbody>
      <tbody v-if="!sections.length">
        <tr>
          <td colspan="6" class="muted">Empty. Add addresses from the scan results, a pointer scan, or with Add address.</td>
        </tr>
      </tbody>
    </table>
    <small v-if="w.items.length > 1" class="muted">
      Drag a row, or a group by its header, to move it. Alt+Up/Down moves the entry you are in.
    </small>
  </section>
</template>

<style scoped>
.wl {
  width: 100%;
  border-collapse: collapse;
}
.wl th,
.wl td {
  padding: 0.4rem 0.5rem;
  text-align: left;
  vertical-align: middle;
  border-bottom: 1px solid var(--p-content-border-color);
}
.wl thead th {
  font-weight: 600;
}
.entry {
  cursor: grab;
}
.entry:hover {
  background: var(--p-content-hover-background);
}
.group th {
  background: var(--p-content-hover-background);
  font-weight: 600;
}
.group[draggable='true'] {
  cursor: grab;
}
.ghead {
  display: flex;
  align-items: center;
  gap: 0.25rem;
}
.toggle {
  border: 0;
  padding: 0.2rem 0.3rem;
  background: none;
  color: inherit;
  font: inherit;
  cursor: pointer;
  display: inline-flex;
  gap: 0.4rem;
  align-items: center;
}
.count {
  font-weight: 400;
}
.drop-before > * {
  box-shadow: inset 0 2px 0 var(--p-primary-color);
}
.drop-after > * {
  box-shadow: inset 0 -2px 0 var(--p-primary-color);
}
.loc {
  border: 0;
  padding: 0;
  background: none;
  color: inherit;
  font: inherit;
  cursor: pointer;
  text-align: left;
  text-decoration: underline dotted var(--p-text-muted-color);
  text-underline-offset: 3px;
}
.small {
  font-size: 0.8rem;
}
.files {
  display: flex;
  flex-wrap: wrap;
  gap: 1.5rem;
  align-items: end;
}
.row {
  display: flex;
  gap: 0.5rem;
  align-items: end;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: 0.85rem;
  color: var(--p-text-muted-color);
}
.actions {
  display: flex;
  gap: 0.25rem;
}
.watch {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
</style>
