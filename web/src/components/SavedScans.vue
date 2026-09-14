<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Tag from 'openvue/tag'
import { useDaemonStore } from '../stores/daemon'
import { useScanStore } from '../stores/scan'

// Copies of this tab's results a later scan can compare with.
const scan = useScanStore()
const daemon = useDaemonStore()
const saveName = ref('')
const savedNames = computed(() => daemon.status?.saved ?? [])

async function save() {
  const n = saveName.value.trim()
  if (!n) return
  await scan.saveScan(n)
  if (savedNames.value.includes(n)) saveName.value = ''
}
</script>

<template>
  <form class="saved" aria-label="Saved scans" @submit.prevent="save">
    <div class="field">
      <label for="sn">Save these results as</label>
      <InputText id="sn" v-model="saveName" maxlength="40" size="12" autocomplete="off" placeholder="name" />
    </div>
    <Button type="submit" label="Save scan" severity="secondary" :disabled="scan.busy || !saveName.trim()" />
    <Tag v-for="n in savedNames" :key="n" severity="secondary" class="saved-tag">
      {{ n }}
      <button type="button" class="x" :aria-label="`Delete saved scan ${n}`" @click="scan.deleteSaved(n)">×</button>
    </Tag>
  </form>
</template>

<style scoped>
.saved {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.75rem 1rem;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: 0.85rem;
  color: var(--p-text-muted-color);
}
.saved-tag {
  gap: 0.25rem;
}
.x {
  border: 0;
  background: none;
  color: inherit;
  cursor: pointer;
  padding: 0 0.15rem;
  font: inherit;
}
</style>
