<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref } from 'vue'
import Button from 'openvue/button'
import Menu from 'openvue/menu'
import type { MenuItem } from 'openvue/menuitem'
import type { WatchItem } from '../api'
import { can, dissect, findPointers, findWhat, viewMemory } from '../actions'
import { isText, pointerExpr, watchSize } from '../format'
import { useGroupedDrag } from '../composables/groups'
import { useGuard } from '../composables/guard'
import { ask } from '../composables/ask'
import { coarse } from '../composables/pointer'
import { refocus } from '../composables/refocus'
import { useDaemonStore } from '../stores/daemon'
import { useWatchStore } from '../stores/watch'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import LocationDialog from './LocationDialog.vue'
import SavedLists from './SavedLists.vue'
import CtNotes from './CtNotes.vue'
import CtTable from './CtTable.vue'
import VarList from './VarList.vue'
import WatchRow from './WatchRow.vue'

const w = useWatchStore()
// The description column fits the longest description (in characters, up to a limit), so
// none is cut off; longer ones show in full in their tooltip.
const daemon = useDaemonStore()
const dialog = ref(false)
const editing = ref<WatchItem | null>(null)

function openDialog(it: WatchItem | null) {
  editing.value = it
  dialog.value = true
}

const listLost = computed(() => {
  const n = w.items.length
  return n ? `the address list (${n} ${n === 1 ? 'entry' : 'entries'})` : ''
})

// One menu for every entry's other actions (the row's button, or a right-click on the row).
const menu = ref<InstanceType<typeof Menu> | null>(null)
const menuFor = ref<WatchItem | null>(null)
const menuOpen = ref(false)
const card = ref<HTMLElement | null>(null)
const heading = ref<HTMLElement | null>(null)
// Every entry's actions button, in the order they show.
const moreButtons = () => [...(card.value?.querySelectorAll<HTMLElement>('tr.entry .more') ?? [])]

function openMenu(e: Event, it: WatchItem, at: HTMLElement) {
  const m = menu.value
  if (!m) return
  // The same button again closes it; another row's moves it there.
  if (menuOpen.value && menuFor.value?.id === it.id && e.type === 'click') return m.hide()
  menuFor.value = it
  m.show(e, at)
}

const { undoable } = useGuard()

// One value for every address of a group (copies of a value, or the same stat on several
// characters), each written as its own type; unresolved ones are left out.
async function setAll(name: string, entries: WatchItem[]) {
  const live = entries.filter((it) => it.address !== null)
  const n = live.length
  const v = await ask({
    title: `Set every value in ${name}`,
    label: 'Value',
    value: live[0]?.value ?? '',
    ok: n === 1 ? 'Write it' : `Write to all ${n}`,
    hint: `Written to its ${n} ${n === 1 ? 'address' : 'addresses'}, each as its own type` +
      (n < entries.length ? `; ${entries.length - n} not resolved now are left out.` : '.'),
  })
  if (v?.trim()) await w.setAll(live, v.trim())
}

// Cheat Engine toggles a freeze with Space on the selected row; here a row's fields take Space,
// so it is Alt+Enter, next to Alt+Up/Down.
function toggleFreeze(e: KeyboardEvent, it: WatchItem) {
  e.preventDefault()
  void w.patch(it.id, { frozen: !it.frozen })
}

async function remove(it: WatchItem) {
  const at = w.items.findIndex((x) => x.id === it.id)
  const pid = daemon.proc?.pid
  const shownAt = moreButtons().findIndex((b) => b.closest('tr')?.dataset.id === String(it.id))
  await w.remove(it.id)
  if (w.items.some((x) => x.id === it.id)) return
  // The next entry takes the removed one's place, else the one before, else the heading.
  await nextTick()
  const rest = moreButtons()
  refocus([rest[shownAt], rest[shownAt - 1], heading.value], '.row-menu')
  const name = it.label || pointerExpr(it.base, it.offsets)
  undoable(`Removed ${name}${it.frozen ? ', which was frozen' : ''}.`, () => w.restore(it, at, pid))
}

