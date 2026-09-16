<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import ToggleSwitch from 'openvue/toggleswitch'
import type { WatchItem } from '../api'
import { TYPE_LABELS, isInt, pointerExpr, shortExpr, showValue, wireValue } from '../format'
import { useScanStore } from '../stores/scan'
import { useWatchStore } from '../stores/watch'

// One address list entry. Drag and keyboard reordering are bound by the list on this row;
// its other actions live in the list's one menu, opened from the row's button or by right-click.
// Description and value read as text and become a field on click, Enter or F2, as Current
// does in the results.
const props = defineProps<{ item: WatchItem; menuOpen: boolean }>()
const emit = defineEmits<{ edit: [item: WatchItem]; menu: [e: Event, item: WatchItem, at: HTMLElement] }>()

const w = useWatchStore()
const scan = useScanStore()
const row = ref<HTMLElement | null>(null)
// Text being edited (null: not editing); keeps the 500 ms refresh from overwriting it.
const value = ref<string | null>(null)
const label = ref<string | null>(null)
const more = ref<{ $el: HTMLElement } | null>(null)

/** What screen readers call the entry: its description, else its address expression. */
const name = computed(() => props.item.label || pointerExpr(props.item.base, props.item.offsets))
const unresolved = computed(() => props.item.address === null)
const shown = computed(() =>
  props.item.value === null ? '?' : showValue(props.item.value, props.item.type, scan.hex && isInt(props.item.type)),
)
const why = computed(() =>
  unresolved.value
    ? 'Not resolved: a pointer or a named step on the way is null or missing now (the game may not have made it yet). It resolves by itself once it is there.'
    : 'Unreadable: the address resolves, but its memory cannot be read now.',
)
// "Fixed (8 Bytes)" keeps its size in the select and the tooltip; the column stays narrow.
const typeLabel = computed(() => TYPE_LABELS[props.item.type].replace(' (8 Bytes)', ''))

async function open(which: 'label' | 'value') {
  if (which === 'label') label.value = props.item.label
  else value.value = shown.value
  await nextTick()
  const input = row.value?.querySelector<HTMLInputElement>(`input.${which}`)
  input?.focus()
  input?.select()
}

async function back(which: 'label' | 'value') {
  await nextTick()
  row.value?.querySelector<HTMLElement>(`button.${which}`)?.focus()
}

// Writes reach the live game, so only Enter commits (as in Cheat Engine); Esc or leaving the
// field drops the edit, and a stray keystroke followed by Tab writes nothing.
function cancelValue(e: KeyboardEvent) {
  e.stopPropagation()
  value.value = null
  void back('value')
}

async function commitValue() {
  const v = value.value
  value.value = null
  void back('value')
  const it = props.item
  if (v === null || v === '') return
  await w.patch(it.id, { value: wireValue(v, it.type, scan.hex && isInt(it.type)) })
}

// A description is dowser's own: Enter or leaving the field keeps it, Esc drops it.
async function commitLabel(refocus: boolean) {
  const l = label.value
  if (l === null) return
  label.value = null
  if (refocus) void back('label')
  if (l !== props.item.label) await w.patch(props.item.id, { label: l })
}

