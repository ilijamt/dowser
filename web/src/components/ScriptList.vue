<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import Button from 'openvue/button'
import Dialog from 'openvue/dialog'
import Menu from 'openvue/menu'
import type { MenuItem } from 'openvue/menuitem'
import ToggleSwitch from 'openvue/toggleswitch'
import {
  api,
  ApiError,
  type ScriptCheck as CheckResult,
  type ScriptItem,
  type ScriptTemplate,
  type ScriptWrite,
} from '../api'
import { patchBlocked } from '../actions'
import { codeLines, count } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useSessionStore } from '../stores/session'
import { useToolsStore } from '../stores/tools'
import { useWatchStore } from '../stores/watch'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { refocus } from '../composables/refocus'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import ScriptCheck from './ScriptCheck.vue'
import ScriptEditor from './ScriptEditor.vue'

// Auto Assembler scripts, the address list's own and those of imported tables: written,
// checked, enabled (asking first, with what it will write) and disabled (at once: it restores).
const w = useWatchStore()
const daemon = useDaemonStore()
const session = useSessionStore()
const { confirm, undoable } = useGuard()
const { busy, run } = usePending()

// Folded, the section shows only its heading and count; remembered.
const FOLDED_KEY = 'dowser.scriptsFolded'
const folded = ref(localStorage.getItem(FOLDED_KEY) === '1')
function toggleFolded() {
  folded.value = !folded.value
  localStorage.setItem(FOLDED_KEY, folded.value ? '1' : '0')
}

/** Why the switches are off now (a job runs, the game is paused), or null. */
const blocked = computed(patchBlocked)

const list = ref<HTMLElement | null>(null)
const newButton = ref<{ $el: HTMLElement } | null>(null)
const moreButton = (name: string) =>
  list.value?.querySelector<HTMLElement>(`.more[aria-label="Actions for script ${CSS.escape(name)}"]`) ?? null

// The editor: a new script (null, maybe from a draft) or an existing one.
const editorOpen = ref(false)
const editorFor = ref<string | null>(null)
const draft = ref<ScriptTemplate | null>(null)
let editorOpener: HTMLElement | null = null
function edit(name: string | null, from: ScriptTemplate | null = null) {
  editorOpener = document.activeElement instanceof HTMLElement ? document.activeElement : null
  editorFor.value = name
  draft.value = from
  editorOpen.value = true
}

// "New script here" in another card: the section unfolds and the editor opens with the template;
// closing it returns the focus to that card's button.
const tools = useToolsStore()
watch(
  () => tools.script,
  (t) => {
    if (!t) return
    tools.script = null
    if (folded.value) toggleFolded()
    edit(null, t)
  },
)
watch(editorOpen, (open) => {
  if (!open) void nextTick(() => refocus([editorOpener, newButton.value?.$el]))
})

// Check results shown under their script, and enabled scripts' code (asked for when shown).
const checks = ref(new Map<string, { result: CheckResult | null; error: string | null }>())
const codes = ref(new Map<string, ScriptWrite[]>())
watch(
  () => w.scripts,
  (scripts) => {
    const names = new Set(scripts.map((s) => s.name))
    const on = new Set(scripts.filter((s) => s.enabled).map((s) => s.name))
    if ([...checks.value.keys()].some((n) => !names.has(n)))
      checks.value = new Map([...checks.value].filter(([n]) => names.has(n)))
    if ([...codes.value.keys()].some((n) => !on.has(n)))
      codes.value = new Map([...codes.value].filter(([n]) => on.has(n)))
  },
)

async function check(s: ScriptItem) {
  let shown: { result: CheckResult | null; error: string | null }
  try {
    shown = { result: await api.checkScript(s.name), error: null }
  } catch (e) {
    if (!(e instanceof ApiError) || e.status !== 400) return session.report(e, 'scripts')
    shown = { result: null, error: e.message }
  }
  checks.value = new Map(checks.value).set(s.name, shown)
  await w.load()
}
function closeCheck(name: string) {
  const m = new Map(checks.value)
  m.delete(name)
  checks.value = m
  void nextTick(() => moreButton(name)?.focus())
}