const menuItems = computed<MenuItem[]>(() => {
  const it = menuFor.value
  if (!it) return []
  const a = it.address
  const traceOff = !a || !watchSize(it.type) || daemon.running
  const name = it.label || pointerExpr(it.base, it.offsets)
  const items: MenuItem[] = [{ label: 'Edit address', command: () => openDialog(it) }]
  if (can.viewMemory)
    items.push(
      { label: 'View memory', disabled: !a, command: () => viewMemory(a!) },
      // A location without offsets is followed as written (a $var moves with it).
      { label: 'Dissect structure', disabled: !a, command: () => dissect(it.offsets.length ? a! : it.base) },
    )
  if (can.pointers)
    items.push({ label: 'Find pointers', disabled: !a || isText(it.type), command: () => findPointers(a!, it.type) })
  if (can.trace)
    items.push(
      { label: 'Find what writes', disabled: traceOff, command: () => void findWhat(a!, it.type, 'write') },
      { label: 'Find what accesses', disabled: traceOff, command: () => void findWhat(a!, it.type, 'access') },
    )
  // Drag and drop's touch path; on a mouse they stand in for Alt+Up/Down too.
  items.push(
    { separator: true },
    { label: 'Move up', disabled: !canMove(it, -1), command: () => move(it, -1) },
    { label: 'Move down', disabled: !canMove(it, 1), command: () => move(it, 1) },
    { label: 'Move to group…', command: () => void moveToGroup(it, name) },
    { separator: true },
    { label: 'Remove', class: 'danger', command: () => void remove(it) },
  )
  return items
})

// A group's actions in a menu of their own, so its header reads as a heading.
const groupMenu = ref<InstanceType<typeof Menu> | null>(null)
const groupFor = ref<{ name: string; items: WatchItem[] } | null>(null)
const groupOpen = ref(false)
function openGroupMenu(e: Event, sec: { name: string; items: WatchItem[] }) {
  const same = groupOpen.value && groupFor.value?.name === sec.name
  groupFor.value = sec
  if (same) groupMenu.value?.hide()
  else groupMenu.value?.show(e)
}
const groupItems = computed<MenuItem[]>(() => {
  const g = groupFor.value
  if (!g) return []
  return [
    { label: 'Set all…', disabled: !g.items.some((it) => it.address !== null), command: () => void setAll(g.name, g.items) },
    { label: 'Rename…', command: () => void renameGroup(g.name) },
    { label: 'Ungroup', command: () => setGroup(g.name, '') },
  ]
})
// Entries whose location does not lead anywhere now (a restarted game, a menu not yet open).
const lost = (items: WatchItem[]) => items.filter((it) => it.address === null).length
const LOST_TITLE = 'Their pointers or named steps lead nowhere now; they resolve by themselves once the game has them again.'

onMounted(() => w.start())
onUnmounted(() => w.stop())

const {
  sections, grouped, collapsed, shown, toggle, newGroup, setGroup, renameGroup,
  arm, start, hover, leave, end, drop, marker, nudge, move, canMove, moveToGroup,
} = useGroupedDrag(() => w.items, w.arrange)
</script>

