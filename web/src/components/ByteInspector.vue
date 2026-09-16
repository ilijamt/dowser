<script setup lang="ts">
import { computed } from 'vue'
import Button from 'openvue/button'
import type { ValueType } from '../api'
import { addToList, can, dissect, findWhat } from '../actions'
import { NUMBER_TYPES, TYPE_LABELS, decodeLE, readPointer, toHex } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useModulesStore } from '../stores/modules'
import { useViewerStore } from '../stores/viewer'

// The memory viewer's selected byte: its region, the bytes read as every number type and
// as a pointer, with "Add to list" and find what writes.
const v = useViewerStore()
const modules = useModulesStore()
const daemon = useDaemonStore()

const selAddr = computed(() => (v.start === null ? null : v.start + BigInt(v.selected)))
const selStatic = computed(() => (selAddr.value === null ? null : modules.staticName(selAddr.value)))
const region = computed(() => {
  const a = selAddr.value
  if (a === null || !v.view) return null
  return v.view.regions.find((r) => a >= BigInt(r.start) && a < BigInt(r.end)) ?? null
})

const decode = (t: ValueType) => decodeLE(v.bytes, v.selected, t)
const pointer = computed(() => readPointer(v.bytes, v.selected, v.view?.pointerSize ?? 8))

function add(t: ValueType) {
  if (selAddr.value !== null) void addToList(modules.baseOf(selAddr.value), t)
}
</script>

<template>
  <aside class="inspect">
    <h3 class="mono">
      {{ selAddr === null ? '' : toHex(selAddr) }}
      <small v-if="selStatic" class="muted">{{ selStatic }}</small>
    </h3>
    <p v-if="region" class="muted small mono">
      {{ region.perms }} {{ region.start }}–{{ region.end }} {{ region.path }}
    </p>
    <table>
      <tbody>
        <tr v-for="t in NUMBER_TYPES" :key="t">
          <th scope="row">{{ TYPE_LABELS[t] }}</th>
          <td class="mono">{{ decode(t) ?? '–' }}</td>
          <td>
            <Button
              label="Add to list"
              :aria-label="`Add to list: ${TYPE_LABELS[t]}`"
              size="small"
              text
              :disabled="decode(t) === null"
              :title="`Add ${TYPE_LABELS[t]} at this address to the address list`"
              @click="add(t)"
            />
          </td>
        </tr>
        <tr>
          <th scope="row">Pointer</th>
          <td class="mono">
            {{ pointer === null ? '–' : toHex(pointer) }}
            <small v-if="pointer !== null && modules.staticName(pointer)" class="muted">{{ modules.staticName(pointer) }}</small>
          </td>
          <td>
            <Button
              label="Follow"
              size="small"
              text
              :disabled="!pointer"
              title="View the memory this pointer points to"
              @click="pointer && v.go(toHex(pointer))"
            />
          </td>
        </tr>
      </tbody>
    </table>
    <div class="trace-btns">
      <Button
        label="Dissect"
        size="small"
        text
        :disabled="selAddr === null"
        title="Open the memory from here as a structure: fields with guessed types"
        @click="selAddr !== null && dissect(toHex(selAddr))"
      />
    </div>
    <div v-if="can.trace" class="trace-btns">
      <Button
        label="Find what writes"
        size="small"
        text
        :disabled="selAddr === null || v.bytes[v.selected] === null || daemon.running"
        title="Watch this byte for a few seconds and list the instructions that write it"
        @click="selAddr !== null && findWhat(toHex(selAddr), 'uint8', 'write')"
      />
      <Button
        label="Find what accesses"
        size="small"
        text
        :disabled="selAddr === null || v.bytes[v.selected] === null || daemon.running"
        title="List the instructions that read or write this byte"
        @click="selAddr !== null && findWhat(toHex(selAddr), 'uint8', 'access')"
      />
    </div>
  </aside>
</template>

<style scoped>
.trace-btns {
  display: flex;
  flex-wrap: wrap;
}
.inspect {
  min-width: 18rem;
}
.inspect h3 {
  margin: 0 0 0.25rem;
  font-size: var(--text-h3);
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  align-items: baseline;
}
.inspect table {
  border-collapse: collapse;
}
.inspect th {
  text-align: left;
  font-weight: 500;
  padding-right: 1rem;
  color: var(--p-text-muted-color);
}
.inspect td {
  padding: 0.1rem 0.5rem 0.1rem 0;
}
.small {
  font-size: var(--text-meta);
  margin: 0 0 0.5rem;
  word-break: break-all;
}
</style>
