<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import Button from 'openvue/button'
import Menu from 'openvue/menu'
import type { MenuItem } from 'openvue/menuitem'
import InputText from 'openvue/inputtext'
import Select from 'openvue/select'
import SelectButton from 'openvue/selectbutton'
import { api, type CodeRow, type HookCode, type VarItem } from '../api'
import { can } from '../actions'
import { count, pointerExpr } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useSessionStore } from '../stores/session'
import { useToolsStore } from '../stores/tools'
import { useWatchStore } from '../stores/watch'
import { useGuard } from '../composables/guard'
import { overlayOpen } from '../composables/shortcuts'
import { refocus } from '../composables/refocus'
import HelpNote from './HelpNote.vue'

// Named bases ($hub) that address list entries start from: change one, and every entry
// that uses it follows.
const w = useWatchStore()
const daemon = useDaemonStore()
const name = ref('')
const base = ref('')
const offsets = ref('')
const editing = ref<string | null>(null)
const open = ref(false)
// Folded, the list shows only the heading and its count, so entries start higher; remembered.
const FOLDED_KEY = 'dowser.varsFolded'
const kept = ref(localStorage.getItem(FOLDED_KEY) === '1')
const folded = kept
function toggleFolded() {
  kept.value = !kept.value
  localStorage.setItem(FOLDED_KEY, kept.value ? '1' : '0')
}
// Installed catchers whose hook code is shown, asked for when shown (the polled list leaves it out).
const shown = ref(new Map<string, HookCode>())
async function toggleCode(n: string) {
  const s = new Map(shown.value)
  if (!s.delete(n)) {
    try {
      s.set(n, await api.catchHook(n))
    } catch (e) {
      useSessionStore().report(e, 'watch')
      return
    }
  }
  shown.value = s
}
watch(
  () => w.vars,
  (vars) => {
    const on = new Set(vars.filter((v) => v.catch?.installed).map((v) => v.name))
    if ([...shown.value.keys()].some((n) => !on.has(n)))
      shown.value = new Map([...shown.value].filter(([n]) => on.has(n)))
  },
)
const kind = ref<'location' | 'catch'>('location')
const code = ref('')
const register = ref('rax')
// Optional condition: store only when this register or stack slot holds the value.
const whenWhat = ref('')
const whenValue = ref('')
// Catcher definitions always show and stay editable; creating one needs the feature.
const KINDS = computed(() => [
  { value: 'location', label: 'Address', disabled: false },
  { value: 'catch', label: 'Catch a register', disabled: !can.catchers },
])
const REGISTERS = ['rax', 'rcx', 'rdx', 'rbx', 'rsp', 'rbp', 'rsi', 'rdi', 'r8', 'r9', 'r10', 'r11', 'r12', 'r13', 'r14', 'r15']

const expr = (v: VarItem) => {
  if (v.catch) {
    const c = v.catch
    return `${c.register} at ${c.code}` + (c.when ? ` when ${c.when.what} = ${c.when.value}` : '')
  }
  return pointerExpr(v.base, v.offsets)
}
// A long chain reads better as its base, then the offsets in order (as Cheat Engine's
// pointer dialog lists them); the bracket form stays in the tooltip.
const LONG_CHAIN = 3
const chain = (v: VarItem) => (!v.catch && v.offsets.length >= LONG_CHAIN ? v.offsets : null)
const where = (v: VarItem) => {
  if (v.address) return `→ ${v.address}`
  if (v.catch?.installed) return '→ waiting for the code to run'
  if (v.catch) return '→ not installed'
  return '→ ? (not resolved)'
}

// The button that opened the form, so Cancel and Esc hand focus back to it.
let opener: HTMLElement | null = null
const newButton = ref<{ $el: HTMLElement } | null>(null)
const table = ref<HTMLElement | null>(null)