function cancelLabel(e: KeyboardEvent) {
  e.stopPropagation()
  label.value = null
  void back('label')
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
    ref="row"
    class="entry"
    :class="{ frozen: item.frozen, added: w.added.has(item.id), unresolved }"
    :data-id="item.id"
    @contextmenu="onContext"
  >
    <td class="c-label">
      <InputText
        v-if="label !== null"
        v-model="label"
        class="fit label"
        size="small"
        maxlength="64"
        :aria-label="`Description of ${pointerExpr(item.base, item.offsets)}`"
        enterkeyhint="done"
        @keydown.enter.exact.prevent="commitLabel(true)"
        @keydown.esc="cancelLabel"
        @blur="commitLabel(false)"
      />
      <button
        v-else
        type="button"
        class="text label"
        data-drag
        :class="{ muted: !item.label }"
        :aria-label="item.label ? `Edit description: ${item.label}` : `Add a description to ${name}`"
        title="Click, Enter or F2 to edit the description"
        @click="open('label')"
        @keydown.f2.prevent="open('label')"
      >
        {{ item.label || 'No description' }}
      </button>
    </td>
    <td class="c-loc">
      <button
        type="button"
        class="loc"
        :title="`${pointerExpr(item.base, item.offsets)}\nClick to edit the address` + (item.offsets.length ? ' and pointer offsets' : '')"
        :aria-label="`Edit the address: ${pointerExpr(item.base, item.offsets)}`"
        @click="emit('edit', item)"
      >
        <span class="mono">{{ shortExpr(item.base, item.offsets) }}</span>
      </button>
      <div v-if="item.address && (item.offsets.length || !item.base.startsWith('0x'))" class="mono muted small clip">
        → {{ item.address }}
      </div>
    </td>
    <td class="c-type" :title="TYPE_LABELS[item.type]">{{ typeLabel }}</td>
    <td class="c-value">
      <InputText
        v-if="value !== null"
        v-model="value"
        class="mono fit value"
        size="small"
        :aria-label="`Value of ${name}`"
        title="Enter writes the value to the game; Esc or leaving the field cancels"
        autocomplete="off"
        spellcheck="false"
        enterkeyhint="done"
        @keydown.enter.exact.prevent="commitValue"
        @keydown.esc="cancelValue"
        @blur="value = null"
      />
      <span v-else-if="item.value === null" class="mono gone" :title="why"
        >?<span class="visually-hidden">, {{ unresolved ? 'not resolved' : 'unreadable' }}</span></span
      >
      <button
        v-else
        type="button"
        class="text value mono"
        data-drag
        :aria-label="`Value of ${name}: ${shown}`"
        title="Click, Enter or F2 to write a new value"
        @click="open('value')"
        @keydown.f2.prevent="open('value')"
      >
        {{ shown }}
      </button>
    </td>
    <td class="c-freeze">
      <ToggleSwitch
        :model-value="item.frozen"
        :aria-label="`Freeze ${name}`"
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
        :aria-label="`Actions for ${name}`"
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
/* Not resolved now: one muted row (Cheat Engine greys its ??), the reason in the value's tooltip. */
.entry.unresolved > :not(.c-freeze, .c-more) {
  color: var(--p-text-muted-color);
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
/* Description and value read as text; the text is the control that edits it. */
.text {
  display: block;
  width: 100%;
  margin-inline: -0.375rem;
  padding: 0.125rem 0.375rem;
  border: 0;
  border-radius: var(--p-content-border-radius);
  background: none;
  color: inherit;
  font-size: inherit;
  text-align: start;
  overflow-wrap: anywhere;
  cursor: text;
}
.text:hover {
  background: var(--p-content-hover-background);
  box-shadow: inset 0 0 0 1px var(--p-content-border-color);
}
@media (pointer: coarse) {
  .text {
    min-height: 40px;
  }
}
.gone {
  cursor: help;
}
/* Fields give way so the list fits the docked side column. */
.fit {
  width: 100%;
}
/* The list's columns have fixed widths: a long address is cut short with an ellipsis (the
   full expression in its tooltip), and so is the resolved address under it. */
.loc {
  display: block;
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.clip {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* A narrow card (a phone, or a zoomed-in window): each entry takes two lines, so value,
   Freeze and the menu stay in view without scrolling sideways. Line 1: where and what;
   line 2: the things you change. */
@container watch (max-width: 40rem) {
  .entry {
    display: grid;
    grid-template-columns: minmax(0, 3fr) minmax(0, 2fr) auto auto;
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
    min-width: 0;
  }
  .c-loc {
    grid-area: loc;
  }
  /* No width of its own (containment), so a long type wraps under Freeze and the menu
     instead of widening their columns, and every row's columns line up. */
  .c-type {
    grid-area: type;
    contain: inline-size;
    white-space: normal;
    text-align: end;
  }
  .c-value {
    grid-area: value;
    min-width: 0;
  }
  .c-freeze {
    grid-area: freeze;
  }
  .c-more {
    grid-area: more;
  }
  .text {
    margin-inline: 0;
  }
  .loc {
    white-space: normal;
    overflow-wrap: anywhere;
  }
}
</style>
