<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import Button from 'openvue/button'
import type { WatchItem } from '../api'
import { useGroupedDrag } from '../composables/groups'
import { useDaemonStore } from '../stores/daemon'
import { useWatchStore } from '../stores/watch'
import LocationDialog from './LocationDialog.vue'
import SavedLists from './SavedLists.vue'
import VarList from './VarList.vue'
import WatchRow from './WatchRow.vue'

const w = useWatchStore()
const daemon = useDaemonStore()
const dialog = ref(false)
const editing = ref<WatchItem | null>(null)

function openDialog(it: WatchItem | null) {
  editing.value = it
  dialog.value = true
}

onMounted(() => w.start())
onUnmounted(() => w.stop())

const {
  sections, grouped, collapsed, shown, toggle, newGroup, setGroup, renameGroup,
  arm, start, hover, leave, end, drop, marker, nudge,
} = useGroupedDrag(() => w.items, w.arrange)
</script>

<template>
  <section class="card watch">
    <header class="toolbar">
      <h2>Address list</h2>
      <Button label="Add address" size="small" severity="secondary" @click="openDialog(null)" />
      <Button label="New group" size="small" severity="secondary" text @click="newGroup" />
    </header>
    <div v-if="daemon.has('files')" class="files">
      <SavedLists
        kind="watch"
        :files="w.files"
        :error="w.filesError"
        :can-save="w.items.length > 0"
        save-label="Save this list as"
        load-label="Load"
        load-title="Replaces the address list; freezes are not restored"
        @save="w.save"
        @load="w.loadFile"
        @remove="w.deleteFile"
        @uploaded="w.loadFiles"
      />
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
          <WatchRow
            v-for="data in sec.items"
            :key="data.id"
            :item="data"
            :class="marker('r:' + data.id)"
            draggable="true"
            @edit="openDialog"
            @mousedown="arm"
            @dragstart="start($event, { kind: 'row', id: data.id })"
            @dragover="hover($event, 'r:' + data.id)"
            @dragleave="leave"
            @drop.prevent="drop({ section: sec.name, id: data.id })"
            @dragend="end"
            @keydown.alt.up="nudge($event, data, -1)"
            @keydown.alt.down="nudge($event, data, 1)"
          />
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
.files {
  display: flex;
  flex-wrap: wrap;
  gap: 1.5rem;
  align-items: end;
}
.watch {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
</style>
