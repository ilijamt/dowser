<script setup lang="ts">
import { ref } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import ToggleSwitch from 'openvue/toggleswitch'
import type { WatchItem } from '../api'
import { TYPE_LABELS, isInt, pointerExpr, showValue, wireValue } from '../format'
import { useScanStore } from '../stores/scan'
import { useWatchStore } from '../stores/watch'

// One address list entry. Drag and keyboard reordering are bound by the list on this row;
// its other actions live in the list's one menu, opened from the row's button or by right-click.
const props = defineProps<{ item: WatchItem; menuOpen: boolean }>()
const emit = defineEmits<{ edit: [item: WatchItem]; menu: [e: Event, item: WatchItem, at: HTMLElement] }>()

const w = useWatchStore()
const scan = useScanStore()
// Text being edited; keeps the 500 ms refresh from overwriting it.
const value = ref<string | null>(null)
const label = ref<string | null>(null)
const more = ref<{ $el: HTMLElement } | null>(null)

// Writes reach the live game, so only Enter commits (as in Cheat Engine); Esc or leaving the
// field drops the edit, and a stray keystroke followed by Tab writes nothing.
function cancelValue(e: KeyboardEvent) {
  if (value.value === null) return
  e.stopPropagation()
  value.value = null
}

async function commitValue() {
  const v = value.value
  value.value = null
  const it = props.item
  if (v === null || v === '') return
  await w.patch(it.id, { value: wireValue(v, it.type, scan.hex && isInt(it.type)) })
}

async function commitLabel() {
  const l = label.value
  label.value = null
  if (l !== null && l !== props.item.label) await w.patch(props.item.id, { label: l })
}

function openMenu(e: Event) {
  if (more.value) emit('menu', e, props.item, more.value.$el)
}

// Inputs keep the browser's own menu (paste); the rest of the row opens ours, like Cheat Engine's.
function onContext(e: MouseEvent) {
  if ((e.target as HTMLElement).closest('input, textarea')) return
  e.preventDefault()
  openMenu(e)
}
</script>

<template>
  <tr
    class="entry"
    :class="{ frozen: item.frozen, added: w.added.has(item.id) }"
    :data-id="item.id"
    @contextmenu="onContext"
  >
    <td class="c-label">
      <InputText
        class="fit label"
        :model-value="label ?? item.label"
        :title="item.label || undefined"
        size="small"
        placeholder="No description"
        :aria-label="`Description of ${item.address}`"
        @update:model-value="label = $event ?? ''"
        @change="commitLabel"
      />
    </td>
    <td class="c-loc">
      <button
        type="button"
        class="loc"
        :title="'Edit the address' + (item.offsets.length ? ' and pointer offsets' : '')"
        @click="emit('edit', item)"
      >
        <span class="mono">{{ pointerExpr(item.base, item.offsets) }}</span>
      </button>
      <div v-if="item.offsets.length || !item.base.startsWith('0x')" class="mono muted small">
        {{ item.address ? `→ ${item.address}` : '→ ? (not resolved)' }}
      </div>
    </td>
    <td class="c-type">{{ TYPE_LABELS[item.type] }}</td>
    <td class="c-value">
      <InputText
        class="mono fit value"
        size="small"
        :model-value="value ?? showValue(item.value, item.type, scan.hex && isInt(item.type))"
        :aria-label="`Value of ${item.address}`"
        title="Enter writes the value to the game; Esc or leaving the field cancels"
        enterkeyhint="done"
        @update:model-value="value = $event ?? ''"
        @keydown.enter.exact.prevent="commitValue"
        @keydown.esc="cancelValue"
        @blur="value = null"
      />
    </td>
    <td class="c-freeze">
      <ToggleSwitch
        :model-value="item.frozen"
        :aria-label="`Freeze ${item.address}`"
        :pt="{ input: { 'aria-keyshortcuts': 'Alt+Enter' } }"
        @update:model-value="w.patch(item.id, { frozen: $event })"
      />
    </td>
    <td class="c-more">
      <Button
        ref="more"
        size="small"
        text
        severity="secondary"
        class="more"
        :aria-label="`Actions for ${item.label || pointerExpr(item.base, item.offsets)}`"
        aria-haspopup="menu"
        :aria-expanded="menuOpen"
        title="More: view memory, find pointers, remove, ..."
        @click="openMenu"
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

<style scoped>
td {
  padding: 0.4rem;
  text-align: left;
  vertical-align: middle;
  border-bottom: 1px solid var(--p-content-border-color);
}
.entry {
  cursor: grab;
}
.entry:hover {
  background: var(--p-content-hover-background);
}
/* Frozen rows are written to the game ten times a second; the tint keeps that in view. */
.entry.frozen {
  background: light-dark(var(--p-blue-50), color-mix(in srgb, var(--p-blue-500) 12%, transparent));
}
.entry.frozen:hover {
  background: light-dark(color-mix(in srgb, var(--p-blue-100) 60%, var(--p-blue-50)), color-mix(in srgb, var(--p-blue-500) 18%, transparent));
}
/* Just added: a short flash, so the new entry is found at a glance. */
.entry.added {
  animation: added 2s cubic-bezier(0.16, 1, 0.3, 1);
}
@keyframes added {
  from {
    background: color-mix(in srgb, var(--p-primary-color) 22%, transparent);
  }
}
@media (prefers-reduced-motion: reduce) {
  .entry.added {
    animation: none;
    background: color-mix(in srgb, var(--p-primary-color) 14%, transparent);
  }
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
  overflow-wrap: break-word;
}
@media (pointer: coarse) {
  .loc {
    position: relative;
    min-width: 40px;
  }
  .loc::before {
    content: '';
    position: absolute;
    inset: -12px 0;
  }
}
.small {
  font-size: var(--text-meta);
}
/* Inputs give way so the list fits the docked side column. */
.fit {
  width: 100%;
}
.label {
  min-width: 4rem;
}
.value {
  min-width: 5rem;
}
.c-type {
  white-space: nowrap;
}
.c-more {
  width: 1px;
}

/* A narrow card (a phone, or a zoomed-in window): each entry takes two lines, so value,
   Freeze and the menu stay in view without scrolling sideways. Line 1: where and what;
   line 2: the things you change. */
@container watch (max-width: 30rem) {
  .entry {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr) auto auto;
    grid-template-areas:
      'loc loc type type'
      'label value freeze more';
    align-items: center;
    column-gap: 0.5rem;
    padding: 0.4rem 0.25rem;
    border-bottom: 1px solid var(--p-content-border-color);
  }
  td {
    display: block;
    padding: 0.2rem 0;
    border: 0;
  }
  .c-label {
    grid-area: label;
  }
  .c-loc {
    grid-area: loc;
  }
  .c-type {
    grid-area: type;
    justify-self: end;
  }
  .c-value {
    grid-area: value;
  }
  .c-freeze {
    grid-area: freeze;
  }
  .c-more {
    grid-area: more;
    width: auto;
  }
  .label,
  .value {
    min-width: 0;
  }
  .loc {
    overflow-wrap: anywhere;
  }
}
</style>