function edit(v: VarItem | null) {
  opener = document.activeElement instanceof HTMLElement ? document.activeElement : null
  editing.value = v?.name ?? null
  name.value = v?.name ?? ''
  base.value = v?.base ?? ''
  offsets.value = v?.catch ? '' : (v?.offsets.join(' ') ?? '')
  kind.value = v?.catch ? 'catch' : 'location'
  code.value = v?.catch?.code ?? ''
  register.value = v?.catch?.register ?? 'rax'
  whenWhat.value = v?.catch?.when?.what ?? ''
  whenValue.value = v?.catch?.when?.value ?? ''
  open.value = true
}

function cancel() {
  open.value = false
  void nextTick(() => (opener?.isConnected ? opener : newButton.value?.$el)?.focus())
}

// Esc cancels, unless an open select list inside the form takes it.
function onEsc(e: KeyboardEvent) {
  if (e.defaultPrevented || overlayOpen()) return
  e.preventDefault()
  cancel()
}

async function save() {
  const n = name.value.trim()
  const when = whenWhat.value.trim() ? { what: whenWhat.value.trim(), value: whenValue.value.trim() } : null
  if (kind.value === 'catch') await w.setCatch(n, code.value.trim(), register.value, when)
  else await w.setVar(n, base.value.trim(), offsets.value.split(/[\s,]+/).filter(Boolean))
  if (w.vars.some((v) => v.name === n)) open.value = false
}

const { confirm, undoable } = useGuard()

// An installed catcher's hook comes out with it; Undo would have to patch the game again, so ask instead.
// The next variable's actions button takes the removed one's place, else the one before, else New variable.
async function removed(v: VarItem, at: number) {
  if (w.vars.some((x) => x.name === v.name)) return false
  await nextTick()
  const edits = [...(table.value?.querySelectorAll<HTMLElement>('.more') ?? [])]
  refocus([edits[at], edits[at - 1], newButton.value?.$el], '.p-confirmpopup')
  return true
}

function remove(e: Event | HTMLElement, v: VarItem) {
  const pid = daemon.proc?.pid
  const at = w.vars.findIndex((x) => x.name === v.name)
  if (v.catch?.installed) {
    confirm(e, `Remove $${v.name}? Its hook is taken out of the game's code.`, 'Remove', async () => {
      await w.deleteVar(v.name)
      await removed(v, at)
    })
    return
  }
  void w.deleteVar(v.name).then(async () => {
    if (await removed(v, at)) undoable(`Removed $${v.name}.`, () => w.restoreVar(v, pid))
  })
}

// Installing writes a jump into the game's code; a wrong address crashes the game, so ask.
function install(e: Event | HTMLElement, v: VarItem) {
  const c = v.catch
  if (!c) return
  confirm(
    e,
    `Install $${v.name}? This patches the game's code at ${c.code} to catch ${c.register}, until you uninstall, ` +
      'detach or the game exits. A wrong address can crash the game.',
    'Install',
    () => w.installCatch(v.name),
  )
}

// "Catch a register here" in another card (the disassembly): the form, filled with the code address and the
// register the instruction most likely means (still editable).
const tools = useToolsStore()
watch(
  () => tools.catchAt,
  (at) => {
    if (!at) return
    tools.catchAt = null
    edit(null)
    kind.value = 'catch'
    code.value = at.code
    if (at.register && REGISTERS.includes(at.register)) register.value = at.register
    void nextTick(() => {
      const el = document.getElementById('var-name')
      el?.scrollIntoView({ behavior: 'smooth', block: 'center' })
      el?.focus({ preventScroll: true })
    })
  },
)

