<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Select from 'openvue/select'
import SelectButton from 'openvue/selectbutton'
import type { CodeLine, VarItem } from '../api'
import { pointerExpr } from '../format'
import { useDaemonStore } from '../stores/daemon'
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
// Installed catchers whose hook code is shown.
const shown = ref(new Set<string>())
function toggleCode(n: string) {
  const s = new Set(shown.value)
  if (!s.delete(n)) s.add(n)
  shown.value = s
}
const kind = ref<'location' | 'catch'>('location')
const code = ref('')
const register = ref('rax')
// Optional condition: store only when this register or stack slot holds the value.
const whenWhat = ref('')
const whenValue = ref('')
// Catcher definitions always show and stay editable; creating one needs the feature.
const KINDS = computed(() => [
  { value: 'location', label: 'Address', disabled: false },
  { value: 'catch', label: 'Catch a register', disabled: !daemon.has('catchers') },
])
const REGISTERS = ['rax', 'rcx', 'rdx', 'rbx', 'rsp', 'rbp', 'rsi', 'rdi', 'r8', 'r9', 'r10', 'r11', 'r12', 'r13', 'r14', 'r15']

const expr = (v: VarItem) => {
  if (v.catch) {
    const c = v.catch
    return `${c.register} at ${c.code}` + (c.when ? ` when ${c.when.what} = ${c.when.value}` : '')
  }
  return pointerExpr(v.base, v.offsets)
}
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
// The next variable's Edit takes the removed one's place, else the one before, else New variable.
async function removed(v: VarItem, at: number) {
  if (w.vars.some((x) => x.name === v.name)) return false
  await nextTick()
  const edits = [...(table.value?.querySelectorAll<HTMLElement>('.edit') ?? [])]
  refocus([edits[at], edits[at - 1], newButton.value?.$el], '.p-confirmpopup')
  return true
}

function remove(e: Event, v: VarItem) {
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
function install(e: Event, v: VarItem) {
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

// Address, bytes and instruction in aligned columns.
function lines(code: CodeLine[]) {
  const a = Math.max(...code.map((l) => l.address.length))
  const b = Math.max(...code.map((l) => l.bytes.length))
  return code.map((l) => `${l.address.padEnd(a)}  ${l.bytes.padEnd(b)}  ${l.text}`).join('\n')
}

function used(v: VarItem) {
  const ref = '$' + v.name
  return w.items.filter((it) => it.base === ref || it.base.startsWith(ref + '+')).length
}
</script>

<template>
  <div class="vars">
    <div class="vhead">
      <h3>Variables</h3>
      <Button ref="newButton" label="New variable" size="small" text @click="edit(null)" />
      <!-- With none defined, one quiet line beside the heading instead of a row of its own. -->
      <HelpNote v-if="!w.vars.length && !open" detached lead="Named bases, like $hub.">
        A variable names a base, like <code>$hub</code> for <code>[GameAssembly.dll+0x4a389a0]</code>. Entries
        written as <code>$hub+0x10c</code> follow it, so when the structure moves you change one variable.
      </HelpNote>
    </div>
    <div v-if="w.vars.length" class="table-scroll">
      <table ref="table" class="vt">
        <tbody>
          <template v-for="v in w.vars" :key="v.name">
          <tr>
            <th scope="row" class="mono">{{ '$' + v.name }}</th>
            <td class="mono">{{ expr(v) }}</td>
            <td class="mono">{{ where(v) }}</td>
            <td class="muted small">{{ used(v) }} {{ used(v) === 1 ? 'entry' : 'entries' }}</td>
            <td>
              <Button
                v-if="daemon.has('catchers') && v.catch && !v.catch.installed"
                label="Install"
                size="small"
                text
                title="Hook the game's code at that address (the game keeps running)"
                @click="install($event, v)"
              />
              <Button
                v-if="daemon.has('catchers') && v.catch?.installed"
                label="Uninstall"
                size="small"
                text
                severity="secondary"
                title="Put the game's original code back"
                @click="w.uninstallCatch(v.name)"
              />
              <Button
                v-if="v.catch?.hook"
                label="Code"
                size="small"
                text
                severity="secondary"
                :aria-expanded="shown.has(v.name)"
                :aria-controls="`hook-${v.name}`"
                title="The game's instructions the hook replaced, and what replaced them"
                @click="toggleCode(v.name)"
              />
              <Button label="Edit" size="small" text class="edit" @click="edit(v)" />
              <Button
                label="Remove"
                size="small"
                text
                severity="danger"
                :disabled="used(v) > 0"
                :title="used(v) ? 'Entries use it; change them first' : ''"
                @click="remove($event, v)"
              />
            </td>
          </tr>
          <tr v-if="v.catch?.hook && shown.has(v.name)" :id="`hook-${v.name}`">
            <td colspan="5">
              <div class="hook">
                <section>
                  <h4>Original at {{ v.catch.code }}</h4>
                  <pre class="mono">{{ lines(v.catch.hook.original) }}</pre>
                </section>
                <section>
                  <h4>Replaced with</h4>
                  <pre class="mono">{{ lines(v.catch.hook.patch) }}</pre>
                </section>
                <section>
                  <h4>Stub ({{ v.catch.register }} kept at {{ v.catch.hook.slot }})</h4>
                  <pre class="mono">{{ lines(v.catch.hook.stub) }}</pre>
                </section>
              </div>
            </td>
          </tr>
          </template>
        </tbody>
      </table>
    </div>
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
.vt {
  border-collapse: collapse;
}
.vt th,
.vt td {
  padding: 0.2rem 0.75rem 0.2rem 0;
  text-align: left;
  overflow-wrap: anywhere;
}
.hook {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem 1.5rem;
  padding: 0.25rem 0 0.5rem;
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