<template>
  <section ref="card" class="card watch">
    <header class="toolbar">
      <h2 ref="heading" tabindex="-1">Address list</h2>
      <Button label="Add address" size="small" severity="secondary" @click="openDialog(null)" />
      <Button label="New group" size="small" severity="secondary" text @click="newGroup" />
      <SavedLists
        v-if="daemon.has('files')"
        kind="watch"
        :files="w.files"
        :error="w.filesError"
        :can-save="w.items.length > 0"
        save-label="Save this list as"
        load-label="Load"
        load-title="Replaces the address list; freezes are not restored"
        :replaces="listLost"
        @save="w.save"
        @load="w.loadFile"
        @remove="w.deleteFile"
        @uploaded="w.loadFiles"
      >
        <CtTable />
      </SavedLists>
    </header>
    <ErrorNote at="watch" />
    <p class="visually-hidden" aria-live="polite">{{ w.addedNote }}</p>
    <LocationDialog v-model:visible="dialog" :entry="editing" />
    <CtNotes />
    <VarList />
    <div class="table-scroll">
      <table class="wl">
        <!-- Fixed widths, so long descriptions and addresses wrap or shorten instead of pushing
             Value, Freeze and the menu out of the card. -->
        <colgroup>
          <col class="w-label" />
          <col />
          <col class="w-type" />
          <col class="w-value" />
          <col class="w-freeze" />
          <col class="w-more" />
        </colgroup>
        <thead>
          <tr>
            <th scope="col">Description</th>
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
            @dragleave="leave"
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
                <span v-if="lost(sec.items)" class="muted count" :title="LOST_TITLE">
                  {{ lost(sec.items) }} of {{ sec.items.length }} not resolved
                </span>
                <Button
                  v-if="sec.name"
                  size="small"
                  text
                  severity="secondary"
                  class="more gmore"
                  :aria-label="`Actions for group ${sec.name}`"
                  aria-haspopup="menu"
                  :aria-expanded="groupOpen && groupFor?.name === sec.name"
                  title="Set all, rename, ungroup"
                  @click="openGroupMenu($event, sec)"
                >
                  <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
                    <circle cx="3" cy="8" r="1.5" />
                    <circle cx="8" cy="8" r="1.5" />
                    <circle cx="13" cy="8" r="1.5" />
                  </svg>
                </Button>
              </div>
            </th>
          </tr>
          <template v-if="shown(sec)">
            <WatchRow
              v-for="data in sec.items"
              :key="data.id"
              :item="data"
              :menu-open="menuOpen && menuFor?.id === data.id"
              :class="marker('r:' + data.id)"
              draggable="true"
              @edit="openDialog"
              @menu="openMenu"
              @mousedown="arm"
              @dragstart="start($event, { kind: 'row', id: data.id })"
              @dragover="hover($event, 'r:' + data.id)"
              @dragleave="leave"
              @drop.prevent="drop({ section: sec.name, id: data.id })"
              @dragend="end"
              @keydown.alt.up="nudge($event, data, -1)"
              @keydown.alt.down="nudge($event, data, 1)"
              @keydown.alt.enter="toggleFreeze($event, data)"
            />
            <tr v-if="grouped && !sec.items.length">
              <td colspan="6" class="muted">
                {{ coarse ? 'Put addresses here with Move to group… in their actions menu (…).' : 'Drag addresses here.' }}
              </td>
            </tr>
          </template>
        </tbody>
        <tbody v-if="!sections.length">
          <tr>
            <td colspan="6" class="muted">No addresses yet. Use Add to list on a scan result or a pointer path, or Add address.</td>
          </tr>
        </tbody>
      </table>
    </div>
    <Menu
      ref="menu"
      :model="menuItems"
      popup
      :aria-label="menuFor ? `Actions for ${menuFor.label || pointerExpr(menuFor.base, menuFor.offsets)}` : undefined"
      class="row-menu"
      @show="menuOpen = true"
      @hide="menuOpen = false"
    />
    <Menu
      ref="groupMenu"
      :model="groupItems"
      popup
      :aria-label="groupFor ? `Actions for group ${groupFor.name}` : undefined"
      @show="groupOpen = true"
      @hide="groupOpen = false"
    />
    <HelpNote v-if="w.items.length > 1 && coarse" lead="Reorder from an entry's actions menu (…).">
      Move up and Move down move it within its group; Move to group… puts it in another group or a new one.
    </HelpNote>
    <HelpNote v-else-if="w.items.length > 1" lead="Drag rows or group headers to reorder.">
      Drag a row onto another group to move it there. Alt+Up/Down moves the entry you are in within its group,
      Alt+Enter freezes or unfreezes it, and the entry's … menu has Move up, Move down and Move to group….
    </HelpNote>
  </section>
</template>

<style scoped>
.wl {
  width: 100%;
  border-collapse: collapse;
  table-layout: fixed;
}
.w-label {
  width: 30%;
}
.w-type {
  width: 6.5rem;
}
.w-value {
  width: 8rem;
}
.w-freeze {
  width: 4.25rem;
}
.w-more {
  width: 3rem;
}
.wl th,
.wl td {
  padding: 0.4rem;
  text-align: left;
  vertical-align: middle;
  border-bottom: 1px solid var(--p-content-border-color);
}
.wl thead th {
  font-weight: 600;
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
.gmore {
  margin-left: auto;
}
/* Docked, the table scrolls inside the card: a shadow on its bottom edge says entries are
   hidden below; the cover at the end of the list scrolls in over it. */
.watch > .table-scroll {
  background:
    linear-gradient(transparent, var(--p-content-background) 60%) center bottom / 100% 2.5rem no-repeat local,
    radial-gradient(farthest-side at 50% 100%, color-mix(in srgb, var(--p-text-color) 25%, transparent), transparent)
      center bottom / 100% 0.75rem no-repeat scroll;
}
@media (pointer: coarse) {
  .toggle {
    min-height: 40px;
  }
}
.drop-before > * {
  box-shadow: inset 0 2px 0 var(--p-primary-color);
}
.drop-after > * {
  box-shadow: inset 0 -2px 0 var(--p-primary-color);
}
.watch {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
  container: watch / inline-size;
}
/* Docked (App.vue), the card is height-limited and the table scrolls inside it: the column
   names stay on top. Elsewhere the box never scrolls vertically, so this does nothing. */
.wl thead th {
  position: sticky;
  top: 0;
  z-index: 1;
  background: var(--p-content-background);
  box-shadow: inset 0 -1px 0 var(--p-content-border-color);
}
/* Narrow card: entries stack (WatchRow), so the column headers no longer line up with anything. */
/* Very narrow: the heading on a line of its own, its actions together under it. */
@container watch (max-width: 30rem) {
  .toolbar > h2 {
    flex-basis: 100%;
  }
}
@container watch (max-width: 40rem) {
  .wl,
  .wl tbody {
    display: block;
  }
  .wl thead {
    display: none;
  }
  .wl tr:not(.entry) {
    display: block;
  }
  .wl tr:not(.entry) > * {
    display: block;
  }
}
</style>
