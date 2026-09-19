<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputNumber from 'openvue/inputnumber'
import Message from 'openvue/message'
import SelectButton from 'openvue/selectbutton'
import type { CatchWhen, Reg, TraceItem, TraceKind } from '../api'
import { addressActions, can, closeTool, newScriptAt, viewCode } from '../actions'
import { count, isUserPointer, sentence } from '../format'
import { ask } from '../composables/ask'
import { usePending } from '../composables/pending'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import AddressButtons from './AddressButtons.vue'
import { useTraceStore } from '../stores/trace'
import { useWatchStore } from '../stores/watch'

const tr = useTraceStore()
const w = useWatchStore()
const { busy, run } = usePending()

// Watch again: same address and size, as writes or accesses (follows the last watch's kind).
const KINDS: { label: string; value: TraceKind }[] = [
  { label: 'Writes', value: 'write' },
  { label: 'Accesses', value: 'access' },
]
const againKind = ref<TraceKind>('write')
watch(
  () => tr.view?.kind,
  (k) => {
    if (k) againKind.value = k
  },
  { immediate: true },
)
const watchAgain = () => run('again', () => tr.again(againKind.value))

const fromName = (f: Frame) => f.static ?? f.address

// A variable that keeps this register's value every time the instruction runs, or only
// when it was called from the caller picked in its call stacks.
async function catchReg(it: TraceItem, reg: string) {
  const from = onlyFrom.value[it.address]
  const when: CatchWhen | null = from ? { what: from.at, value: from.static ?? from.address } : null
  const name = await ask({
    title: `Catch ${reg}`,
    label: 'Variable name',
    value: 'obj',
    ok: 'Catch',
    // Catch installs at once, so the dialog is the confirmation that the game's code gets patched.
    hint:
      `Patches the game's code at ${where(it)} to keep ${reg} each time the instruction runs` +
      (when ? ` when called from ${when.value} (the return address at ${when.what})` : '') +
      ', until you uninstall or detach. Name: a letter or _, then letters, digits or _.',
    pattern: '[A-Za-z_][A-Za-z0-9_]{0,31}',
  })
  if (!name) return
  await w.setCatch(name, where(it), reg, when)
  await w.installCatch(name)
}

// The caller a catch is limited to, per instruction.
type Frame = TraceItem['stacks'][number]['frames'][number]
const onlyFrom = ref<Record<string, Frame | null>>({})
function pickFrom(it: TraceItem, f: Frame) {
  onlyFrom.value[it.address] = onlyFrom.value[it.address]?.address === f.address ? null : f
}

const readsOnly = ref(false)
const open = ref<Record<string, boolean>>({})

const items = computed(() => {
  const all = tr.view?.items ?? []
  return readsOnly.value ? all.filter((it) => it.access === 'read') : all
})

const looksLikePointer = (r: Reg) => isUserPointer(BigInt(r.value))

/** Where the instruction is in the game: code a catcher's hook moved runs in its stub. */
const where = (it: TraceItem) => (it.moved ? (it.moved.static ?? it.moved.address) : (it.static ?? it.address))
</script>

