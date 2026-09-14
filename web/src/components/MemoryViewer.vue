<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Select from 'openvue/select'
import type { ValueType } from '../api'
import { TYPE_SIZE, decodeLE } from '../format'
import { VIEW_BYTES, useViewerStore, type ViewMode } from '../stores/viewer'
import ByteInspector from './ByteInspector.vue'

const v = useViewerStore()
const input = ref(v.expr)
watch(
  () => v.expr,
  (e) => (input.value = e),
)
// First hex digit typed into the selected byte, waiting for the second.
const pending = ref<number | null>(null)
const grid = ref<HTMLElement | null>(null)

onMounted(() => v.startPolling())
onUnmounted(() => v.stopPolling())

const ROW = 16
const rows = computed(() => Math.ceil(v.bytes.length / ROW))
const at = (i: number) => (v.start === null ? null : v.start + BigInt(i))
const rowAddr = (r: number) => (at(r * ROW) ?? 0n).toString(16).padStart(12, '0')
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
]
// Bytes per grid cell: 1 in hex mode, else the number type's size.
const width = computed(() => (v.mode === 'hex' ? 1 : TYPE_SIZE[v.mode]!))
const cols = computed(() => ROW / width.value)
const modeLabel = computed(() => MODES.find((m) => m.value === v.mode)?.label ?? '')
const cellCh = computed(() => ({ hex: 2, int32: 11, float32: 14, int64: 20 })[v.mode])
const cellAt = (r: number, c: number) => (r - 1) * ROW + (c - 1) * width.value
// The number cell being edited (its first byte) and the text typed into it.
const editing = ref<number | null>(null)
const editText = ref('')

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
  i = Math.max(0, Math.min(v.bytes.length - 1, i))
  v.selected = i - (i % width.value)
  grid.value?.focus()
}

function startEdit(text: string) {
  editing.value = v.selected
  editText.value = text
  void nextTick(() => grid.value?.querySelector<HTMLInputElement>('input.num-edit')?.focus())
}

function endEdit() {
  editing.value = null
  grid.value?.focus()
}

function commitEdit() {
  const i = editing.value
  const text = editText.value.trim()
  endEdit()
  if (i !== null && text && v.mode !== 'hex') void v.writeValue(i, v.mode, text)
}

function cellChanged(i: number) {
  for (let k = 0; k < width.value; k++) if (v.changed.has(i + k)) return true
  return false
}