async function toggleCode(name: string) {
  const m = new Map(codes.value)
  if (!m.delete(name)) {
    try {
      m.set(name, await api.scriptCode(name))
    } catch (e) {
      return session.report(e, 'scripts')
    }
  }
  codes.value = m
}

// Enabling writes into the game's code: its check first, shown in a dialog to accept.
const asking = ref<{ name: string; result: CheckResult } | null>(null)
const askOpen = ref(false)
let askOpener: HTMLElement | null = null
function enable(s: ScriptItem, at: HTMLElement | null) {
  void run(s.name, async () => {
    try {
      const result = await api.checkScript(s.name)
      askOpener = at
      asking.value = { name: s.name, result }
      askOpen.value = true
    } catch (e) {
      // A script error is kept as the script's error, shown in its row.
      if (!(e instanceof ApiError) || e.status !== 400) session.report(e, 'scripts')
      await w.load()
    }
  })
}
function accept() {
  const name = asking.value?.name
  askOpen.value = false
  if (name) void run(name, () => w.enableScript(name))
}
watch(askOpen, (open) => {
  if (!open) void nextTick(() => refocus([askOpener]))
})

function toggle(s: ScriptItem, on: boolean) {
  const input = list.value?.querySelector<HTMLElement>(`input[aria-label="Enable script: ${CSS.escape(s.name)}"]`)
  if (on) enable(s, input ?? null)
  else void run(s.name, () => w.disableScript(s.name))
}

// Disabled, a script goes at once with Undo (its text is kept for it); enabled, it is disabled
// first, which writes the game's code, so that asks.
async function removed(name: string, at: number) {
  if (w.scripts.some((x) => x.name === name)) return false
  await nextTick()
  const rest = [...(list.value?.querySelectorAll<HTMLElement>('.more') ?? [])]
  refocus([rest[at], rest[at - 1], newButton.value?.$el], '.p-confirmpopup, .row-menu')
  return true
}
function remove(s: ScriptItem, at: HTMLElement) {
  const pid = daemon.proc?.pid
  const place = w.scripts.findIndex((x) => x.name === s.name)
  if (s.enabled) {
    confirm(at, `Delete ${s.name}? It is disabled first, which puts the game's code back.`, 'Delete', async () => {
      await w.disableScript(s.name)
      if (w.scripts.find((x) => x.name === s.name)?.enabled) return
      await w.deleteScript(s.name)
      await removed(s.name, place)
    })
    return
  }
  void run(s.name, async () => {
    let text: string
    try {
      text = await api.scriptText(s.name)
    } catch (e) {
      return session.report(e, 'scripts')
    }
    await w.deleteScript(s.name)
    if (await removed(s.name, place)) undoable(`Deleted script ${s.name}.`, () => w.restoreScript(s.name, text, pid))
  })
}

// One menu for every script's actions; a confirmation opens next to the row's "…" button.
const menu = ref<InstanceType<typeof Menu> | null>(null)
const menuFor = ref<ScriptItem | null>(null)
const menuOpen = ref(false)
function openMenu(e: Event, s: ScriptItem) {
  const m = menu.value
  if (!m) return
  if (menuOpen.value && menuFor.value?.name === s.name) return m.hide()
  menuFor.value = s
  m.show(e, e.currentTarget as HTMLElement)
}
// A confirmation opened by the menu item's own click would take that click as one outside it.
const later = (s: ScriptItem, f: (at: HTMLElement) => void) =>
  setTimeout(() => {
    const at = moreButton(s.name)
    if (at) f(at)
  })
