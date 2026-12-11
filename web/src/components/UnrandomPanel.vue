<script setup lang="ts">
import { computed } from 'vue'
import { storeToRefs } from 'pinia'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputNumber from 'openvue/inputnumber'
import Message from 'openvue/message'
import Slider from 'openvue/slider'
import ToggleSwitch from 'openvue/toggleswitch'
import type { UnrandomTarget } from '../api'
import { closeTool, patchBlocked } from '../actions'
import { count } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useUnrandomStore } from '../stores/unrandom'
import { usePending } from '../composables/pending'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'

// The unrandomizer: the game's random number functions, each switched on and off on its own,
// returning one value (a position in each call's range) or counting up. The daemon finds them
// by name (IL2CPP methods of Unity, .NET and Photon Quantum; the C runtime's exports) and
// counts their calls, so the card shows which ones the game uses while it rolls.
const daemon = useDaemonStore()
const { busy, run } = usePending()

const ur = useUnrandomStore()
const { targets, unityError, loadError, loaded, percent, counting, rates } = storeToRefs(ur)

const blocked = computed(patchBlocked)
const hooked = computed(() => targets.value.filter((t) => t.installed).length)

const SOURCES: { kind: UnrandomTarget['kind']; title: string }[] = [
  { kind: 'unity', title: 'Unity IL2CPP' },
  { kind: 'quantum', title: 'Photon Quantum' },
  { kind: 'crt', title: 'C runtime' },
]
const groups = computed(() =>
  SOURCES.map((s) => ({ ...s, targets: targets.value.filter((t) => t.kind === s.kind) })).filter(
    (g) => g.targets.length,
  ),
)
const quantum = computed(() => targets.value.some((t) => t.kind === 'quantum'))

function toggle(t: UnrandomTarget, on: boolean) {
  void run(t.id, () => ur.toggle(t.id, on))
}

// What Random.Range(1, 7) returns now, as the stub works it out: an example of the setting.
const example = computed(() => {
  const call = quantum.value ? 'RNGSession.Next(1, 7)' : 'Random.Range(1, 7)'
  if (counting.value) return `${call} returns 1, 2, 3, 4, 5, 6, then 1 again`
  const q = Math.min(2 ** 32 - 1, Math.round((percent.value / 100) * 2 ** 32))
  const die = 1 + Math.floor((q * 6) / 2 ** 32)
  if (quantum.value) return `${call} returns ${die}`
  return `${call} returns ${die}, Random.value ${(percent.value / 100).toFixed(2)}`
})

function rate(t: UnrandomTarget): string {
  if (!t.installed) return ''
  const r = rates.value[t.id]
  if (r === undefined) return t.calls ? `${count(t.calls, 'call')}` : ''
  if (r === 0) return t.calls ? 'no calls now' : 'no calls yet'
  return `${r < 10 ? r.toFixed(1) : Math.round(r).toLocaleString()} calls/s`
}
</script>

