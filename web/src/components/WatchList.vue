<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import Button from 'openvue/button'
import Column from 'openvue/column'
import DataTable from 'openvue/datatable'
import InputText from 'openvue/inputtext'
import ToggleSwitch from 'openvue/toggleswitch'
import { TYPE_LABELS, isInt, showValue, wireValue } from '../format'
import { useScanStore } from '../stores/scan'
import { useWatchStore } from '../stores/watch'
import type { WatchItem } from '../api'

const w = useWatchStore()
const scan = useScanStore()
// Text being edited, keyed by id; keeps the 500 ms refresh from overwriting it.
const values = ref<Record<number, string>>({})
const labels = ref<Record<number, string>>({})

onMounted(() => w.start())
onUnmounted(() => w.stop())

async function commitValue(it: WatchItem) {
  const v = values.value[it.id]
  delete values.value[it.id]
  if (v === undefined || v === '') return
  await w.patch(it.id, { value: wireValue(v, it.type, scan.hex && isInt(it.type)) })
}

async function commitLabel(it: WatchItem) {
  const l = labels.value[it.id]
  delete labels.value[it.id]
  if (l !== undefined && l !== it.label) await w.patch(it.id, { label: l })
}
</script>

<template>
  <section class="card watch">
    <h2>Watch list</h2>
    <DataTable :value="w.items" data-key="id" size="small" striped-rows>
      <Column header="Label">
        <template #body="{ data }">
          <InputText
            :model-value="labels[data.id] ?? data.label"
            size="small"
            :aria-label="`Label for ${data.address}`"
            @update:model-value="labels[data.id] = $event ?? ''"
            @change="commitLabel(data)"
          />
        </template>
      </Column>
      <Column header="Address">
        <template #body="{ data }"><span class="mono">{{ data.address }}</span></template>
      </Column>
      <Column header="Type">
        <template #body="{ data }">{{ TYPE_LABELS[data.type as WatchItem['type']] }}</template>
      </Column>
      <Column header="Value">
        <template #body="{ data }">
          <InputText
            class="mono"
            size="small"
            :model-value="values[data.id] ?? showValue(data.value, data.type, scan.hex && isInt(data.type))"
            :aria-label="`Value of ${data.address}`"
            @update:model-value="values[data.id] = $event ?? ''"
            @change="commitValue(data)"
            @blur="delete values[data.id]"
          />
        </template>
      </Column>
      <Column header="Freeze">
        <template #body="{ data }">
          <ToggleSwitch
            :model-value="data.frozen"
            :aria-label="`Freeze ${data.address}`"
            @update:model-value="w.patch(data.id, { frozen: $event })"
          />
        </template>
      </Column>
      <Column>
        <template #header><span class="visually-hidden">Remove</span></template>
        <template #body="{ data }">
          <Button label="Remove" size="small" severity="danger" text @click="w.remove(data.id)" />
        </template>
      </Column>
      <template #empty><span class="muted">Nothing saved. Add addresses from the scan results.</span></template>
    </DataTable>
  </section>
</template>

<style scoped>
.watch {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
</style>
