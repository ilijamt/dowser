<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import Column from 'openvue/column'
import DataTable, { type DataTablePageEvent } from 'openvue/datatable'
import InputText from 'openvue/inputtext'
import Tag from 'openvue/tag'
import type { ValueType } from '../api'
import { addToList } from '../actions'
import { TYPE_LABELS, isInt, showValue, wireValue } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { PAGE, useScanStore } from '../stores/scan'

// The active tab's results, a page at a time, with inline writes.
const scan = useScanStore()
const daemon = useDaemonStore()
const drafts = ref<Record<string, string>>({})
const allTypes = computed(() => scan.type === 'all')

// After an "All" scan each result has its own type.
const rowHex = (t: ValueType) => scan.hex && isInt(t)

async function writeRow(address: string, t: ValueType) {
  const v = drafts.value[address]
  if (v === undefined || v === '') return
  await scan.write(address, t, wireValue(v, t, rowHex(t)))
  delete drafts.value[address]
  await daemon.refresh()
}

const onPage = (e: DataTablePageEvent) => scan.goto(e.first)
</script>

<template>
  <DataTable
    :value="scan.items"
    data-key="address"
    lazy
    :paginator="scan.total > PAGE"
    :rows="PAGE"
    :first="scan.offset"
    :total-records="scan.total"
    size="small"
    striped-rows
    scrollable
    scroll-height="28rem"
    @page="onPage"
  >
    <Column field="address" header="Address">
      <template #body="{ data }">
        <span class="mono">{{ data.address }}</span>
        <Tag
          v-if="data.static"
          :value="data.static"
          severity="success"
          class="static mono"
          title="Inside a module: this address stays the same after the game restarts"
        />
      </template>
    </Column>
    <Column v-if="allTypes" header="Type">
      <template #body="{ data }">{{ TYPE_LABELS[data.type as ValueType] }}</template>
    </Column>
    <Column header="Current">
      <template #body="{ data }"><span class="mono">{{ showValue(data.value, data.type, rowHex(data.type)) }}</span></template>
    </Column>
    <Column header="Previous">
      <template #body="{ data }">
        <span class="mono muted">{{ showValue(data.previous, data.type, rowHex(data.type)) }}</span>
      </template>
    </Column>
    <Column header="Write">
      <template #body="{ data }">
        <div class="write">
          <InputText
            v-model="drafts[data.address]"
            class="mono"
            size="small"
            :aria-label="`New value for ${data.address}`"
            autocomplete="off"
            @keydown.enter="writeRow(data.address, data.type)"
          />
          <Button
            type="button"
            label="Write"
            size="small"
            severity="secondary"
            :disabled="!drafts[data.address]"
            @click="writeRow(data.address, data.type)"
          />
        </div>
      </template>
    </Column>
    <Column>
      <template #header><span class="visually-hidden">Add</span></template>
      <template #body="{ data }">
        <Button type="button" label="Add to address list" size="small" text @click="addToList(data.static ?? data.address, data.type)" />
      </template>
    </Column>
  </DataTable>
</template>

<style scoped>
.static {
  margin-left: 0.5rem;
  font-size: 0.75rem;
}
.write {
  display: flex;
  gap: 0.35rem;
}
.write :deep(input) {
  width: 8rem;
}
</style>
