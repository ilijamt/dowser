<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputNumber from 'openvue/inputnumber'
import InputText from 'openvue/inputtext'
import Select from 'openvue/select'
import { parseHex, typeOptions } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useModulesStore } from '../stores/modules'
import { usePointerStore } from '../stores/pointers'

// The pointer scan's form: the address, where paths may start and the search limits.
/** Why the form was not sent; shown by the panel. */
const error = defineModel<string>('error', { required: true })

const p = usePointerStore()
const daemon = useDaemonStore()
const modules = useModulesStore()

const maxDepth = ref(5)
const maxOffset = ref('1000')
const maxResults = ref(100000)
const module = ref('')
const negative = ref(false)
const aligned = ref(true)

const TYPES = typeOptions()
const moduleOptions = computed(() => [
  { name: '', label: 'Any module' },
  ...modules.peModules.map((m) => ({ name: m.name, label: m.name })),
])

watch(
  () => daemon.proc?.pid,
  () => (module.value = ''),
)

function submit() {
  error.value = ''
  const off = Number(parseHex(maxOffset.value) ?? 0)
  if (!(off > 0)) {
    error.value = 'The largest offset must be a hex number like 1000.'
    return
  }
  void p.start({
    maxDepth: maxDepth.value,
    maxOffset: off,
    maxResults: maxResults.value,
    module: module.value || undefined,
    negative: negative.value,
    aligned: aligned.value,
  })
}
</script>

<template>
  <form class="form" @submit.prevent="submit">
    <div class="row">
      <div class="field">
        <label for="ps-addr">Address</label>
        <InputText
          id="ps-addr"
          v-model="p.address"
          class="mono"
          required
          autocomplete="off"
          spellcheck="false"
          placeholder="0x2d3f0d528"
        />
      </div>
      <div class="field">
        <label for="ps-type">Value type</label>
        <Select v-model="p.type" input-id="ps-type" :options="TYPES" option-label="label" option-value="value" />
      </div>
      <div class="field">
        <label for="ps-module">Starting in</label>
        <Select
          v-model="module"
          input-id="ps-module"
          :options="moduleOptions"
          option-label="label"
          option-value="name"
          placeholder="Any module"
          filter
          @show="modules.ensure()"
        />
      </div>
    </div>
    <div class="row">
      <div class="field">
        <label for="ps-depth">Most pointers in a chain</label>
        <InputNumber v-model="maxDepth" input-id="ps-depth" :min="1" :max="10" show-buttons :use-grouping="false" />
      </div>
      <div class="field">
        <label for="ps-off">Largest offset (hex)</label>
        <InputText id="ps-off" v-model="maxOffset" class="mono w-off" autocomplete="off" spellcheck="false" />
      </div>
      <div class="field">
        <label for="ps-max">Stop after</label>
        <InputNumber v-model="maxResults" input-id="ps-max" :min="1" :max="1000000" suffix=" paths" />
      </div>
    </div>
    <div class="row checks">
      <label class="check"><Checkbox v-model="aligned" binary /> Offsets are multiples of 4</label>
      <label class="check"><Checkbox v-model="negative" binary /> Allow negative offsets</label>
    </div>
    <div class="row">
      <Button type="submit" label="Scan for pointers" :disabled="!daemon.proc || daemon.running" />
      <Button type="button" label="Stop" severity="danger" outlined :disabled="!p.running" @click="p.stop()" />
      <Button
        type="button"
        label="Clear"
        severity="secondary"
        outlined
        :disabled="p.running || !p.result"
        @click="p.clear()"
      />
    </div>
  </form>
</template>

<style scoped>
.form {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
  align-items: end;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: 0.85rem;
  color: var(--p-text-muted-color);
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.w-off {
  width: 8rem;
}
</style>