<template>
  <section id="unrandomizer" class="card ur" aria-labelledby="ur-title">
    <header class="toolbar">
      <h2 id="ur-title">Unrandomizer</h2>
      <span v-if="hooked" class="muted small">{{ hooked }} switched on</span>
      <span class="push"></span>
      <Button label="Refresh" size="small" text severity="secondary" :disabled="!daemon.proc" @click="ur.load()" />
      <Button label="Close" size="small" text severity="secondary" aria-label="Close Unrandomizer" @click="closeTool('unrandom')" />
    </header>
    <HelpNote lead="Makes the game's random number calls return the value you choose.">
      Switch on one function at a time and watch what changes when the game rolls (loot, critical hits, shop
      offers): a game may use the same function for an animation's jitter or an enemy's choice too. Calls per
      second show which functions the game uses. A call that stays at none while the game rolls is not used for
      that roll, or the game's code has the function built into its callers, which no hook reaches. A fixed value
      can hang a game that rerolls until it gets a different number; Count up avoids most of that, and switching
      the function off ends it at its next call. Levels or loot generated meanwhile may be broken and kept in a
      save: back up your saves first. Online play and replays go out of step; Photon Quantum's functions are for
      offline play only, since every player of a session must draw the same numbers.
    </HelpNote>
    <Message v-if="loadError" severity="warn" :closable="false">{{ loadError }}</Message>
    <Message v-else-if="unityError && !targets.length" severity="secondary" :closable="false">
      No random number functions found: {{ unityError }}. The unrandomizer finds them by name in Unity IL2CPP
      games, and the C runtime's rand where the game maps it.
    </Message>
    <ErrorNote at="unrandom" />

    <template v-if="targets.length">
      <fieldset class="value">
        <legend>Value</legend>
        <div class="row">
          <span class="muted small" aria-hidden="true">Lowest</span>
          <Slider
            v-model="percent"
            class="slider"
            :min="0"
            :max="100"
            :step="1"
            :disabled="counting"
            aria-label="Position in the range, lowest to highest"
            @update:model-value="ur.sendValue()"
          />
          <span class="muted small" aria-hidden="true">Highest</span>
          <div class="field">
            <label id="ur-pos-label" for="ur-pos">Position in the range</label>
            <InputNumber
              v-model="percent"
              input-id="ur-pos"
              suffix="%"
              :min="0"
              :max="100"
              :max-fraction-digits="2"
              :disabled="counting"
              class="w-pos"
              @update:model-value="ur.sendValue()"
            />
          </div>
          <div class="check">
            <Checkbox v-model="counting" input-id="ur-count" binary @update:model-value="ur.sendValue()" />
            <label for="ur-count">Count up</label>
          </div>
        </div>
        <p class="muted small">{{ example }}. Changes apply from the next call.</p>
      </fieldset>

      <p v-if="blocked" id="ur-blocked" class="muted small">{{ blocked }}</p>
      <template v-for="g in groups" :key="g.kind">
        <h3 class="group">{{ g.title }}</h3>
        <ul class="list">
          <li v-for="t in g.targets" :key="t.id">
            <span class="switch" :title="blocked ?? t.error ?? undefined">
              <ToggleSwitch
                :model-value="t.installed"
                :aria-label="`Unrandomize ${t.name}`"
                :disabled="!!blocked || busy(t.id) || (!!t.error && !t.installed)"
                :pt="{ input: { 'aria-describedby': blocked ? 'ur-blocked' : undefined } }"
                @update:model-value="toggle(t, $event)"
              />
            </span>
            <span class="what">
              <span class="mono">{{ t.name }}</span>
              <span class="muted small">{{ t.range }}<template v-if="t.static ?? t.address"> · <span class="mono">{{ t.static ?? t.address }}</span></template></span>
              <span v-if="t.error" class="muted small">{{ t.error }}</span>
            </span>
            <span class="rate small" :class="{ muted: !rates[t.id] }">{{ rate(t) }}</span>
          </li>
        </ul>
      </template>
    </template>
    <p v-else-if="loaded && !unityError" class="muted small">This game has none of the functions the unrandomizer knows.</p>
  </section>
</template>

<style scoped>
.value {
  border: 0;
  margin: 0.5rem 0 0;
  padding: 0;
  min-width: 0;
}
legend {
  font-weight: 600;
  padding: 0;
  margin-bottom: 0.25rem;
}
.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem 0.75rem;
}
.slider {
  flex: 1 1 10rem;
  min-width: 8rem;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 0.125rem;
}
.w-pos :deep(input) {
  width: 6rem;
}
.check {
  display: flex;
  align-items: center;
  gap: 0.375rem;
}
.group {
  font-size: var(--text-meta);
  margin: 0.75rem 0 0.25rem;
}
.list {
  list-style: none;
  margin: 0;
  padding: 0;
}
.list li {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  align-items: center;
  gap: 0.75rem;
  padding: 0.375rem 0;
  border-top: 1px solid var(--p-content-border-color);
}
.what {
  display: flex;
  flex-direction: column;
  min-width: 0;
  overflow-wrap: anywhere;
}
.rate {
  white-space: nowrap;
  font-variant-numeric: tabular-nums;
}
</style>
