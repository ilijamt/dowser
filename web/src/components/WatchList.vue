<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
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
    <p v-if="!w.items.length" class="muted">Nothing saved. Add addresses from the scan results.</p>
    <div v-else class="scroll">
      <table>
        <thead>
          <tr>
            <th scope="col">Label</th>
            <th scope="col">Address</th>
            <th scope="col">Type</th>
            <th scope="col">Value</th>
            <th scope="col">Freeze</th>
            <th scope="col"><span class="visually-hidden">Remove</span></th>
          </tr>
        </thead>
        <tbody>
          <tr v-for="it in w.items" :key="it.id">
            <td>
              <input
                :value="labels[it.id] ?? it.label"
                :aria-label="`Label for ${it.address}`"
                @input="labels[it.id] = ($event.target as HTMLInputElement).value"
                @change="commitLabel(it)"
              />
            </td>
            <td class="mono">{{ it.address }}</td>
            <td>{{ TYPE_LABELS[it.type] }}</td>
            <td>
              <input
                class="mono"
                size="12"
                :value="values[it.id] ?? showValue(it.value, it.type, scan.hex && isInt(it.type))"
                :aria-label="`Value of ${it.address}`"
                @input="values[it.id] = ($event.target as HTMLInputElement).value"
                @change="commitValue(it)"
                @blur="delete values[it.id]"
              />
            </td>
            <td>
              <input
                type="checkbox"
                :checked="it.frozen"
                :aria-label="`Freeze ${it.address}`"
                @change="w.patch(it.id, { frozen: ($event.target as HTMLInputElement).checked })"
              />
            </td>
            <td><button type="button" @click="w.remove(it.id)">Remove</button></td>
          </tr>
        </tbody>
      </table>
    </div>
  </section>
</template>

<style scoped>
.watch {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}
p {
  margin: 0;
}
</style>