// One menu for every variable's actions; confirmations open next to its "…" button.
const menu = ref<InstanceType<typeof Menu> | null>(null)
const menuFor = ref<VarItem | null>(null)
const menuAt = ref<HTMLElement | null>(null)
const menuOpen = ref(false)
function openMenu(e: Event, v: VarItem) {
  const m = menu.value
  if (!m) return
  if (menuOpen.value && menuFor.value?.name === v.name) return m.hide()
  menuFor.value = v
  menuAt.value = e.currentTarget as HTMLElement
  m.show(e, menuAt.value)
}
// A confirmation opened by the menu item's own click would take that click as one outside
// it and close at once, so it opens after the click is done.
const later = (f: (at: HTMLElement) => void, v: VarItem) =>
  setTimeout(() => {
    // The row's "…" button as it is when the confirmation opens.
    const sel = `.more[aria-label="Actions for $${CSS.escape(v.name)}"]`
    const at = table.value?.querySelector<HTMLElement>(sel)
    if (at) f(at)
  })
const menuItems = computed<MenuItem[]>(() => {
  const v = menuFor.value
  const at = menuAt.value
  if (!v || !at) return []
  const items: MenuItem[] = []
  if (can.catchers && v.catch)
    items.push(
      v.catch.installed
        ? { label: 'Uninstall', command: () => void w.uninstallCatch(v.name) }
        : { label: 'Install…', command: () => later((b) => install(b, v), v) },
    )
  if (v.catch?.installed)
    items.push({ label: shown.value.has(v.name) ? 'Hide code' : 'Show code', command: () => void toggleCode(v.name) })
  const n = used(v)
  items.push(
    {
      label: 'Edit…',
      command: () => {
        edit(v)
        opener = at
      },
    },
    { separator: true },
    {
      label: n ? `Remove (used by ${count(n, 'entry', 'entries')})` : 'Remove',
      class: 'danger',
      disabled: n > 0,
      command: () => later((b) => remove(b, v), v),
    },
  )
  return items
})

// Address (module+offset inside an image), bytes and instruction in aligned columns.
function lines(code: CodeRow[]) {
  const at = (l: CodeRow) => l.static ?? l.address
  const a = Math.max(...code.map((l) => at(l).length))
  const b = Math.max(...code.map((l) => l.bytes.length))
  return code.map((l) => `${at(l).padEnd(a)}  ${l.bytes.padEnd(b)}  ${l.text}`).join('\n')
}

