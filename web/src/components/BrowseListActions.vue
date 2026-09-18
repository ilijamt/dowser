<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import Menu from 'openvue/menu'
import type { MenuItem } from 'openvue/menuitem'
import type { ListAction } from '../api/unity'
import { useGuard } from '../composables/guard'
import type { ListItem } from '../unityPath'

// The list editor's actions on one element: Up, Down, Duplicate and Remove as buttons, or in
// a "…" menu when the browser is narrow (as address list rows have).
const props = defineProps<{ item: ListItem; last: number; full: boolean; busy: (tag: string) => boolean }>()
const emit = defineEmits<{ edit: [action: ListAction, index: number, to: number] }>()
const { confirm } = useGuard()

const i = computed(() => props.item.index)
function remove(at: Event | HTMLElement) {
  confirm(at, `Remove [${i.value}] ${props.item.text}? Elements after it move up one place.`, 'Remove', () =>
    emit('edit', 'remove', i.value, 0),
  )
}

const menu = ref<InstanceType<typeof Menu> | null>(null)
// The "…" button: Remove asks next to it (the menu item is gone by then).
const more = ref<HTMLElement | null>(null)
function openMenu(ev: Event) {
  more.value = ev.currentTarget as HTMLElement
  menu.value?.toggle(ev)
}
const items = computed<MenuItem[]>(() => [
  { label: 'Move up', disabled: i.value === 0, command: () => emit('edit', 'move', i.value, i.value - 1) },
  { label: 'Move down', disabled: i.value === props.last, command: () => emit('edit', 'move', i.value, i.value + 1) },
  { label: 'Duplicate', disabled: props.full, command: () => emit('edit', 'add', i.value, 0) },
  { label: 'Remove…', command: () => more.value && remove(more.value) },
])
const dupTitle = computed(() =>
  props.full ? 'The list is full: the game would have to grow it' : 'Add a copy of this element at the end, then change it',
)
</script>

<template>
  <span class="inline">
    <Button
      label="Up"
      size="small"
      text
      severity="secondary"
      :aria-label="`Move [${i}] up`"
      :disabled="i === 0 || busy(`lmove${i}`)"
      @click="emit('edit', 'move', i, i - 1)"
    />
    <Button
      label="Down"
      size="small"
      text
      severity="secondary"
      :aria-label="`Move [${i}] down`"
      :disabled="i === last || busy(`lmove${i}`)"
      @click="emit('edit', 'move', i, i + 1)"
    />
    <Button
      label="Duplicate"
      size="small"
      text
      :title="dupTitle"
      :aria-label="`Duplicate [${i}] at the end`"
      :disabled="full || busy(`ladd${i}`)"
      @click="emit('edit', 'add', i, 0)"
    />
    <Button
      label="Remove"
      size="small"
      text
      severity="danger"
      :aria-label="`Remove [${i}]`"
      :disabled="busy(`lremove${i}`)"
      @click="remove($event)"
    />
  </span>
  <Button
    size="small"
    text
    severity="secondary"
    class="more"
    :aria-label="`Actions for [${i}]`"
    aria-haspopup="menu"
    @click="openMenu($event)"
  >
    <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
      <circle cx="3" cy="8" r="1.5" />
      <circle cx="8" cy="8" r="1.5" />
      <circle cx="13" cy="8" r="1.5" />
    </svg>
  </Button>
  <Menu ref="menu" :model="items" popup :aria-label="`Actions for [${i}]`" />
</template>

<style scoped>
/* Wide: the actions as buttons; narrow (the browser's container): in the "…" menu. */
.more {
  display: none;
}
@container browse (max-width: 34rem) {
  .inline {
    display: none;
  }
  .more {
    display: inline-flex;
  }
}
</style>
