<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Select from 'openvue/select'
import SelectButton from 'openvue/selectbutton'
import type { VarItem } from '../api'
import { pointerExpr } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useWatchStore } from '../stores/watch'

// Named bases ($hub) that address list entries start from: change one, and every entry
// that uses it follows.
const w = useWatchStore()
const daemon = useDaemonStore()
const name = ref('')
const base = ref('')
const offsets = ref('')
const editing = ref<string | null>(null)
const open = ref(false)
const kind = ref<'location' | 'catch'>('location')
const code = ref('')
const register = ref('rax')
// Catcher definitions always show and stay editable; creating one needs the feature.
const KINDS = computed(() => [
  { value: 'location', label: 'Address', disabled: false },
  { value: 'catch', label: 'Catch a register', disabled: !daemon.has('catchers') },
])
const REGISTERS = ['rax', 'rcx', 'rdx', 'rbx', 'rsp', 'rbp', 'rsi', 'rdi', 'r8', 'r9', 'r10', 'r11', 'r12', 'r13', 'r14', 'r15']

const expr = (v: VarItem) => {
  if (v.catch) return `${v.catch.register} at ${v.catch.code}`
  return pointerExpr(v.base, v.offsets)
}
const where = (v: VarItem) => {
  if (v.address) return `→ ${v.address}`
  if (v.catch?.installed) return '→ waiting for the code to run'
  if (v.catch) return '→ not installed'
  return '→ ? (not resolved)'
}

function edit(v: VarItem | null) {
  editing.value = v?.name ?? null
  name.value = v?.name ?? ''
  base.value = v?.base ?? ''
  offsets.value = v?.catch ? '' : (v?.offsets.join(' ') ?? '')
  kind.value = v?.catch ? 'catch' : 'location'
  code.value = v?.catch?.code ?? ''
  register.value = v?.catch?.register ?? 'rax'
  open.value = true
}

async function save() {
  const n = name.value.trim()
  if (kind.value === 'catch') await w.setCatch(n, code.value.trim(), register.value)
  else await w.setVar(n, base.value.trim(), offsets.value.split(/[\s,]+/).filter(Boolean))
  if (w.vars.some((v) => v.name === n)) open.value = false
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
      <Button label="New variable" size="small" text @click="edit(null)" />
    </div>
    <p v-if="!w.vars.length && !open" class="muted small">
      A variable names a base, like <code>$hub</code> for <code>[GameAssembly.dll+0x4a389a0]</code>. Entries written
      as <code>$hub+0x10c</code> follow it, so when the structure moves you change one variable.
    </p>
    <table v-if="w.vars.length" class="vt">
      <tbody>
        <tr v-for="v in w.vars" :key="v.name">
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
              @click="w.installCatch(v.name)"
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
            <Button label="Edit" size="small" text @click="edit(v)" />
            <Button
              label="Remove"
              size="small"
              text
              severity="danger"
              :disabled="used(v) > 0"
              :title="used(v) ? 'Entries use it; change them first' : ''"
              @click="w.deleteVar(v.name)"
            />
          </td>
        </tr>
      </tbody>
    </table>
    <form v-if="open" class="row" @submit.prevent="save">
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
          placeholder="hub"
        />
      </div>
      <template v-if="kind === 'catch'">
        <div class="field">
          <label for="var-code">Code address</label>
          <InputText
            id="var-code"
            v-model="code"
            class="mono"
            size="small"
            required
            autocomplete="off"
            spellcheck="false"
            placeholder="GameAssembly.dll+0x2855c5d"
          />
        </div>
        <div class="field">
          <label for="var-reg">Register</label>
          <Select v-model="register" input-id="var-reg" :options="REGISTERS" size="small" />
        </div>
      </template>
      <div v-if="kind === 'location'" class="field">
        <label for="var-base">Base</label>
        <InputText
          id="var-base"
          v-model="base"
          class="mono"
          size="small"
          required
          autocomplete="off"
          spellcheck="false"
          placeholder="GameAssembly.dll+0x4a389a0"
        />
      </div>
      <div v-if="kind === 'location'" class="field">
        <label for="var-offsets">Pointer offsets</label>
        <InputText
          id="var-offsets"
          v-model="offsets"
          class="mono"
          size="small"
          autocomplete="off"
          spellcheck="false"
          placeholder="0"
          aria-describedby="var-hint"
        />
      </div>
      <Button
        type="submit"
        :label="editing ? 'Save' : 'Add'"
        size="small"
        :disabled="!name.trim() || !(kind === 'catch' ? code.trim() : base.trim())"
      />
      <Button type="button" label="Cancel" size="small" text severity="secondary" @click="open = false" />
      <small v-if="kind === 'location'" id="var-hint" class="muted hint">
        Offsets work like an entry's: <code>0</code> means "the address stored at the base". Leave them empty to use the
        base address itself.
      </small>
      <small v-else class="muted hint">
        A catcher hooks the instruction at the code address and keeps the register's value each time it runs, so the
        variable follows the game's object across restarts. Find the instruction with <em>Find what writes</em>. Install
        changes the game's code until you uninstall, detach or the game exits.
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
  align-items: center;
  gap: 0.5rem;
}
h3 {
  margin: 0;
  font-size: 1rem;
}
.vt {
  border-collapse: collapse;
}
.vt th,
.vt td {
  padding: 0.2rem 0.75rem 0.2rem 0;
  text-align: left;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  align-items: end;
}
.field {
  display: grid;
  gap: 0.25rem;
}
.field > label {
  font-size: 0.85rem;
}
.kinds {
  flex-basis: 100%;
}
.w-name {
  width: 9rem;
}
.hint {
  flex-basis: 100%;
}
.small {
  font-size: 0.85rem;
  margin: 0;
}
</style>