const menuItems = computed<MenuItem[]>(() => {
  const s = menuFor.value
  if (!s) return []
  const items: MenuItem[] = [
    { label: 'Edit…', command: () => edit(s.name) },
    { label: checks.value.has(s.name) ? 'Check again' : 'Check', command: () => void check(s) },
  ]
  if (s.enabled) items.push({ label: codes.value.has(s.name) ? 'Hide code' : 'Show code', command: () => void toggleCode(s.name) })
  items.push(
    { separator: true },
    {
      label: s.enabled ? 'Delete…' : 'Delete',
      class: 'danger',
      disabled: busy(s.name) || (s.enabled && !!blocked.value),
      command: () => later(s, (at) => remove(s, at)),
    },
  )
  return items
})

const status = (s: ScriptItem) => {
  if (!s.enabled) return ''
  const parts = [`on, ${count(s.writes.length, 'write')}`]
  if (s.symbols.length) parts.push(s.symbols.map((n) => '$' + n).join(', '))
  return parts.join('; ')
}
</script>

<template>
  <div class="scripts">
    <div class="shead">
      <h3 v-if="!w.scripts.length">Scripts</h3>
      <h3 v-else>
        <button type="button" class="fold" :aria-expanded="!folded" aria-controls="script-list" @click="toggleFolded()">
          <span aria-hidden="true">{{ folded ? '▸' : '▾' }}</span> Scripts
          <span class="muted count">{{ w.scripts.length }}</span>
        </button>
      </h3>
      <Button ref="newButton" label="New script" size="small" text @click="edit(null)" />
      <HelpNote v-if="!w.scripts.length" keep detached lead="Auto Assembler scripts, as in Cheat Engine tables.">
        A script changes the game's code while it is enabled: a code cave that jumps to new code and back, or bytes
        written over an instruction. Enable shows what it will write and asks first; Disable puts the game's code back.
        Scripts from an imported Cheat Engine table show here too, never run until you enable one.
      </HelpNote>
    </div>
    <ErrorNote at="scripts" />
    <template v-if="w.scripts.length">
      <p v-show="!folded && blocked" id="scripts-blocked" class="muted small">{{ blocked }}</p>
      <ul v-show="!folded" id="script-list" ref="list" class="list">
        <li v-for="s in w.scripts" :key="s.name">
          <div class="row">
            <span class="switch" :title="blocked ?? undefined">
              <ToggleSwitch
                :model-value="s.enabled"
                :aria-label="`Enable script: ${s.name}`"
                :disabled="!!blocked || busy(s.name)"
                :pt="{ input: { 'aria-describedby': blocked ? 'scripts-blocked' : undefined } }"
                @update:model-value="toggle(s, $event)"
              />
            </span>
            <button type="button" class="name mono" :title="'Edit ' + s.name" @click="edit(s.name)">
              <span class="visually-hidden">Edit script: </span>{{ s.name }}
            </button>
            <span v-if="status(s)" class="muted small mono">{{ status(s) }}</span>
            <Button
              size="small"
              text
              severity="secondary"
              class="more"
              :aria-label="`Actions for script ${s.name}`"
              aria-haspopup="menu"
              :aria-expanded="menuOpen && menuFor?.name === s.name"
              title="Edit, check, code, delete"
              @click="openMenu($event, s)"
            >
              <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
                <circle cx="3" cy="8" r="1.5" />
                <circle cx="8" cy="8" r="1.5" />
                <circle cx="13" cy="8" r="1.5" />
              </svg>
            </Button>
            <p v-if="s.error" class="err small">{{ s.error }}</p>
          </div>
          <div v-if="checks.has(s.name)" class="panel">
            <div class="phead">
              <h4>Check of {{ s.name }}</h4>
              <Button label="Close" size="small" text severity="secondary" @click="closeCheck(s.name)" />
            </div>
            <ScriptCheck :result="checks.get(s.name)!.result" :error="checks.get(s.name)!.error" />
          </div>
          <div v-if="codes.has(s.name)" class="panel code">
            <section v-for="c in codes.get(s.name)" :key="c.address">
              <h4 v-if="c.original.length">
                At {{ c.static ?? c.address }}<span v-if="c.static" class="muted"> ({{ c.address }})</span>
              </h4>
              <h4 v-else>Allocated at {{ c.address }}</h4>
              <div class="pair">
                <div v-if="c.original.length">
                  <h5>Original</h5>
                  <pre class="mono">{{ codeLines(c.original) }}</pre>
                </div>
                <div>
                  <h5>{{ c.original.length ? 'Replaced with' : 'Written' }}</h5>
                  <pre class="mono">{{ codeLines(c.new) }}</pre>
                </div>
              </div>
            </section>
          </div>
        </li>
      </ul>
    </template>
    <Menu
      ref="menu"
      :model="menuItems"
      popup
      :aria-label="menuFor ? `Actions for script ${menuFor.name}` : undefined"
      class="row-menu"
      @show="menuOpen = true"
      @hide="menuOpen = false"
    />
    <ScriptEditor v-model:visible="editorOpen" :name="editorFor" :draft="draft" />
    <Dialog
      v-model:visible="askOpen"
      modal
      :header="asking ? `Enable ${asking.name}?` : ''"
      class="enable-ask"
      :draggable="false"
    >
      <div v-if="asking" class="ask">
        <p>
          This writes into the game's code until you disable it, detach or the game exits. A wrong script can crash the
          game.
        </p>
        <ScriptCheck :result="asking.result" />
        <div class="buttons">
          <Button type="button" label="Cancel" severity="secondary" text autofocus @click="askOpen = false" />
          <Button type="button" label="Enable" severity="danger" @click="accept" />
        </div>
      </div>
    </Dialog>
  </div>
