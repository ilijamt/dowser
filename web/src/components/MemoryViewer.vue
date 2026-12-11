<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Select from 'openvue/select'
import type { ValueType } from '../api'
import { closeTool } from '../actions'
import { TYPE_SIZE, decodeLE } from '../format'
import { CODE_ROWS, useViewerStore, type ViewMode } from '../stores/viewer'
import { useInlineEdit } from '../composables/inlineEdit'
import ByteInspector from './ByteInspector.vue'
import CodeView from './CodeView.vue'
import HelpNote from './HelpNote.vue'

const v = useViewerStore()
const input = ref(v.expr)
watch(
  () => v.expr,
  (e) => (input.value = e),
)
// First hex digit typed into the selected byte, waiting for the second.
const pending = ref<number | null>(null)
const grid = ref<HTMLElement | null>(null)

const card = ref<HTMLElement | null>(null)
// Width of the card's content box (0 while closed, then kept). 16 bytes a row need about
// 45rem; below that rows hold 8, so a phone or a half-width window shows whole rows
// instead of scrolling sideways.
const cardWidth = ref(Infinity)
const resize = new ResizeObserver(([e]) => e!.contentRect.width && (cardWidth.value = e!.contentRect.width))
const row = computed(() => (cardWidth.value < 45 * parseFloat(getComputedStyle(document.documentElement).fontSize) ? 8 : 16))

onMounted(() => {
  v.startPolling()
  if (card.value) resize.observe(card.value)
})
onUnmounted(() => {
  v.stopPolling()
  resize.disconnect()
})
// Always 32 rows: half the fetched bytes when rows hold 8.
const shown = computed(() => Math.min(v.bytes.length, 32 * row.value))
const page = computed(() => shown.value / 2)
const rows = computed(() => Math.ceil(shown.value / row.value))
const at = (i: number) => (v.start === null ? null : v.start + BigInt(i))
const rowAddr = (r: number) => (at(r * row.value) ?? 0n).toString(16).padStart(12, '0')
const cell = (i: number) => {
  if (i === v.selected && pending.value !== null) return pending.value.toString(16).toUpperCase() + '_'
  const b = v.bytes[i]
  return b === null ? '??' : b.toString(16).padStart(2, '0').toUpperCase()
}
const ascii = (b: number | null) => (b !== null && b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : '.')


const MODES: { value: ViewMode; label: string }[] = [
  { value: 'hex', label: 'Hex' },
  { value: 'int32', label: '4 Bytes' },
  { value: 'float32', label: 'Float' },
  { value: 'int64', label: '8 Bytes' },
  { value: 'code', label: 'Disassembly' },
]
// Bytes per grid cell: 1 in hex mode, else the number type's size (code has no grid).
const width = computed(() => (v.mode === 'hex' || v.mode === 'code' ? 1 : TYPE_SIZE[v.mode]!))
const cols = computed(() => row.value / width.value)
// The number type of a numbers mode.
const num = computed<ValueType | null>(() => (v.mode === 'hex' || v.mode === 'code' ? null : v.mode))
const modeLabel = computed(() => MODES.find((m) => m.value === v.mode)?.label ?? '')
const cellCh = computed(() => ({ hex: 2, int32: 11, float32: 14, int64: 20, code: 2 })[v.mode])
const cellAt = (r: number, c: number) => (r - 1) * row.value + (c - 1) * width.value
// The number cell being edited (its first byte) and the text typed into it; Enter writes it,
// and the focus goes back to the grid.
const numEdit = useInlineEdit<number>({
  root: () => grid.value,
  back: () => grid.value?.focus(),
  // A failed write keeps the field open with what was typed.
  commit(i, text) {
    const t = text.trim()
    if (t && num.value) return v.writeValue(i, num.value, t)
  },
})
const editing = numEdit.editing

watch(
  () => v.mode,
  () => {
    pending.value = null
    editing.value = null
    v.selected -= v.selected % width.value
  },
)

function select(i: number) {
  pending.value = null
  editing.value = null
  i = Math.max(0, Math.min(shown.value - 1, i))
  v.selected = i - (i % width.value)
  grid.value?.focus()
}

// Enter selects the value to type over it; a typed first character keeps the caret after it.
function startEdit(text: string, select: boolean) {
  numEdit.start(v.selected, text)
  void nextTick(() => {
    const input = grid.value?.querySelector<HTMLInputElement>('input.num-edit')
    input?.focus()
    if (select) input?.select()
    else input?.setSelectionRange(text.length, text.length)
  })
}

