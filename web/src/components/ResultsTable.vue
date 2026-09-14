<script setup lang="ts">
import { computed, nextTick, reactive, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import Column from 'openvue/column'
import DataTable, { type DataTablePageEvent, type DataTableRowDoubleClickEvent } from 'openvue/datatable'
import InputText from 'openvue/inputtext'
import type { ResultItem, ValueType } from '../api'
import { addAllToList, addToList } from '../actions'
import { TYPE_LABELS, isInt, showValue, wireValue } from '../format'
import { ask } from '../composables/ask'
import { useGuard } from '../composables/guard'
import { useDaemonStore } from '../stores/daemon'
import { PAGE, useScanStore } from '../stores/scan'
import { usePending } from '../composables/pending'
import { coarse, pageLinks } from '../composables/pointer'

// The active tab's results, a page at a time: one line each, Current edited in place.
const scan = useScanStore()
const daemon = useDaemonStore()
const { confirm } = useGuard()
const root = ref<HTMLElement | null>(null)
const allTypes = computed(() => scan.type === 'all')
// Heap-only results leave the column out instead of showing it empty; once a page of this
// scan had a module address, it stays, so paging does not move the columns around.
const pageStatic = () => scan.items.some((r) => r.static)
const anyStatic = ref(pageStatic())
watch(
  () => scan.items,
  () => pageStatic() && (anyStatic.value = true),
)
watch(
  () => `${daemon.status?.tab}:${daemon.status?.scans}`,
  () => (anyStatic.value = pageStatic()),
)

// After an "All" scan each result has its own type.
const rowHex = (t: ValueType) => scan.hex && isInt(t)
const shown = (r: ResultItem) => showValue(r.value, r.type, rowHex(r.type))

const { busy, run } = usePending()
const key = (r: ResultItem) => `${r.type}:${r.address}`
const onPage = (e: DataTablePageEvent) => scan.goto(e.first)

// The one Current cell being edited. Writes reach the live game, so only Enter commits (as in
// the address list); Esc or leaving the field drops the edit.
const editing = ref<string | null>(null)
const draft = ref('')
const cell = (k: string) => root.value?.querySelector<HTMLElement>(`[data-cur="${k}"]`)

async function edit(r: ResultItem) {
  editing.value = key(r)
  draft.value = r.value === null ? '' : shown(r)
  await nextTick()
  const input = root.value?.querySelector<HTMLInputElement>('input.edit')
  input?.focus()
  input?.select()
}

async function leave(refocus: boolean) {
  const k = editing.value
  editing.value = null
  if (!refocus || !k) return
  await nextTick()
  cell(k)?.focus()
}

async function commit(r: ResultItem) {
  const v = draft.value
  if (v.trim() === '') return
  let ok = false
  await run(`w:${key(r)}`, async () => {
    ok = await scan.write(r.address, r.type, wireValue(v, r.type, rowHex(r.type)))
  })
  // A failed write keeps the field open with what was typed; the error shows above the table.
  // Once done, so the cell is enabled again and can take focus.
  if (ok) await leave(true)
}

// Leaving the field cancels, except while its write is on the way.
function blurred(r: ResultItem) {
  if (!busy(`w:${key(r)}`)) editing.value = null
}

// Rows picked for the selection bar, across pages, until the next scan or another tab.
const picked = reactive(new Map<string, { address: string; base: string; type: ValueType }>())
watch(
  () => `${daemon.status?.tab}:${daemon.status?.scans}`,
  () => {
    picked.clear()
    note.value = null
  },
)
const pickRow = (r: ResultItem, on: boolean) =>
  on ? picked.set(key(r), { address: r.address, base: r.static ?? r.address, type: r.type }) : picked.delete(key(r))
const pageCount = computed(() => scan.items.filter((r) => picked.has(key(r))).length)
const pageAll = computed(() => scan.items.length > 0 && pageCount.value === scan.items.length)
const pickPage = (on: boolean) => scan.items.forEach((r) => pickRow(r, on))

function addPicked() {
  return run('picked', async () => {
    await addAllToList([...picked.values()].map(({ base, type }) => ({ base, type })))
    picked.clear()
  })
}

// What the last "Write to N selected" did; failures name the first reason.
const note = ref<{ text: string; failed: boolean } | null>(null)

async function writePicked(e: Event) {
  const at = e.currentTarget as HTMLElement
  const n = picked.size
  const hex = scan.hex && [...picked.values()].some((p) => isInt(p.type))
  const v = await ask({
    title: `Write to ${n.toLocaleString()} selected`,
    label: 'Value',
    ok: 'Write',
    hint: hex ? 'Hex is on: whole-number types read the value as hex.' : undefined,
  })
  if (v === null) return
  const go = () =>
    run('write', async () => {
      const list = [...picked.values()].map((p) => ({ ...p, value: wireValue(v, p.type, rowHex(p.type)) }))
      const r = await scan.writeMany(list)
      note.value = r.failed
        ? { text: `Wrote ${r.written.toLocaleString()}; ${r.failed.toLocaleString()} failed: ${r.error}`, failed: true }
        : { text: `Wrote ${v} to ${r.written.toLocaleString()} ${r.written === 1 ? 'address' : 'addresses'}.`, failed: false }
    })
  confirm(at, `Write ${v} to ${n.toLocaleString()} addresses in the game?`, 'Write', go, n > 50)
}

// "Added" on the row's button for a moment: on a phone the address list is out of view.
const added = reactive(new Set<string>())
function addOne(r: ResultItem) {
  return run(`a:${key(r)}`, async () => {
    await addToList(r.static ?? r.address, r.type)
    added.add(key(r))
    setTimeout(() => added.delete(key(r)), 2000)
  })
}
const onRowDbl = (e: DataTableRowDoubleClickEvent) => addOne(e.data as ResultItem)
// A double-click adds the row; without this it also selects the word under the pointer. A drag
// still selects text, so addresses can be copied.
function noWordSelect(e: MouseEvent) {
  const t = e.target as HTMLElement
  if (e.detail > 1 && t.closest('tbody') && !t.closest('input')) e.preventDefault()
}
</script>

<template>
  <div ref="root" class="results" :class="{ 'all-types': allTypes }" @mousedown="noWordSelect">
    <!-- On touch the page scrolls the results: a box of their own would catch the finger. -->
    <DataTable
      :value="scan.items"
      :data-key="key"
      lazy
      :paginator="scan.total > PAGE"
      :rows="PAGE"
      :page-link-size="pageLinks"
      :first="scan.offset"
      :total-records="scan.total"
      size="small"
      striped-rows
      scrollable
      :scroll-height="coarse ? undefined : '28rem'"
      @page="onPage"
      @row-dblclick="onRowDbl"
    >
      <Column header-class="c-sel" body-class="c-sel">
        <template #header>
          <Checkbox
            :model-value="pageAll"
            :indeterminate="pageCount > 0 && !pageAll"
            binary
            aria-label="Select every result on this page"
            @update:model-value="pickPage(!!$event)"
          />
        </template>
        <template #body="{ data }">
          <Checkbox
            :model-value="picked.has(key(data))"
            binary
            :aria-label="`Select ${data.address}`"
            title="Space selects; Enter adds it to the address list"
            @update:model-value="pickRow(data, !!$event)"
            @keydown.enter.prevent="addOne(data)"
          />
        </template>
      </Column>
      <Column header="Address" header-class="c-addr" body-class="c-addr">
        <template #body="{ data }"><span class="mono">{{ data.address }}</span></template>
      </Column>
      <Column v-if="anyStatic" header="Module" header-class="c-mod" body-class="c-mod">
        <template #body="{ data }">
          <span
            v-if="data.static"
            class="static mono"
            :title="`${data.static}: inside a module, so this address stays the same after the game restarts`"
          >{{ data.static }}<span class="visually-hidden">, static: same address after a restart</span></span>
        </template>
      </Column>
      <Column v-if="allTypes" header="Type" header-class="c-type" body-class="c-type">
        <template #body="{ data }">{{ TYPE_LABELS[data.type as ValueType] }}</template>
      </Column>
      <Column header="Current" header-class="c-cur" body-class="c-cur">
        <template #body="{ data }">
          <InputText
            v-if="editing === key(data)"
            v-model="draft"
            class="mono edit"
            size="small"
            :aria-label="`New value at ${data.address}`"
            title="Enter writes the value to the game; Esc or leaving the field cancels"
            autocomplete="off"
            spellcheck="false"
            enterkeyhint="done"
            @keydown.enter.prevent="commit(data)"
            @keydown.esc.prevent.stop="leave(true)"
            @blur="blurred(data)"
          />
          <button
            v-else
            type="button"
            class="cur mono"
            :data-cur="key(data)"
            :disabled="busy(`w:${key(data)}`)"
            :aria-label="`Edit value at ${data.address}: ${shown(data)}`"
            title="Click, Enter or F2 to write a new value"
            @click="edit(data)"
            @keydown.f2.prevent="edit(data)"
          >{{ shown(data) }}</button>
        </template>
      </Column>
      <Column header="Previous" header-class="c-prev" body-class="c-prev">
        <template #body="{ data }">
          <span class="mono muted">{{ showValue(data.previous, data.type, rowHex(data.type)) }}</span>
        </template>
      </Column>
      <Column header-class="c-add" body-class="c-add">
        <template #header><span class="visually-hidden">Add to list</span></template>
        <template #body="{ data }">
          <Button
            type="button"
            class="add"
            :label="added.has(key(data)) ? 'Added' : 'Add to list'"
            :aria-label="`${added.has(key(data)) ? 'Added to list' : 'Add to list'}: ${data.address}`"
            title="Add to the address list (or double-click the row)"
            size="small"
            text
            :disabled="busy(`a:${key(data)}`)"
            @click="addOne(data)"
          />
        </template>
      </Column>
    </DataTable>
    <div v-if="picked.size" class="picked">
      <span role="status">{{ picked.size.toLocaleString() }} selected</span>
      <!-- Short labels on a phone keep the bar on one line; the count is right before them. -->
      <Button type="button" size="small" severity="secondary" :disabled="busy('picked')" @click="addPicked">
        <span class="long">Add {{ picked.size.toLocaleString() }} to list</span>
        <span class="short">Add to list</span>
      </Button>
      <Button type="button" size="small" severity="secondary" :disabled="busy('write')" @click="writePicked">
        <span class="long">Write to {{ picked.size.toLocaleString() }} selected</span>
        <span class="short">Write</span>
      </Button>
      <Button type="button" size="small" severity="secondary" text @click="picked.clear()">
        <span class="long">Clear selection</span>
        <span class="short">Clear</span>
      </Button>
      <span v-if="note" class="note" :class="{ failed: note.failed }" aria-live="polite">{{ note.text }}</span>
    </div>
  </div>
</template>

<style scoped>
.results {
  container: results / inline-size;
}
/* One line per result, like Cheat Engine's list: no wrapping, cells a little tighter than
   OpenVue's small table. */
.results :deep(td),
.results :deep(th) {
  white-space: nowrap;
  padding-block: 0.3rem;
}
.results :deep(.c-sel) {
  width: 1px;
}
.results :deep(.c-add) {
  width: 1px;
  text-align: end;
}
/* Tinted like Cheat Engine's green static addresses; the column name and the hidden text say
   what it means without the colour. */
.static {
  display: block;
  max-width: 16rem;
  overflow: hidden;
  text-overflow: ellipsis;
  color: light-dark(var(--p-green-700), var(--p-green-400));
}
/* The value reads as text and is the control that edits it. */
.cur {
  display: block;
  min-width: 4ch;
  max-width: 100%;
  margin-inline: -0.375rem;
  padding: 0.125rem 0.375rem;
  border: 0;
  border-radius: var(--p-content-border-radius);
  background: none;
  color: inherit;
  font-size: inherit;
  text-align: start;
  overflow: hidden;
  text-overflow: ellipsis;
  cursor: text;
}
.cur:hover:not(:disabled) {
  background: var(--p-content-hover-background);
  box-shadow: inset 0 0 0 1px var(--p-content-border-color);
}
.cur:disabled {
  color: var(--p-text-muted-color);
  cursor: progress;
}
.edit {
  width: 9rem;
  max-width: 100%;
  margin-inline: -0.375rem;
  padding-block: 0.125rem;
}
.add {
  min-width: 6rem;
  padding-block: 0.125rem;
}
.picked {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
  margin-top: 0.5rem;
}
.picked .short {
  display: none;
}
.note {
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.note.failed {
  color: var(--danger-text);
}

@media (pointer: coarse) {
  .cur {
    min-width: 40px;
    min-height: 40px;
  }
  /* As tall as the value it replaces, so the row does not jump and the field is easy to hit. */
  .edit {
    min-height: 40px;
    width: 11rem;
  }
}

/* Too narrow for one line (a phone, a zoomed or half-width window): two lines in the same
   columns, what was found and Add on top, the module and the previous value under it. */
@container results (max-width: 38rem) {
  .results :deep(tr) {
    display: grid;
    /* Fixed outer columns: every row is its own grid, and the header has no Add button. */
    grid-template-columns: 1.5rem minmax(0, 1.4fr) minmax(0, 1fr) 6rem;
    grid-template-areas:
      'sel addr cur add'
      'sel mod prev type';
    align-items: center;
    column-gap: 0.5rem;
    padding-inline: 0.25rem;
  }
  .results :deep(th),
  .results :deep(td) {
    display: block;
    min-width: 0;
    padding-inline: 0;
  }
  .results :deep(td),
  .results :deep(th) {
    border: 0;
  }
  /* Row lines across the whole grid, the header's too, not under each cell. */
  .results :deep(tr) {
    border-bottom: 1px solid var(--p-datatable-body-cell-border-color);
  }
  .results :deep(.c-sel) {
    grid-area: sel;
    width: auto;
  }
  .results :deep(.c-addr) {
    grid-area: addr;
  }
  .results :deep(.c-mod) {
    grid-area: mod;
  }
  .results :deep(.c-type) {
    grid-area: type;
    text-align: end;
  }
  .results :deep(.c-cur) {
    grid-area: cur;
  }
  .results :deep(.c-prev) {
    grid-area: prev;
  }
  .results :deep(.c-add) {
    grid-area: add;
    width: auto;
  }
  .results :deep(th.c-add) {
    display: none;
  }
  .static {
    max-width: none;
  }
  .picked .long {
    display: none;
  }
  .picked .short {
    display: inline;
  }
  .edit {
    width: 100%;
  }
  .results :deep(.p-paginator) {
    padding-inline: 0;
  }
}
</style>
