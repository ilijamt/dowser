<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import type { CodeRow, ValueType } from '../api'
import { addToList, can, catchAt, findWhat, viewMemory } from '../actions'
import { TYPE_LABELS } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { CODE_ROWS, useViewerStore } from '../stores/viewer'

// The memory viewer's disassembly (read-only): one row per instruction, and the selected
// one's branch target and memory operand with the actions other cards offer.
const v = useViewerStore()
const daemon = useDaemonStore()
const grid = ref<HTMLElement | null>(null)

const rows = computed(() => v.code?.items ?? [])
const sel = computed<CodeRow | null>(() => rows.value[v.line] ?? null)
// No row in a module (code the game generated at run time): no module column.
const hasMod = computed(() => rows.value.some((r) => r.static))
const isCode = (r: CodeRow) => r.text !== '??' && r.text !== '(bad)'
const addr = (r: CodeRow) => BigInt(r.address).toString(16).padStart(12, '0')
// A direct branch's text ends in its absolute target, which the → link after it names
// (as module+offset when it can), so the row drops it; the tooltip keeps the full text.
const shortText = (r: CodeRow) => (r.target && !r.operand ? r.text.replace(/\s+[0-9A-F]+h$/, '') : r.text)
const followName = (r: CodeRow) =>
  `Follow ${/\bcall\b/.test(r.text) ? 'call' : 'jump'} to ${r.targetStatic ?? r.target}`

// The value type a memory operand of this size is read as; 4 bytes when it has no size (lea).
const SIZE_TYPE: Record<number, ValueType> = { 1: 'uint8', 2: 'int16', 4: 'int32', 8: 'int64' }
const opType = computed<ValueType>(() => SIZE_TYPE[sel.value?.operandSize ?? 4] ?? 'int32')

function select(i: number) {
  v.line = Math.max(0, Math.min(rows.value.length - 1, i))
  grid.value?.focus()
}

function follow(r: CodeRow | null) {
  if (r?.target) void v.go(r.target)
}

function onKey(e: KeyboardEvent) {
  if (e.altKey || e.ctrlKey || e.metaKey) return
  if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
    e.preventDefault()
    const next = v.line + (e.key === 'ArrowUp' ? -1 : 1)
    // Past the edge: scroll a row instead.
    if (next < 0) void v.scrollCode(-1)
    else if (next >= rows.value.length) void v.scrollCode(1)
    else v.line = next
  } else if (e.key === 'PageUp' || e.key === 'PageDown') {
    e.preventDefault()
    void v.scrollCode(e.key === 'PageUp' ? -CODE_ROWS : CODE_ROWS)
  } else if (e.key === 'Enter' && sel.value?.target) {
    e.preventDefault()
    follow(sel.value)
  }
}
</script>