function cellChanged(i: number) {
  for (let k = 0; k < width.value; k++) if (v.changed.has(i + k)) return true
  return false
}

function onKey(e: KeyboardEvent) {
  if (e.altKey || e.ctrlKey || e.metaKey) return
  const w = width.value
  const moves: Record<string, number> = { ArrowLeft: -w, ArrowRight: w, ArrowUp: -row.value, ArrowDown: row.value }
  if (e.key in moves) {
    e.preventDefault()
    const next = v.selected + moves[e.key]
    // Past the edge: scroll a row instead.
    if (next < 0) v.scroll(-row.value)
    else if (next >= shown.value) v.scroll(row.value)
    else select(next)
    pending.value = null
  } else if (e.key === 'PageUp' || e.key === 'PageDown') {
    e.preventDefault()
    pending.value = null
    v.scroll(e.key === 'PageUp' ? -page.value : page.value)
  } else if (e.key === 'Escape') {
    // Dropping a half-typed byte is this Esc's job, not stopping the running job.
    if (pending.value !== null) e.preventDefault()
    pending.value = null
  } else if (num.value) {
    if (decodeAt(v.selected, num.value) === null) return
    if (e.key === 'Enter') {
      e.preventDefault()
      startEdit(decodeAt(v.selected, num.value) ?? '', true)
    } else if (/^[-+.0-9]$/.test(e.key)) {
      e.preventDefault()
      startEdit(e.key, false)
    }
  } else if (/^[0-9a-fA-F]$/.test(e.key)) {
    e.preventDefault()
    if (v.bytes[v.selected] === null) return
    const d = parseInt(e.key, 16)
    if (pending.value === null) {
      pending.value = d
      return
    }
    const i = v.selected
    const value = (pending.value << 4) | d
    pending.value = null
    void v.writeByte(i, value)
    if (i + 1 < shown.value) v.selected = i + 1
  }
}

const decodeAt = (i: number, t: ValueType | null) => (t ? decodeLE(v.bytes, i, t) : null)

function pageBy(dir: 1 | -1) {
  if (v.mode === 'code') void v.scrollCode(dir * CODE_ROWS)
  else v.scroll(dir * page.value)
}
</script>

