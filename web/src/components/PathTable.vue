<script setup lang="ts">
import { computed } from 'vue'
import Button from 'openvue/button'
import Column from 'openvue/column'
import DataTable, { type DataTablePageEvent } from 'openvue/datatable'
import { addToList } from '../actions'
import { pointerExpr, showValue } from '../format'
import { PATH_PAGE, usePointerStore } from '../stores/pointers'
import { usePending } from '../composables/pending'
import { pageLinks } from '../composables/pointer'

// The active pointer tab's paths, a page at a time, resolved live.
const p = usePointerStore()

const { busy, run } = usePending()

const onPage = (e: DataTablePageEvent) => void p.goto(e.first)

// Right after a scan every path leads to the scanned address, which the status line names, so
// "Leads to" only shows once a path on the page goes elsewhere (or nowhere).
const diverge = computed(() => p.items.some((i) => !i.address || i.address !== p.result?.address))
</script>

<template>
  <div class="paths" :class="{ 'no-lead': !diverge }">
    <DataTable
      :value="p.items"
      lazy
      :paginator="(p.result?.count ?? 0) > PATH_PAGE"
      :rows="PATH_PAGE"
      :page-link-size="pageLinks"
      :first="p.offset"
      :total-records="p.result?.count ?? 0"
      size="small"
      striped-rows
      scrollable
      scroll-height="28rem"
      @page="onPage"
    >
      <Column header="Path" header-class="c-path" body-class="c-path">
        <template #body="{ data }"><span class="mono">{{ pointerExpr(data.base, data.offsets) }}</span></template>
      </Column>
      <Column v-if="diverge" header="Leads to" header-class="c-lead" body-class="c-lead">
        <template #body="{ data }">
          <!-- The scanned address is in the status line; only paths that lead elsewhere spell theirs out. -->
          <span
            v-if="data.address && data.address === p.result?.address"
            class="muted"
            :title="`The scanned address, ${data.address}`"
          >scanned address<span class="visually-hidden">, {{ data.address }}</span></span>
          <span v-else class="mono" :class="{ muted: !data.address }">{{ data.address ?? '?' }}</span>
        </template>
      </Column>
      <Column header="Value" header-class="c-val" body-class="c-val">
        <template #body="{ data }"><span class="mono">{{ showValue(data.value, p.type, false) }}</span></template>
      </Column>
      <Column header-class="c-add" body-class="c-add">
        <template #header><span class="visually-hidden">Add to list</span></template>
        <template #body="{ data, index }">
          <Button
            type="button"
            label="Add to list"
            :aria-label="`Add to list: ${pointerExpr(data.base, data.offsets)}`"
            title="Add to the address list"
            size="small"
            text
            :disabled="busy(index)"
            @click="run(index, () => addToList(data.base, p.type, data.offsets))"
          />
        </template>
      </Column>
    </DataTable>
  </div>
</template>

<style scoped>
.paths {
  container: paths / inline-size;
}
/* Row height and the Add column as in the results table. */
.paths :deep(td),
.paths :deep(th) {
  padding-block: 0.3rem;
}
.paths :deep(.c-add) {
  width: 1px;
  white-space: nowrap;
  text-align: end;
}
.paths :deep(.c-add .p-button) {
  padding-block: 0.125rem;
}
/* Narrow: the path gets its own line; where it leads, its value and the add button the next. */
@container paths (max-width: 34rem) {
  .paths :deep(tr) {
    display: grid;
    /* 10.5rem holds a 12-digit address and its padding, so the columns line up row to row. */
    grid-template-columns: 10.5rem minmax(0, 1fr) auto;
    grid-template-areas:
      'path path path'
      'lead val add';
    align-items: center;
    column-gap: 0.5rem;
  }
  .paths :deep(th),
  .paths :deep(td) {
    display: block;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .paths :deep(td),
  .paths :deep(th) {
    border: 0;
  }
  /* Row lines across the whole grid, the header's too, not under each cell. */
  .paths :deep(tr) {
    border-bottom: 1px solid var(--p-datatable-body-cell-border-color);
  }
  .paths :deep(.c-path) {
    grid-area: path;
  }
  .paths :deep(.c-lead) {
    grid-area: lead;
  }
  .paths :deep(.c-val) {
    grid-area: val;
  }
  .paths :deep(.c-add) {
    grid-area: add;
    width: auto;
  }
  .paths :deep(th.c-add) {
    display: none;
  }
  .no-lead :deep(tr) {
    grid-template-columns: minmax(0, 1fr) auto;
    grid-template-areas:
      'path path'
      'val add';
  }
}
</style>