function onKey(e: KeyboardEvent) {
  if (e.altKey || e.ctrlKey || e.metaKey) return
  const w = width.value
  const moves: Record<string, number> = { ArrowLeft: -w, ArrowRight: w, ArrowUp: -ROW, ArrowDown: ROW }
  if (e.key in moves) {
    e.preventDefault()
    const next = v.selected + moves[e.key]
    // Past the edge: scroll a row instead.
    if (next < 0) v.scroll(-ROW)
    else if (next >= v.bytes.length) v.scroll(ROW)
    else select(next)
    pending.value = null
  } else if (e.key === 'PageUp' || e.key === 'PageDown') {
    e.preventDefault()
    pending.value = null
    v.scroll(e.key === 'PageUp' ? -VIEW_BYTES / 2 : VIEW_BYTES / 2)
  } else if (e.key === 'Escape') {
    pending.value = null
  } else if (v.mode !== 'hex') {
    if (decodeAt(v.selected, v.mode) === null) return
    if (e.key === 'Enter') {
      e.preventDefault()
      startEdit(decodeAt(v.selected, v.mode) ?? '')
    } else if (/^[-+.0-9]$/.test(e.key)) {
      e.preventDefault()
      startEdit(e.key)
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
    if (i + 1 < v.bytes.length) v.selected = i + 1
  }
}

const decodeAt = (i: number, t: ValueType) => decodeLE(v.bytes, i, t)
</script>

<template>
  <section id="memory-viewer" class="card mv">
    <header class="toolbar">
      <h2>Memory viewer</h2>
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
      <Button type="button" label="Page up" size="small" text :disabled="!v.view" @click="v.scroll(-VIEW_BYTES / 2)" />
      <Button type="button" label="Page down" size="small" text :disabled="!v.view" @click="v.scroll(VIEW_BYTES / 2)" />
      <Select
        v-model="v.mode"
        :options="MODES"
        option-label="label"
        option-value="value"
        size="small"
        aria-label="Show bytes as"
        title="Show each row as hex bytes or as aligned numbers"
      />
    </form>
    <Message v-if="v.error" severity="error" size="small">{{ v.error }}</Message>
    <p v-if="!v.view && !v.error" class="muted">
      Type an address, or use <em>View memory</em> on an address list entry.
    </p>

    <div v-if="v.view" class="body">
      <div
        ref="grid"
        class="hex mono"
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
                v-model="editText"
                class="num-edit mono"
                :style="{ width: `${cellCh + 1}ch` }"
                :aria-label="`New ${modeLabel} value`"
                @keydown.stop
                @keydown.enter.prevent="commitEdit"
                @keydown.esc.prevent="endEdit"
                @blur="editing === cellAt(r, c) && (editing = null)"
              />
              <span
                v-else
                role="gridcell"
                class="b n"
                :style="{ width: `${cellCh}ch` }"
                :class="{
                  sel: cellAt(r, c) === v.selected,
                  changed: cellChanged(cellAt(r, c)),
                  unread: decodeAt(cellAt(r, c), v.mode) === null,
                }"
                :aria-selected="cellAt(r, c) === v.selected"
                @mousedown.prevent="select(cellAt(r, c))"
                >{{ decodeAt(cellAt(r, c), v.mode) ?? '?' }}</span
              >
            </template>
          </span>
          <span v-else class="bytes">
            <span
              v-for="c in ROW"
              :key="c"
              role="gridcell"
              class="b"
              :class="{
                sel: (r - 1) * ROW + c - 1 === v.selected,
                changed: v.changed.has((r - 1) * ROW + c - 1),
                unread: v.bytes[(r - 1) * ROW + c - 1] === null,
                gap: c === 9,
              }"
              :aria-selected="(r - 1) * ROW + c - 1 === v.selected"
              @mousedown.prevent="select((r - 1) * ROW + c - 1)"
              >{{ cell((r - 1) * ROW + c - 1) }}</span
            >
          </span>
          <span class="ascii" aria-hidden="true">
            <span
              v-for="c in ROW"
              :key="c"
              :class="{ sel: (r - 1) * ROW + c - 1 - v.selected < width && (r - 1) * ROW + c - 1 >= v.selected }"
              @mousedown.prevent="select((r - 1) * ROW + c - 1)"
              >{{ ascii(v.bytes[(r - 1) * ROW + c - 1]) }}</span
            >
          </span>
        </div>
      </div>

      <ByteInspector />
    </div>
    <small v-if="v.view && v.mode === 'hex'" class="muted">
      Click a byte, then type two hex digits to write it. Arrows move; PageUp/PageDown scroll. Changed bytes are
      highlighted.
    </small>
    <small v-else-if="v.view" class="muted">
      Each row shows {{ cols }} values ({{ modeLabel }}); <code>?</code> where a byte cannot be read. Click a
      value, then type a new one and press Enter to write it. Changed values are highlighted.
    </small>
  </section>
</template>

<style scoped>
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
  width: min(24rem, 100%);
}
.body {
  display: flex;
  flex-wrap: wrap;
  gap: 1.5rem;
  align-items: start;
}
.hex {
  font-size: 0.85rem;
  line-height: 1.5;
  outline-offset: 4px;
  overflow-x: auto;
}
.hrow {
  display: flex;
  gap: 1rem;
  white-space: pre;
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
  color: var(--p-red-500);
}
.sel {
  background: var(--p-primary-color);
  color: var(--p-primary-contrast-color);
}
.ascii span {
  cursor: pointer;
}
</style>