<template>
  <section id="memory-viewer" ref="card" class="card mv">
    <header class="toolbar">
      <h2>Memory viewer</h2>
      <Button
        label="Close"
        size="small"
        text
        severity="secondary"
        class="close"
        aria-label="Close memory viewer"
        @click="closeTool('memory')"
      />
    </header>
    <form class="row" @submit.prevent="v.go(input)">
      <InputText
        v-model="input"
        class="mono addr-input"
        size="small"
        autocomplete="off"
        spellcheck="false"
        placeholder="0x7f12ab or GameAssembly.dll+0x1A2B"
        aria-label="Address to view"
      />
      <Button type="submit" label="Go" size="small" :disabled="!input.trim()" />
      <Button type="button" label="Back" size="small" text :disabled="!v.history.length" @click="v.back()" />
      <Button type="button" label="Page up" size="small" text :disabled="!v.loaded" @click="pageBy(-1)" />
      <Button type="button" label="Page down" size="small" text :disabled="!v.loaded" @click="pageBy(1)" />
      <Select
        :model-value="v.mode"
        :options="MODES"
        option-label="label"
        option-value="value"
        size="small"
        aria-label="Show bytes as"
        title="Show each row as hex bytes, as aligned numbers, or the memory as code"
        @update:model-value="v.setMode"
      />
    </form>
    <Message v-if="v.writeError" severity="error" size="small">{{ v.writeError }}</Message>
    <Message v-if="v.error" severity="error" size="small">{{ v.error }}</Message>
    <p v-if="!v.loaded && !v.error" class="muted">
      Type an address, or use <em>View memory</em> on an address list entry.
    </p>

    <CodeView v-if="v.mode === 'code' && v.code" />
    <div v-else-if="v.view && v.mode !== 'code'" class="body">
      <div
        ref="grid"
        class="hex mono"
        :class="{ eight: row === 8 }"
        tabindex="0"
        role="grid"
        :aria-label="
          v.mode === 'hex'
            ? 'Memory bytes. Arrows move, type two hex digits to write a byte.'
            : `Memory as ${modeLabel}. Arrows move, type a value and Enter to write it.`
        "
        @keydown="onKey"
      >
        <div v-for="r in rows" :key="r" class="hrow" role="row">
          <span class="addr" role="rowheader">{{ rowAddr(r - 1) }}</span>
          <span v-if="v.mode !== 'hex'" class="bytes">
            <template v-for="c in cols" :key="c">
              <input
                v-if="editing === cellAt(r, c)"
                v-model="numEdit.draft.value"
                class="num-edit mono"
                :style="{ width: `${cellCh + 1}ch` }"
                :aria-label="`New ${modeLabel} value`"
                @keydown.stop
                @keydown="numEdit.onKeydown"
                @blur="numEdit.onBlur(cellAt(r, c))"
              />
              <span
                v-else
                role="gridcell"
                class="b n"
                :style="{ width: `${cellCh}ch` }"
                :class="{
                  sel: cellAt(r, c) === v.selected,
                  changed: cellChanged(cellAt(r, c)),
                  unread: decodeAt(cellAt(r, c), num) === null,
                }"
                :aria-selected="cellAt(r, c) === v.selected"
                @mousedown.prevent="select(cellAt(r, c))"
                >{{ decodeAt(cellAt(r, c), num) ?? '?' }}</span
              >
            </template>
          </span>
          <span v-else class="bytes">
            <span
              v-for="c in row"
              :key="c"
              role="gridcell"
              class="b"
              :class="{
                sel: (r - 1) * row + c - 1 === v.selected,
                changed: v.changed.has((r - 1) * row + c - 1),
                unread: v.bytes[(r - 1) * row + c - 1] === null,
                gap: c === row / 2 + 1,
              }"
              :aria-selected="(r - 1) * row + c - 1 === v.selected"
              @mousedown.prevent="select((r - 1) * row + c - 1)"
              >{{ cell((r - 1) * row + c - 1) }}</span
            >
          </span>
          <span class="ascii" aria-hidden="true">
            <span
              v-for="c in row"
              :key="c"
              :class="{ sel: (r - 1) * row + c - 1 - v.selected < width && (r - 1) * row + c - 1 >= v.selected }"
              @mousedown.prevent="select((r - 1) * row + c - 1)"
              >{{ ascii(v.bytes[(r - 1) * row + c - 1]) }}</span
            >
          </span>
        </div>
      </div>

      <ByteInspector />
    </div>
    <HelpNote v-if="v.code && v.mode === 'code'" lead="Read-only. Click an instruction to see where it goes and what it reads.">
      Arrows move; PageUp/PageDown scroll; Enter or a click on → follows a jump or call (Back returns). Going up, the
      instructions before are found by decoding forwards from further back, so the first rows after a jump up can
      be wrong in padding or data. <code>??</code> marks memory that cannot be read.
    </HelpNote>
    <HelpNote v-else-if="v.view && v.mode === 'hex'" lead="Click a byte and type two hex digits to write it.">
      Arrows move; PageUp/PageDown scroll. <code>??</code> marks a byte that cannot be read; changed bytes are
      highlighted.
    </HelpNote>
    <HelpNote v-else-if="v.view && v.mode !== 'code'" lead="Click a value, type a new one and press Enter to write it.">
      Each row shows {{ cols }} values ({{ modeLabel }}); <code>?</code> where a byte cannot be read. Arrows move;
      PageUp/PageDown scroll. Changed values are highlighted.
    </HelpNote>
  </section>
</template>

<style scoped>
.close {
  margin-left: auto;
}
.mv {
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
.body {
  display: flex;
  flex-wrap: wrap;
  gap: 1.5rem;
  align-items: start;
}
.hex {
  font-size: var(--text-meta);
  line-height: 1.5;
  outline-offset: 4px;
  overflow-x: auto;
}
.hrow {
  display: flex;
  gap: 1rem;
  white-space: pre;
}
/* 8-byte rows sit on a phone, where every pixel of gutter counts. */
.eight .hrow {
  gap: 0.6rem;
}
.eight .bytes {
  gap: 0.25rem;
}
.addr {
  color: var(--p-text-muted-color);
}
.bytes {
  display: flex;
  gap: 0.35rem;
}
.b {
  cursor: pointer;
  padding: 0 0.1rem;
  border-radius: 3px;
}
.b.gap {
  margin-left: 0.5rem;
}
.n {
  display: inline-block;
  text-align: right;
  box-sizing: content-box;
}
.num-edit {
  font: inherit;
  padding: 0 0.1rem;
  text-align: right;
}
.unread {
  color: var(--p-text-muted-color);
}
.changed {
  color: var(--danger-text);
}
.sel {
  background: var(--p-primary-color);
  color: var(--p-primary-contrast-color);
}
.ascii span {
  cursor: pointer;
}
</style>
