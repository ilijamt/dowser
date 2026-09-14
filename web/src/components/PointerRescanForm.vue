<script setup lang="ts">
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputNumber from 'openvue/inputnumber'
import InputText from 'openvue/inputtext'
import Select from 'openvue/select'
import { TYPE_LABELS } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { usePointerStore } from '../stores/pointers'
import { usePending } from '../composables/pending'
import HelpNote from './HelpNote.vue'

// Keeps the paths that still lead to the value or address, e.g. after the game restarts.
const p = usePointerStore()
const daemon = useDaemonStore()
const { busy, run } = usePending()

const f = p.rescanForm
const RESCAN_BY = [
  { value: 'value', label: 'Value is' },
  { value: 'address', label: 'Leads to address' },
]

function rescan() {
  const v = f.input.trim()
  if (!v) return
  void run('rescan', () =>
    f.by === 'address' ? p.rescan({ address: v, seconds: f.keepChecking ? f.seconds : undefined }) : p.rescan({ value: v }),
  )
}
</script>

<template>
  <form class="form" @submit.prevent="rescan">
    <HelpNote lead="After a restart, keep only the paths that still find the value. Repeat until a few are left.">
      Attach to the new process after the game restarts (the paths stay), or rescan after the game reloads the
      object. Each rescan keeps only the paths that lead to the address, or to the value, now.
    </HelpNote>
    <div class="row">
      <div class="field">
        <label id="ps-by-label" for="ps-by">Keep paths whose</label>
        <Select v-model="f.by" input-id="ps-by" :options="RESCAN_BY" option-label="label" option-value="value" />
      </div>
      <div class="field">
        <label for="ps-want">{{ f.by === 'address' ? 'Address' : `Value (${TYPE_LABELS[p.type]})` }}</label>
        <InputText
          id="ps-want"
          v-model="f.input"
          class="mono"
          autocomplete="off"
          spellcheck="false"
          :placeholder="f.by === 'address' ? '0x…' : undefined"
        />
      </div>
      <div v-if="f.by === 'address'" class="keep">
        <label class="check">
          <Checkbox v-model="f.keepChecking" binary /> Keep checking for
        </label>
        <InputNumber
          v-model="f.seconds"
          :min="1"
          :max="300"
          suffix=" s"
          :disabled="!f.keepChecking"
          class="w-secs"
          aria-label="Seconds to keep checking"
        />
      </div>
      <Button
        type="submit"
        label="Rescan pointers"
        severity="secondary"
        outlined
        :disabled="!daemon.proc || daemon.running || !p.result?.count || !f.input.trim() || busy('rescan')"
      />
    </div>
    <HelpNote v-if="f.by === 'address' && f.keepChecking" lead="Drops every path that breaks even once while you play.">
      A game sometimes clears a link in the chain for a moment, so the paths that lead to the address the whole time
      are the reliable ones. Stop ends it early and keeps the paths that held until then.
    </HelpNote>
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
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.keep {
  display: inline-flex;
  align-items: center;
  gap: 0.5rem;
}
.w-secs :deep(input) {
  width: 5rem;
}
</style>
