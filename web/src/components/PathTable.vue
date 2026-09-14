<script setup lang="ts">
import Button from 'openvue/button'
import Column from 'openvue/column'
import DataTable, { type DataTablePageEvent } from 'openvue/datatable'
import { addToList } from '../actions'
import { pointerExpr, showValue } from '../format'
import { PATH_PAGE, usePointerStore } from '../stores/pointers'

// The active pointer tab's paths, a page at a time, resolved live.
const p = usePointerStore()

const onPage = (e: DataTablePageEvent) => void p.goto(e.first)
</script>

<template>
  <DataTable
    :value="p.items"
    lazy
    :paginator="(p.result?.count ?? 0) > PATH_PAGE"
    :rows="PATH_PAGE"
    :first="p.offset"
    :total-records="p.result?.count ?? 0"
    size="small"
    striped-rows
    scrollable
    scroll-height="28rem"
    @page="onPage"
  >
    <Column header="Path">
      <template #body="{ data }"><span class="mono">{{ pointerExpr(data.base, data.offsets) }}</span></template>
    </Column>
    <Column header="Leads to">
      <template #body="{ data }">
        <span class="mono" :class="{ muted: data.address !== p.result?.address }">{{ data.address ?? '?' }}</span>
      </template>
    </Column>
    <Column header="Value">
      <template #body="{ data }"><span class="mono">{{ showValue(data.value, p.type, false) }}</span></template>
    </Column>
    <Column>
      <template #header><span class="visually-hidden">Add</span></template>
      <template #body="{ data }">
        <Button type="button" label="Add to address list" size="small" text @click="addToList(data.base, p.type, data.offsets)" />
      </template>
    </Column>
  </DataTable>
</template>
