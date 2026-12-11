<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputNumber from 'openvue/inputnumber'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import { closeTool, patchBlocked } from '../actions'
import { count } from '../format'
import { usePending } from '../composables/pending'
import { useDaemonStore } from '../stores/daemon'
import { useSessionStore } from '../stores/session'
import { useSpeedhackStore } from '../stores/speedhack'

const sh = useSpeedhackStore()
const daemon = useDaemonStore()
const session = useSessionStore()
const { busy, run } = usePending()
const pending = computed(() => busy('speed') || busy('remove'))
const PRESETS = [0.5, 1, 2, 5]

const speed = ref<number | null>(1)
watch(
  () => sh.view?.speed,
  (v) => {
    if (v != null) speed.value = v
  },
  { immediate: true },
)
const view = computed(() => sh.view)
const unsupported = computed(() => view.value?.unsupported ?? null)
// Hooking (the first speed) patches code: refused while a job runs or the game is paused;
// a speed change after that is a memory write and always allowed.
const blocked = computed(() => (sh.installed ? null : patchBlocked()))
const canSet = computed(() => !!view.value && !unsupported.value && !blocked.value && !pending.value)
const hooked = computed(() => view.value?.hooks.filter((h) => h.installed).length ?? 0)

const set = (v: number | null) => {
  if (v == null || !canSet.value) return
  return run('speed', () => sh.setSpeed(Math.min(10, Math.max(0.1, v))))
}
const remove = () => run('remove', () => sh.remove())

const rate = (address: string) => {
  const r = sh.rates[address]
  return r == null ? '…' : r === 0 ? '0' : r < 10 ? r.toFixed(1) : Math.round(r).toLocaleString()
}
const quiet = (address: string) => sh.rates[address] === 0
const fmt = (v: number) => `${+v.toFixed(2)}×`
</script>

<template>
  <section id="speedhack" class="card sh" aria-labelledby="speedhack-heading">
    <header class="toolbar">
      <h2 id="speedhack-heading">Speedhack</h2>
      <span v-if="view?.installed" class="muted" role="status">
        {{ fmt(view.speed) }}, {{ count(hooked, 'function') }} hooked
      </span>
      <span class="push"></span>
      <Button
        label="Close"
        size="small"
        text
        severity="secondary"
        aria-label="Close speedhack"
        @click="closeTool('speedhack')"
      />
    </header>

    <p v-if="unsupported" class="muted">{{ unsupported[0]?.toUpperCase() + unsupported.slice(1) }}.</p>
    <template v-else-if="view">
      <div class="speed-row">
        <label for="sh-speed">Speed</label>
        <InputNumber
          v-model="speed"
          input-id="sh-speed"
          :min="0.1"
          :max="10"
          :step="0.1"
          :min-fraction-digits="0"
          :max-fraction-digits="2"
          suffix="×"
          size="small"
          class="w-speed"
          :disabled="!canSet"
          @keydown.enter="set(speed)"
        />
        <Button
          :label="view.installed ? 'Set speed' : 'Hook and set'"
          size="small"
          :disabled="!canSet || speed == null"
          @click="set(speed)"
        />
        <span class="presets" role="group" aria-label="Speed presets">
          <Button
            v-for="p in PRESETS"
            :key="p"
            :label="fmt(p)"
            :aria-label="`Speed ${fmt(p)}`"
            :aria-pressed="view.installed && view.speed === p"
            size="small"
            outlined
            :severity="view.installed && view.speed === p ? undefined : 'secondary'"
            :disabled="!canSet"
            @click="set(p)"
          />
        </span>
        <span class="push"></span>
        <Button
          v-if="view.installed"
          label="Remove hooks"
          size="small"
          text
          severity="secondary"
          :disabled="!!patchBlocked() || pending"
          :title="patchBlocked() ?? 'Back to speed 1, then the original code back in the game'"
          @click="remove"
        />
      </div>
      <small v-if="blocked" class="muted">{{ blocked }}</small>
      <ErrorNote at="speedhack" />
      <p v-if="view.ahead && session.errorAt !== 'speedhack'" class="muted note">
        The game's clock is ahead of real time (it ran faster). Taking the hooks out would turn it back, so they stay
        in the game at normal speed until it exits; a later attach takes them over.
      </p>
      <HelpNote lead="Runs the game's clocks faster or slower by hooking the Windows time functions it calls.">
        The first speed hooks every function below (all at once, with the game stopped for a moment); later changes are
        a write to dowser's page in the game. A game that times itself by something else (frames, audio) may not follow.
        Calls per second show which clocks the game reads: a hooked function with none is one it does not use.
      </HelpNote>

      <div class="table-scroll">
        <table class="hooks">
          <thead>
            <tr>
              <th scope="col">Function</th>
              <th scope="col" class="addr">Address</th>
              <th scope="col" class="num">Calls/s</th>
            </tr>
          </thead>
          <tbody>
            <tr v-for="h in view.hooks" :key="h.address" :class="{ muted: !h.installed || quiet(h.address) }">
              <td>
                <span :title="h.exports.join(', ')">{{ h.function }}</span>
                <small class="muted sub">{{ h.module }} · {{ h.clock }}</small>
              </td>
              <td class="mono addr" :title="h.address">{{ h.static ?? h.address }}</td>
              <td class="num">
                <template v-if="h.installed">{{ rate(h.address) }}</template>
                <span v-else-if="h.error" :title="h.error">not hooked: {{ h.error }}</span>
                <span v-else-if="view.installed">not hooked</span>
              </td>
            </tr>
          </tbody>
        </table>
      </div>
      <p v-if="view.covered.length" class="muted small">
        Follows a hooked one, so left alone:
        <span v-for="(c, i) in view.covered" :key="c.module + c.function"
          >{{ i ? ', ' : '' }}{{ c.function }} ({{ c.module }}, calls {{ c.via }})</span
        >.
      </p>
      <p v-if="view.missing.length" class="muted small">Not in this game: {{ view.missing.join(', ') }}.</p>
    </template>
    <p v-else-if="daemon.proc" class="muted">Loading…</p>
  </section>
</template>

<style scoped>
.sh {
  container-type: inline-size;
  display: flex;
  flex-direction: column;
  gap: 0.6rem;
}
.speed-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 0.5rem;
}
.presets {
  display: inline-flex;
  gap: 0.25rem;
}
.push {
  flex: 1;
}
.w-speed :deep(input) {
  width: 6rem;
}
.note,
.small {
  margin: 0;
  font-size: var(--text-meta);
}
.hooks {
  width: 100%;
  border-collapse: collapse;
}
.hooks th,
.hooks td {
  text-align: left;
  padding: 0.3rem 0.5rem;
  border-bottom: 1px solid var(--p-content-border-color);
}
.hooks .num {
  text-align: right;
}
.sub {
  display: block;
  font-size: var(--text-meta);
}
@container (max-width: 30rem) {
  .addr {
    display: none;
  }
}
</style>
