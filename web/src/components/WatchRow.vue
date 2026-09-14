<script setup lang="ts">
import { ref } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import ToggleSwitch from 'openvue/toggleswitch'
import type { WatchItem } from '../api'
import { can, findPointers, findWhat, viewMemory } from '../actions'
import { TYPE_LABELS, isInt, isText, pointerExpr, showValue, watchSize, wireValue } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useScanStore } from '../stores/scan'
import { useWatchStore } from '../stores/watch'

// One address list entry. Drag and keyboard reordering are bound by the list on this row.
const props = defineProps<{ item: WatchItem }>()
const emit = defineEmits<{ edit: [item: WatchItem] }>()

const w = useWatchStore()
const scan = useScanStore()
const daemon = useDaemonStore()
// Text being edited; keeps the 500 ms refresh from overwriting it.
const value = ref<string | null>(null)
const label = ref<string | null>(null)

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
</script>

<template>
  <tr class="entry">
    <td>
      <InputText
        :model-value="label ?? item.label"
        size="small"
        :aria-label="`Label for ${item.address}`"
        @update:model-value="label = $event ?? ''"
        @change="commitLabel"
      />
    </td>
    <td>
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
    <td>{{ TYPE_LABELS[item.type] }}</td>
    <td>
      <InputText
        class="mono"
        size="small"
        :model-value="value ?? showValue(item.value, item.type, scan.hex && isInt(item.type))"
        :aria-label="`Value of ${item.address}`"
        @update:model-value="value = $event ?? ''"
        @change="commitValue"
        @blur="value = null"
      />
    </td>
    <td>
      <ToggleSwitch
        :model-value="item.frozen"
        :aria-label="`Freeze ${item.address}`"
        @update:model-value="w.patch(item.id, { frozen: $event })"
      />
    </td>
    <td>
      <div class="actions">
        <Button
          v-if="can.viewMemory"
          label="View memory"
          size="small"
          text
          :disabled="!item.address"
          title="Show the bytes at this address in the memory viewer"
          @click="viewMemory(item.address!)"
        />
        <Button
          v-if="can.pointers"
          label="Find pointers"
          size="small"
          text
          :disabled="!item.address || isText(item.type)"
          title="Fill in the pointer scan with this address"
          @click="findPointers(item.address!, item.type)"
        />
        <Button
          v-if="can.trace"
          label="Find what writes"
          size="small"
          text
          :disabled="!item.address || !watchSize(item.type) || daemon.running"
          title="Watch this address for a few seconds and list the instructions that write it"
          @click="findWhat(item.address!, item.type, 'write')"
        />
        <Button
          v-if="can.trace"
          label="Find what accesses"
          size="small"
          text
          :disabled="!item.address || !watchSize(item.type) || daemon.running"
          title="List the instructions that read or write this address (filter to reads afterwards)"
          @click="findWhat(item.address!, item.type, 'access')"
        />
        <Button label="Remove" size="small" severity="danger" text @click="w.remove(item.id)" />
      </div>
    </td>
  </tr>
</template>

<style scoped>
td {
  padding: 0.4rem 0.5rem;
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
}
.small {
  font-size: 0.8rem;
}
.actions {
  display: flex;
  gap: 0.25rem;
}
</style>