<template>
  <div class="code-wrap">
    <div class="code-body">
      <div
        ref="grid"
        class="code mono"
        :class="{ nomod: !hasMod }"
        tabindex="0"
        role="grid"
        aria-label="Disassembly. Arrows move, Enter follows a jump or call."
        @keydown="onKey"
      >
        <div
          v-for="(r, i) in rows"
          :key="r.address"
          class="crow"
          role="row"
          :class="{ sel: i === v.line, unread: !isCode(r) }"
          :aria-selected="i === v.line"
          @mousedown.prevent="select(i)"
        >
          <span class="addr" role="rowheader" :title="r.static">{{ addr(r) }}</span>
          <span class="mod" role="gridcell" :title="r.static">{{ r.static }}</span>
          <span class="cb" role="gridcell" :title="r.bytes">{{ r.bytes }}</span>
          <span class="ins" role="gridcell">
            <span class="txt" :title="r.text">{{ shortText(r) }}</span>
            <button
              v-if="r.target"
              type="button"
              class="go"
              tabindex="-1"
              :aria-label="followName(r)"
              :title="`${followName(r)} (${r.target})`"
              @mousedown.stop
              @click="follow(r)"
              >→ {{ r.targetStatic ?? r.target }}</button
            >
            <span v-else-if="r.operandStatic" class="muted note" :title="r.operandStatic">; {{ r.operandStatic }}</span>
          </span>
        </div>
      </div>

      <aside v-if="sel" class="inspect">
        <h3 class="mono">
          {{ sel.address }}
          <small v-if="sel.static" class="muted">{{ sel.static }}</small>
        </h3>
        <p class="mono">{{ sel.text }}</p>
        <p class="muted small mono">{{ sel.len > 15 ? `${sel.len.toLocaleString()} bytes` : sel.bytes }}</p>
        <template v-if="sel.target">
          <h4 class="small sub">Goes to</h4>
          <p class="mono">
            {{ sel.target }} <small v-if="sel.targetStatic" class="muted">{{ sel.targetStatic }}</small>
            <Button label="Follow" size="small" text title="Show the code there (Back returns)" @click="follow(sel)" />
          </p>
        </template>
        <template v-if="sel.operand">
          <h4 class="small sub">Memory operand<template v-if="sel.operandSize">, {{ sel.operandSize }} bytes</template></h4>
          <p class="mono">
            {{ sel.operand }} <small v-if="sel.operandStatic" class="muted">{{ sel.operandStatic }}</small>
          </p>
          <div class="btns">
            <Button v-if="can.viewMemory" label="View memory" size="small" text @click="viewMemory(sel.operand)" />
            <Button
              label="Add to list"
              :aria-label="`Add to list: ${sel.operandStatic ?? sel.operand}`"
              size="small"
              text
              :title="`Add ${TYPE_LABELS[opType]} at this address to the address list`"
              @click="addToList(sel.operandStatic ?? sel.operand, opType)"
            />
            <template v-if="can.trace">
              <Button
                label="Find what writes"
                size="small"
                text
                :disabled="daemon.running"
                title="Watch this address for a few seconds and list the instructions that write it"
                @click="findWhat(sel.operand, opType, 'write')"
              />
              <Button
                label="Find what accesses"
                size="small"
                text
                :disabled="daemon.running"
                title="List the instructions that read or write this address"
                @click="findWhat(sel.operand, opType, 'access')"
              />
            </template>
          </div>
        </template>
        <Button
          v-if="can.catchers && isCode(sel)"
          label="Catch a register here"
          size="small"
          text
          :title="`Fill the Variables form with this code address${sel.register ? ` and ${sel.register}` : ''}, to pick the register and install a catcher`"
          @click="catchAt(sel.static ?? sel.address, sel.register)"
        />
      </aside>
    </div>
  </div>
</template>

<style scoped>
/* The selected instruction's panel sits beside the rows only when both fit; narrower, it
   goes below, so the instruction column keeps its room. */
.code-wrap {
  container-type: inline-size;
}
.code-body {
  display: grid;
  gap: 1rem 1.5rem;
  align-items: start;
}
@container (width >= 66rem) {
  .code-body {
    grid-template-columns: minmax(0, 1fr) 18rem;
  }
}
.code {
  min-width: 0;
  font-size: var(--text-meta);
  line-height: 1.5;
  outline-offset: 4px;
  container-type: inline-size;
}
.crow {
  display: flex;
  gap: 1rem;
  white-space: pre;
  cursor: pointer;
  border-radius: 3px;
  padding: 0 0.1rem;
}
.addr {
  flex: none;
  color: var(--p-text-muted-color);
}
.mod,
.cb {
  overflow: hidden;
  text-overflow: ellipsis;
  color: var(--p-text-muted-color);
}
.mod {
  flex: 0 0 26ch;
}
.nomod .mod {
  display: none;
}
.cb {
  flex: 0 0 20ch;
}
/* Narrow rows: the bytes go first (the panel shows them), then module+offset (the
   address's tooltip and the panel keep it). */
@container (width < 56rem) {
  .cb {
    display: none;
  }
}
@container (width < 38rem) {
  .mod {
    display: none;
  }
}
.ins {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  gap: 1ch;
}
.txt,
.go,
.note {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}
.txt {
  flex: 0 1 auto;
}
.go,
.note {
  flex: 0 1 auto;
  min-width: 8ch;
}
.unread {
  color: var(--p-text-muted-color);
}
.go {
  font: inherit;
  color: var(--p-primary-color);
  background: none;
  border: 0;
  padding: 0;
  cursor: pointer;
  text-decoration: underline;
  white-space: pre;
}
.sel {
  background: var(--p-primary-color);
  color: var(--p-primary-contrast-color);
}
.sel .addr,
.sel .mod,
.sel .cb,
.sel .muted,
.sel .go {
  color: inherit;
}
.inspect {
  min-width: 0;
}
.inspect h3 {
  margin: 0 0 0.25rem;
  font-size: var(--text-h3);
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  align-items: baseline;
}
.inspect p {
  margin: 0 0 0.5rem;
  word-break: break-all;
}
.sub {
  margin: 0.5rem 0 0.1rem;
  font-weight: 500;
  color: var(--p-text-muted-color);
}
.small {
  font-size: var(--text-meta);
}
.btns {
  display: flex;
  flex-wrap: wrap;
}
</style>
