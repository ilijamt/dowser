<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import Message from 'openvue/message'
import type { Reg, TraceItem } from '../api'
import { usePointerStore } from '../stores/pointers'
import { useTraceStore } from '../stores/trace'
import { useViewerStore } from '../stores/viewer'
import { useWatchStore } from '../stores/watch'

const tr = useTraceStore()
const viewer = useViewerStore()
const pointers = usePointerStore()
const w = useWatchStore()

// A variable that keeps this register's value every time the instruction runs.
async function catchReg(it: TraceItem, reg: string) {
  const name = window.prompt(`Name the variable that catches ${reg} at ${where(it)}`, 'obj')?.trim()
  if (!name) return
  await w.setCatch(name, where(it), reg)
  await w.installCatch(name)
}

const readsOnly = ref(false)
const open = ref<Record<string, boolean>>({})

const items = computed(() => {
  const all = tr.view?.items ?? []
  return readsOnly.value ? all.filter((it) => it.access === 'read') : all
})

// User-space addresses on x86-64 Linux; small numbers and kernel halves are not pointers.
const looksLikePointer = (r: Reg) => {
  const v = BigInt(r.value)
  return v >= 0x10000n && v < 0x8000_0000_0000n
}

function viewMemory(addr: string) {
  viewer.go(addr)
  document.getElementById('memory-viewer')?.scrollIntoView({ behavior: 'smooth' })
}

function findPointers(addr: string) {
  pointers.target(addr, 'int32')
  document.getElementById('pointer-scan')?.scrollIntoView({ behavior: 'smooth' })
}

const where = (it: TraceItem) => it.static ?? it.address
</script>

<template>
  <section id="trace" class="card tr">
    <header class="toolbar">
      <h2>{{ tr.view?.kind === 'access' ? 'Find what accesses' : 'Find what writes' }}</h2>
      <span v-if="tr.view" class="mono muted">{{ tr.view.address }} ({{ tr.view.size }} bytes)</span>
      <span class="push"></span>
      <template v-if="tr.running">
        <span role="status">{{ tr.left }} s left, {{ tr.view?.hits.toLocaleString() ?? 0 }} hits</span>
        <Button label="Stop" size="small" severity="danger" @click="tr.stop()" />
      </template>
      <Button v-else-if="tr.view" label="Clear" size="small" text severity="secondary" @click="tr.clear()" />
    </header>

    <p v-if="!tr.view" class="muted">
      Use <em>Find what writes</em> or <em>Find what accesses</em> on an address list entry or a byte in the memory
      viewer. dowser watches the address with a hardware breakpoint for a few seconds and lists the instructions that
      touched it. The game keeps running; do whatever changes the value meanwhile.
    </p>
    <template v-else>
      <Message v-if="tr.view.error" severity="error" size="small">{{ tr.view.error }}</Message>
      <p v-else-if="!tr.running" role="status" class="muted">
        {{ tr.view.hits.toLocaleString() }} hits from {{ tr.view.items.length }} instructions.
        <template v-if="tr.view.limited">Stopped at the hit limit.</template>
        <template v-if="!tr.view.hits">Nothing touched it; change the value in the game while it watches.</template>
      </p>
      <label v-if="tr.view.kind === 'access'" class="check">
        <Checkbox v-model="readsOnly" binary /> Reads only (find what reads)
      </label>

      <table v-if="items.length" class="hits">
        <thead>
          <tr>
            <th scope="col">Count</th>
            <th scope="col">Instruction</th>
            <th scope="col">Access</th>
            <th scope="col">Effective address</th>
            <th scope="col"><span class="sr-only">Registers</span></th>
          </tr>
        </thead>
        <tbody>
          <template v-for="it in items" :key="it.address">
            <tr>
              <td class="mono num">{{ it.count.toLocaleString() }}</td>
              <td>
                <div class="mono">{{ it.instruction ?? '(could not decode)' }}</div>
                <small class="mono muted">{{ where(it) }}<template v-if="it.bytes"> · {{ it.bytes }}</template></small>
              </td>
              <td>{{ it.access ?? '–' }}</td>
              <td class="mono">{{ it.effective ?? '–' }}</td>
              <td>
                <Button
                  :label="open[it.address] ? 'Hide registers' : 'Registers'"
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
                          <Button label="View memory" size="small" text @click="viewMemory(r.value)" />
                          <Button label="Find pointers" size="small" text @click="findPointers(r.value)" />
                          <Button
                            v-if="it.instruction && !tr.running"
                            label="Catch"
                            size="small"
                            text
                            :title="`Hook this instruction and keep ${r.name} in a variable, every session`"
                            @click="catchReg(it, r.name)"
                          />
                        </template>
                      </td>
                    </tr>
                  </tbody>
                </table>
              </td>
            </tr>
          </template>
        </tbody>
      </table>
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
  font-size: 0.85rem;
}
.regs th,
.regs td {
  padding: 0.1rem 0.6rem 0.1rem 0;
  border: 0;
}
.small {
  font-size: 0.85rem;
  margin: 0 0 0.5rem;
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}
</style>