<template>
  <section id="trace" class="card tr">
    <header class="toolbar">
      <h2>{{ tr.view?.kind === 'access' ? 'Find what accesses' : 'Find what writes' }}</h2>
      <span v-if="tr.view" class="mono muted">{{ tr.view.address }} ({{ tr.view.size }} bytes)</span>
      <span class="push"></span>
      <JobBar
        v-if="tr.running"
        kind="trace"
        label="Find what writes progress"
        :text="`${tr.left} s left, ${tr.view?.hits.toLocaleString() ?? 0} hits`"
        stop="trace"
        :bar="false"
      />
      <Button v-else-if="tr.view" label="Clear" size="small" text severity="secondary" @click="tr.clear()" />
      <Button
        label="Close"
        size="small"
        text
        severity="secondary"
        aria-label="Close find what writes"
        @click="closeTool('trace')"
      />
    </header>
    <div v-if="!tr.running" class="again">
      <label for="trace-seconds">Watch for</label>
      <InputNumber
        v-model="tr.seconds"
        input-id="trace-seconds"
        :min="1"
        :max="60"
        suffix=" s"
        size="small"
        class="w-secs"
        @keydown.enter="tr.view && watchAgain()"
      />
      <template v-if="tr.view">
        <SelectButton
          v-model="againKind"
          :options="KINDS"
          option-label="label"
          option-value="value"
          :allow-empty="false"
          size="small"
          aria-label="What to watch"
        />
        <Button label="Watch again" size="small" :disabled="busy('again')" @click="watchAgain" />
      </template>
    </div>
    <ErrorNote at="trace" />

    <HelpNote v-if="!tr.view" keep lead="Start it from an address list entry's menu or a byte in the memory viewer.">
      dowser watches the address with a hardware breakpoint for the seconds set above (1 to 60) and lists the instructions that touched
      it. The game keeps running; do whatever changes the value meanwhile.
    </HelpNote>
    <template v-else>
      <Message v-if="tr.view.error" severity="error" size="small">{{ sentence(tr.view.error) }}</Message>
      <p v-else-if="!tr.running" role="status" class="muted">
        {{ count(tr.view.hits, 'hit') }} from {{ count(tr.view.items.length, 'instruction') }}.
        <template v-if="tr.view.limited">Stopped at the hit limit.</template>
        <template v-if="!tr.view.hits">Nothing touched it; change the value in the game while it watches.</template>
      </p>
      <label v-if="tr.view.kind === 'access'" class="check">
        <Checkbox v-model="readsOnly" binary /> Reads only (find what reads)
      </label>

      <div v-if="items.length" class="table-scroll">
        <table class="hits">
          <thead>
            <tr>
              <th scope="col">Count</th>
              <th scope="col">Instruction</th>
              <th scope="col">Access</th>
              <th scope="col">Effective address</th>
              <th scope="col"><span class="sr-only">Details</span></th>
            </tr>
          </thead>
          <tbody>
            <template v-for="it in items" :key="it.address">
              <tr>
                <td class="mono num">{{ it.count.toLocaleString() }}</td>
                <td>
                  <div class="mono">{{ it.instruction ?? '(could not decode)' }}</div>
                  <small class="mono muted">{{ where(it) }}<template v-if="it.bytes"> · {{ it.bytes }}</template></small>
                  <div v-if="it.moved"><small class="muted">Ran in ${{ it.moved.var }}'s hook, at <span class="mono">{{ it.address }}</span></small></div>
                </td>
                <td>{{ it.access ?? '–' }}</td>
                <td class="mono">{{ it.effective ?? '–' }}</td>
                <td class="nowrap">
                  <Button
                    v-if="can.viewMemory"
                    label="View code"
                    :aria-label="`View code: ${where(it)}`"
                    size="small"
                    text
                    title="Show the code around this instruction in the memory viewer"
                    @click="viewCode(it.address)"
                  />
                  <Button
                    v-if="can.scripts"
                    label="New script here"
                    :aria-label="`New script here: ${where(it)}`"
                    size="small"
                    text
                    title="Open the script editor with a code cave at this instruction"
                    :disabled="busy(it.address)"
                    @click="run(it.address, () => newScriptAt(where(it), 'trace'))"
                  />
                  <Button
                    :label="open[it.address] ? 'Hide details' : 'Details'"
                    :title="'Registers and the code that called it'"
                    size="small"
                    text
                    :aria-expanded="!!open[it.address]"
                    @click="open[it.address] = !open[it.address]"
                  />
                </td>
              </tr>
              <tr v-if="open[it.address]" class="regs-row">
                <td colspan="5">
                  <p class="muted small">
                    Registers after the instruction ran (latest hit). One the instruction changed itself, like its own
                    base register, no longer holds the value it used.
                  </p>
                  <table class="regs mono">
                    <tbody>
                      <tr v-for="(r, i) in it.latest" :key="r.name">
                        <th scope="row">{{ r.name }}</th>
                        <td>{{ r.value }}</td>
                        <td class="muted">
                          <template v-if="it.first[i] && it.first[i].value !== r.value">first {{ it.first[i].value }}</template>
                        </td>
                        <td>
                          <template v-if="looksLikePointer(r) && r.name !== 'rip' && r.name !== 'rflags'">
                            <AddressButtons :actions="addressActions(r.value, 'int32', { only: ['view', 'pointers'] })" />
                            <Button
                              v-if="can.catch && it.instruction && !tr.running"
                              :label="r.name === it.register ? 'Catch (likely)' : 'Catch'"
                              size="small"
                              text
                              :title="
                                onlyFrom[it.address]
                                  ? `Hook this instruction and keep ${r.name} when called from ${onlyFrom[it.address]!.static ?? onlyFrom[it.address]!.address}`
                                  : `Hook this instruction and keep ${r.name} in a variable, every session`
                              "
                              @click="catchReg(it, r.name)"
                            />
                          </template>
                        </td>
                      </tr>
                    </tbody>
                  </table>
                  <h4 class="small sub">Called from</h4>
                  <p v-if="!it.stacks?.length" class="muted small">No return addresses found on the stack.</p>
                  <template v-else>
                    <p class="muted small">
                      Return addresses on the stack, innermost first: the code that called this one. Found by looking
                      for code addresses right after a call, so a stale one can slip in further down.
                    </p>
                    <ol v-for="(s, i) in it.stacks" :key="i" class="stack mono">
                      <li class="muted">{{ count(s.count, 'hit') }}</li>
                      <li v-for="f in s.frames" :key="f.address">
                        {{ fromName(f) }}
                        <Button
                          v-if="can.catch && it.instruction && !tr.running"
                          :label="onlyFrom[it.address]?.address === f.address ? 'Only from here: on' : 'Only from here'"
                          :aria-label="`Only from here: ${fromName(f)}`"
                          size="small"
                          text
                          :aria-pressed="onlyFrom[it.address]?.address === f.address"
                          :title="`Catch buttons above keep the register only when this caller's return address is at ${f.at}`"
                          @click="pickFrom(it, f)"
                        />
                      </li>
                    </ol>
                  </template>
                </td>
              </tr>
            </template>
          </tbody>
        </table>
      </div>
    </template>
  </section>
</template>

<style scoped>
.tr {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.push {
  flex: 1;
}
.again {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
.w-secs :deep(input) {
  width: 4.5rem;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.hits {
  width: 100%;
  border-collapse: collapse;
}
.hits th,
.hits td {
  text-align: left;
  padding: 0.35rem 0.5rem;
  border-bottom: 1px solid var(--p-content-border-color);
  vertical-align: top;
}
.num {
  text-align: right;
}
.regs {
  border-collapse: collapse;
  font-size: var(--text-meta);
}
.regs th,
.regs td {
  padding: 0.1rem 0.6rem 0.1rem 0;
  border: 0;
}
.small {
  font-size: var(--text-meta);
  margin: 0 0 0.5rem;
}
.sub {
  margin: 0.75rem 0 0.25rem;
  font-weight: 600;
}
.stack {
  list-style: none;
  margin: 0 0 0.5rem;
  padding: 0;
  font-size: var(--text-meta);
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}
</style>