function used(v: VarItem) {
  const ref = '$' + v.name
  // `$v`, `$v+0x10`, or a named path continuing it: `$v.field`, `$v[0]`.
  return w.items.filter((it) => it.base === ref || /^[+.[]/.test(it.base.slice(ref.length)) && it.base.startsWith(ref)).length
}
</script>

<template>
  <div class="vars">
    <div class="vhead">
      <h3 v-if="!w.vars.length">Variables</h3>
      <h3 v-else>
        <button
          type="button"
          class="fold"
          :aria-expanded="!folded"
          aria-controls="var-table"
          @click="toggleFolded()"
        >
          <span aria-hidden="true">{{ folded ? '▸' : '▾' }}</span> Variables
          <span class="muted count">{{ w.vars.length }}</span>
        </button>
      </h3>
      <Button ref="newButton" label="New variable" size="small" text @click="edit(null)" />
      <!-- With none defined, one quiet line beside the heading instead of a row of its own. -->
      <HelpNote v-if="!w.vars.length && !open" keep detached lead="Named bases, like $hub.">
        A variable names a base, like <code>$hub</code> for <code>[GameAssembly.dll+0x4a389a0]</code>. Entries
        written as <code>$hub+0x10c</code> follow it, so when the structure moves you change one variable.
      </HelpNote>
    </div>
    <div v-if="w.vars.length" v-show="!folded" id="var-table" class="table-scroll">
      <table ref="table" class="vt">
        <tbody>
          <template v-for="v in w.vars" :key="v.name">
          <tr>
            <th scope="row" class="mono name">{{ '$' + v.name }}</th>
            <td class="mono expr" :title="expr(v)">
              <template v-if="chain(v)">
                <span>{{ v.base }}</span>
                <span class="muted small offsets">
                  {{ chain(v)!.length }} offsets: {{ chain(v)!.join(' → ') }}
                </span>
              </template>
              <template v-else>{{ expr(v) }}</template>
            </td>
            <td class="mono nowrap where">{{ where(v) }}</td>
            <td class="muted small nowrap used">{{ count(used(v), 'entry', 'entries') }}</td>
            <td class="acts">
              <Button
                size="small"
                text
                severity="secondary"
                class="more"
                :aria-label="`Actions for $${v.name}`"
                aria-haspopup="menu"
                :aria-expanded="menuOpen && menuFor?.name === v.name"
                :title="v.catch ? 'Install, code, edit, remove' : 'Edit, remove'"
                @click="openMenu($event, v)"
              >
                <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
                  <circle cx="3" cy="8" r="1.5" />
                  <circle cx="8" cy="8" r="1.5" />
                  <circle cx="13" cy="8" r="1.5" />
                </svg>
              </Button>
            </td>
          </tr>
          <tr v-for="hook in shown.has(v.name) && v.catch ? [shown.get(v.name)!] : []" :key="`hook-${v.name}`" :id="`hook-${v.name}`">
            <td colspan="5">
              <div class="hook">
                <section>
                  <h4>Original at {{ v.catch?.code }}</h4>
                  <pre class="mono">{{ lines(hook.original) }}</pre>
                </section>
                <section>
                  <h4>Replaced with</h4>
                  <pre class="mono">{{ lines(hook.patch) }}</pre>
                </section>
                <section>
                  <h4>Stub ({{ v.catch?.register }} kept at {{ hook.slot }})</h4>
                  <pre class="mono">{{ lines(hook.stub) }}</pre>
                </section>
              </div>
            </td>
          </tr>
          </template>
        </tbody>
      </table>
    </div>
    <Menu
      ref="menu"
      :model="menuItems"
      popup
      :aria-label="menuFor ? `Actions for $${menuFor.name}` : undefined"
      class="row-menu"
      @show="menuOpen = true"
      @hide="menuOpen = false"
    />
    <form v-if="open" class="row" @submit.prevent="save" @keydown.esc="onEsc">
      <SelectButton v-model="kind" :options="KINDS" option-label="label" option-value="value" option-disabled="disabled" :allow-empty="false" size="small" class="kinds" />
      <div class="field">
        <label for="var-name">Name</label>
        <InputText
          id="var-name"
          v-model="name"
          class="mono w-name"
          size="small"
          required
          autocomplete="off"
          spellcheck="false"
          pattern="[A-Za-z_][A-Za-z0-9_]{0,31}"
          :disabled="editing !== null"
          placeholder="e.g. hub"
        />
      </div>
      <template v-if="kind === 'catch'">
        <div class="field">
          <label for="var-code">Code address</label>
          <InputText
            id="var-code"
            v-model="code"
            class="mono w-addr"
            size="small"
            required
            autocomplete="off"
            spellcheck="false"
            placeholder="Module.dll+0x…"
          />
        </div>
        <div class="field">
          <label id="var-reg-label" for="var-reg">Register</label>
          <Select v-model="register" input-id="var-reg" :options="REGISTERS" size="small" />
        </div>
        <div class="field">
          <label for="var-when">Only when</label>
          <InputText
            id="var-when"
            v-model="whenWhat"
            class="mono w-when"
            size="small"
            autocomplete="off"
            spellcheck="false"
            placeholder="e.g. [rsp+0x28] or rdx"
            aria-describedby="var-hint-catch"
          />
        </div>
        <div v-if="whenWhat.trim()" class="field">
          <label for="var-equals">Holds</label>
          <InputText
            id="var-equals"
            v-model="whenValue"
            class="mono w-addr"
            size="small"
            required
            autocomplete="off"
            spellcheck="false"
            placeholder="0x… or Module.dll+0x…"
          />
        </div>
      </template>
      <div v-if="kind === 'location'" class="field">
        <label for="var-base">Base</label>
        <InputText
          id="var-base"
          v-model="base"
          class="mono w-addr"
          size="small"
          required
          autocomplete="off"
          spellcheck="false"
          placeholder="0x… or Module.dll+0x…"
        />
      </div>
      <div v-if="kind === 'location'" class="field">
        <label for="var-offsets">Pointer offsets</label>
        <InputText
          id="var-offsets"
          v-model="offsets"
          class="mono w-offs"
          size="small"
          autocomplete="off"
          spellcheck="false"
          placeholder="e.g. 0x18 0x10"
          aria-describedby="var-hint"
        />
      </div>
      <Button
        type="submit"
        :label="editing ? 'Save' : 'Add'"
        size="small"
        :disabled="!name.trim() || !(kind === 'catch' ? code.trim() : base.trim())"
      />
      <Button type="button" label="Cancel" size="small" text severity="secondary" @click="cancel" />
      <small v-if="kind === 'location'" id="var-hint" class="muted hint">
        Offsets work like an entry's: <code>0</code> means "the address stored at the base". Leave them empty to use the
        base address itself.
      </small>
      <small v-else id="var-hint-catch" class="muted hint">
        A catcher hooks the instruction at the code address and keeps the register's value each time it runs, so the
        variable follows the game's object across restarts. Find the instruction with <em>Find what writes</em>. Install
        changes the game's code until you uninstall, detach or the game exits. <em>Only when</em> keeps it to one
        caller of shared code: the return address on the stack (Called from in Find what writes fills it in) or a
        register holding a value.
      </small>
    </form>
  </div>
</template>

<style scoped>
.vars {
  container: vars / inline-size;
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
}
.vhead {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.25rem 0.5rem;
}
.vhead > :deep(.detached) {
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
@media (pointer: coarse) {
  .fold {
    min-height: 40px;
  }
}
.vt {
  border-collapse: collapse;
}
.vt th,
.vt td {
  padding: 0.2rem 0.75rem 0.2rem 0;
  text-align: left;
  vertical-align: top;
}
/* Only the expression wraps; names, addresses, counts and buttons stay whole. */
.vt .name,
.vt .nowrap {
  white-space: nowrap;
}
/* The "…" button sits on the first line of text, like the name beside it. */
.vt .acts {
  width: 1px;
}
.vt .more {
  margin-block: -0.35rem;
}
.vt .expr {
  overflow-wrap: break-word;
  min-width: 14rem;
}
/* Narrow: each variable on two lines, its expression the whole width of the second. */
/* Narrow: name, where it points, its count and "…" on the first line (wrapping when they do
   not fit), the expression on its own line under them. */
@container vars (max-width: 56rem) {
  .vt,
  .vt tbody {
    display: block;
  }
  .vt tr {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0 0.75rem;
    padding: 0.3rem 0;
    border-bottom: 1px solid var(--p-content-border-color);
  }
  .vt .expr,
  .vt tr > td[colspan] {
    order: 1;
    flex-basis: 100%;
    min-width: 0;
  }
  .vt .acts {
    width: auto;
    margin-left: auto;
    align-self: center;
  }
  .vt .more {
    margin-block: -0.5rem;
  }
  .vt th,
  .vt td {
    padding: 0;
    min-width: 0;
  }
  .vt .name {
    white-space: normal;
    overflow-wrap: anywhere;
  }
}
.offsets {
  display: block;
}
.hook {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem 1.5rem;
  padding: 0.25rem 0 0.5rem;
}
.hook section {
  min-width: 0;
  max-width: 100%;
}
.hook h4 {
  margin: 0 0 0.25rem;
  font-size: var(--text-meta);
  font-weight: 600;
  color: var(--p-text-muted-color);
}
.hook pre {
  margin: 0;
  font-size: var(--text-meta);
  white-space: pre;
  overflow-x: auto;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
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
.kinds {
  flex-basis: 100%;
}
.w-name,
.w-offs {
  width: 9rem;
}
.w-when {
  width: 11rem;
  max-width: 100%;
}
.w-addr {
  width: 15rem;
  max-width: 100%;
}
.hint {
  flex-basis: 100%;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
</style>
