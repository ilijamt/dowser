<script setup lang="ts">
import { computed, watch } from 'vue'
import InputText from 'openvue/inputtext'
import Panel from 'openvue/panel'
import Select from 'openvue/select'
import type { Regions, Tri } from '../api'
import { useModulesStore } from '../stores/modules'

// A first scan's "Memory scan options": regions, an address range (or a module's) and fast scan.
export type FastScan = 'off' | 'alignment' | 'lastDigits'

const open = defineModel<boolean>('open', { required: true })
const regions = defineModel<Regions>('regions', { required: true })
const start = defineModel<string>('start', { required: true })
const end = defineModel<string>('end', { required: true })
const fast = defineModel<FastScan>('fast', { required: true })
const fastValue = defineModel<string>('fastValue', { required: true })
// Owned by ScanPanel: this card is unmounted after a first scan, start/end are not.
const moduleStart = defineModel<string>('module', { required: true })

const modules = useModulesStore()

const TRI: { value: Tri; label: string }[] = [
  { value: 'yes', label: 'Yes' },
  { value: 'no', label: 'No' },
  { value: 'any', label: 'Any' },
]
const FAST = [
  { value: 'off', label: 'Off' },
  { value: 'alignment', label: 'Alignment' },
  { value: 'lastDigits', label: 'Last digits' },
]

const moduleOptions = computed(() => [{ start: '', name: 'All memory' }, ...modules.list])

// Opening the options picks up modules loaded since.
watch(open, (o) => {
  if (!o) return
  moduleStart.value = ''
  void modules.refresh()
})

function pickModule() {
  const m = modules.list.find((x) => x.start === moduleStart.value)
  start.value = m?.start ?? ''
  end.value = m?.end ?? ''
}
</script>

<template>
  <Panel header="Memory scan options" toggleable :collapsed="!open" @update:collapsed="open = !$event">
    <div class="form">
      <div class="field">
        <label id="rw-label" for="rw">Writable</label>
        <Select v-model="regions.writable" input-id="rw" :options="TRI" option-label="label" option-value="value" />
      </div>
      <div class="field">
        <label id="rx-label" for="rx">Executable</label>
        <Select v-model="regions.executable" input-id="rx" :options="TRI" option-label="label" option-value="value" />
      </div>
      <div class="field">
        <label id="cow-label" for="cow">CopyOnWrite</label>
        <Select v-model="regions.copyOnWrite" input-id="cow" :options="TRI" option-label="label" option-value="value" />
      </div>
      <div v-if="modules.list.length" class="field">
        <label id="mod-label" for="mod">Module</label>
        <Select
          v-model="moduleStart"
          input-id="mod"
          :options="moduleOptions"
          option-label="name"
          option-value="start"
          filter
          filter-placeholder="Filter modules"
          class="w-mod"
          @change="pickModule"
        />
      </div>
      <div class="field">
        <label for="sa">Start address (hex)</label>
        <InputText id="sa" v-model="start" class="mono" size="14" placeholder="0x0" autocomplete="off" spellcheck="false" />
      </div>
      <div class="field">
        <label for="ea">End address (hex)</label>
        <InputText id="ea" v-model="end" class="mono" size="14" placeholder="0x7fffffffffff" autocomplete="off" spellcheck="false" />
      </div>
      <div class="field">
        <label id="fast-label" for="fast">Fast scan</label>
        <Select v-model="fast" input-id="fast" :options="FAST" option-label="label" option-value="value" />
      </div>
      <div v-if="fast !== 'off'" class="field">
        <label for="fv">{{ fast === 'alignment' ? 'Alignment (hex)' : 'Last digits (hex, 1-8)' }}</label>
        <InputText id="fv" v-model="fastValue" class="mono" size="10" required autocomplete="off" spellcheck="false" />
      </div>
    </div>
  </Panel>
</template>

<style scoped>
.form {
  display: flex;
  flex-wrap: wrap;
  align-items: end;
  gap: 0.75rem 1rem;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.w-mod {
  min-width: 16rem;
}
</style>