</template>

<style scoped>
.scripts {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}
.shead {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.25rem 0.5rem;
}
.shead > :deep(.detached) {
  flex-basis: 100%;
}
h3 {
  margin: 0;
  font-size: var(--text-h3);
}
.fold {
  border: 0;
  padding: 0;
  background: none;
  font: inherit;
  color: inherit;
  cursor: pointer;
}
.count {
  font-weight: 400;
}
.list {
  list-style: none;
  margin: 0;
  padding: 0;
}
.list > li {
  padding: 0.2rem 0;
  min-width: 0;
}
.list > li + li {
  border-top: 1px solid var(--p-content-border-color);
}
.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.25rem 0.75rem;
}
.switch {
  display: inline-flex;
}
.name {
  border: 0;
  padding: 0;
  background: none;
  font: inherit;
  color: inherit;
  cursor: pointer;
  text-align: left;
  overflow-wrap: anywhere;
}
.name:hover {
  text-decoration: underline;
}
.more {
  margin-left: auto;
  margin-block: -0.35rem;
}
.err {
  flex-basis: 100%;
  margin: 0;
  color: var(--danger-text);
  white-space: pre-wrap;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
.panel {
  padding: 0.25rem 0 0.5rem;
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 0.4rem;
  min-width: 0;
  overflow-wrap: anywhere;
}
.phead {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}
.panel h4 {
  margin: 0;
  font-size: var(--text-meta);
  font-weight: 600;
}
.panel h5 {
  margin: 0 0 0.15rem;
  font-size: var(--text-meta);
  font-weight: 400;
  color: var(--p-text-muted-color);
}
.pair {
  display: flex;
  flex-wrap: wrap;
  gap: 0.25rem 1.5rem;
}
.pair > div {
  min-width: 0;
  max-width: 100%;
}
.panel pre {
  margin: 0;
  font-size: var(--text-meta);
  white-space: pre;
  overflow-x: auto;
}
.ask {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 0.75rem;
  width: min(44rem, calc(100vw - 4rem));
}
.ask p {
  margin: 0;
}
.buttons {
  display: flex;
  justify-content: flex-end;
  gap: 0.5rem;
}
@media (pointer: coarse) {
  .fold,
  .name {
    min-height: 40px;
  }
}
</style>
