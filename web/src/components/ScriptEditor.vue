<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import Button from 'openvue/button'
import Dialog from 'openvue/dialog'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Textarea from 'openvue/textarea'
import { api, errorText, type ScriptTemplate } from '../api'
import { useWatchStore } from '../stores/watch'
import HelpNote from './HelpNote.vue'

// Writes an Auto Assembler script: its name (fixed once saved) and text. Save stores the text,
// then checks it against the game, so a mistake shows here with its line; the text is kept
// either way.
// A new script may start from a draft (New script here: a template and a name to change).
const props = defineProps<{ name: string | null; draft?: ScriptTemplate | null }>()
const visible = defineModel<boolean>('visible', { required: true })

const w = useWatchStore()
const name = ref('')
const text = ref('')
const loaded = ref('')
const error = ref('')
const busy = ref(false)
const area = ref<{ $el: HTMLTextAreaElement } | null>(null)

const NAME = '[A-Za-z_][A-Za-z0-9_]{0,31}'
const BLANK = '[ENABLE]\n\n[DISABLE]\n'
/** The script being edited: the one given, or a new one once its first save went through. */
const savedAs = ref<string | null>(null)
const current = computed(() => props.name ?? savedAs.value)
const editing = computed(() => current.value !== null)
const dirty = computed(() => text.value !== loaded.value)
const taken = computed(() => !editing.value && w.scripts.some((s) => s.name === name.value.trim()))
// The daemon keeps an enabled script's text as it is: its [DISABLE] must match what ran.
const enabled = computed(() => editing.value && !!w.scripts.find((s) => s.name === current.value)?.enabled)
/** The line a daemon error names (`line N: ...`). */
const line = computed(() => Number(/\bline (\d+):/i.exec(error.value)?.[1] ?? 0))

watch(visible, async (open) => {
  if (!open) return
  error.value = ''
  savedAs.value = null
  name.value = props.name ?? props.draft?.name ?? ''
  text.value = loaded.value = props.name === null ? BLANK : ''
  // A draft is new text: unsaved, so Esc does not drop it unasked.
  if (props.name === null && props.draft) text.value = props.draft.script
  if (props.name === null) return
  busy.value = true
  try {
    text.value = loaded.value = await api.scriptText(props.name)
  } catch (e) {
    error.value = errorText(e)
  } finally {
    busy.value = false
  }
})

async function save() {
  const n = name.value.trim()
  error.value = ''
  busy.value = true
  try {
    await w.putScript(n, text.value)
    loaded.value = text.value
    savedAs.value = n
  } catch (e) {
    error.value = errorText(e)
    busy.value = false
    return
  }
  try {
    await api.checkScript(n)
    visible.value = false
  } catch (e) {
    error.value = `Saved, but the check found a problem. ${errorText(e)}`
  } finally {
    busy.value = false
    await w.load()
  }
}

// Puts the caret on the line the error names, selecting it.
async function goToLine() {
  const el = area.value?.$el
  if (!el || !line.value) return
  const lines = text.value.split('\n')
  const start = lines.slice(0, line.value - 1).reduce((n, l) => n + l.length + 1, 0)
  el.focus()
  await nextTick()
  el.setSelectionRange(start, start + (lines[line.value - 1]?.length ?? 0))
}

// Ctrl+Enter (Cmd+Enter) saves from the text.
function onKey(e: KeyboardEvent) {
  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
    e.preventDefault()
    if (name.value.trim() && !taken.value && !busy.value && !enabled.value) void save()
  }
}
</script>

<template>
  <Dialog
    v-model:visible="visible"
    modal
    :header="editing ? `Edit script: ${current}` : 'New script'"
    class="script-editor"
    :draggable="false"
    :close-on-escape="!dirty"
  >
    <form class="grid" @submit.prevent="save">
      <div class="field">
        <label for="script-name">Name</label>
        <InputText
          id="script-name"
          v-model="name"
          class="mono w-name"
          required
          autocomplete="off"
          spellcheck="false"
          :pattern="NAME"
          :disabled="editing"
          :invalid="taken"
          :autofocus="!editing"
          placeholder="e.g. infinite_hp"
          aria-describedby="script-name-hint"
        />
        <small id="script-name-hint" class="muted">
          {{ taken ? 'A script has that name already.' : 'A letter or _, then letters, digits or _.' }}
        </small>
      </div>
      <div class="field">
        <label for="script-text">Script</label>
        <Textarea
          id="script-text"
          ref="area"
          v-model="text"
          class="mono text"
          rows="18"
          spellcheck="false"
          autocomplete="off"
          autocapitalize="off"
          wrap="off"
          :autofocus="editing"
          :disabled="busy && !loaded && editing"
          :invalid="!!line"
          aria-describedby="script-help script-error"
          aria-keyshortcuts="Control+Enter"
          @keydown="onKey"
        />
        <HelpNote id="script-help" lead="Cheat Engine's Auto Assembler: [ENABLE], [DISABLE] and the common directives.">
          <p>
            <code>[ENABLE]</code> runs on Enable, <code>[DISABLE]</code> on Disable (without one, Disable puts the
            original bytes back). Comments: <code>//</code> and <code>{ }</code>. Numbers are hex (<code>0x</code>
            optional); <code>#10</code> is decimal. Names ignore case.
          </p>
          <p>
            Directives: <code>define(name, text)</code>, <code>alloc(name, size[, near])</code>,
            <code>dealloc(name)</code>, <code>label(name)</code>, <code>registersymbol(name)</code>,
            <code>unregistersymbol(name)</code>, <code>aobscan(name, bytes)</code>,
            <code>aobscanmodule(name, module, bytes)</code>, <code>assert(address, bytes)</code> (bytes in hex,
            <code>??</code> for any); data <code>db</code>, <code>dw</code>, <code>dd</code>, <code>dq</code>;
            <code>nop N</code>; <code>readmem(address, size)</code> (the game's bytes there, copied raw when the
            script is enabled, up to 1000 hex bytes). An alloc takes up to 10000 hex bytes (64 KB), all of a
            script's together too.
          </p>
          <p>
            An address line ends in <code>:</code>: <code>0x…</code>, <code>Game.exe+1234</code>, a label, an alloc,
            a registered symbol or <code>$var</code>, plus or minus a number.
          </p>
          <p>
            Instructions (Intel syntax, 64-bit): mov, lea, add, sub, cmp, test, and, or, xor, inc, dec, imul, push,
            pop, call, jmp, ret, nop, the conditional jumps (je, jne, jb, jae, jl, jge, jg, jle, js, …), movss,
            movsd, cvtsi2ss, cvtsi2sd, cvtss2sd, cvtsd2ss, cvttss2si, cvttsd2si. Jumps and calls to a name are
            5 bytes (rel32). A jump, call or <code>[memory]</code> operand may name a module
            (<code>jmp Game.exe+1A0</code>, <code>[Game.exe+2000]</code>); <code>[rip+N]</code> means the
            address N.
          </p>
          <p>
            Not run: loadlibrary, createthread, fullaccess, loadbinary, include, luacall, struct,
            globalalloc, createthreadandwait, reassemble, and Lua.
          </p>
        </HelpNote>
      </div>
      <Message v-if="enabled" severity="secondary">This script is enabled: disable it to save changes.</Message>
      <Message v-if="error" id="script-error" severity="error">
        {{ error }}
        <Button v-if="line" type="button" :label="`Go to line ${line}`" size="small" text @click="goToLine" />
      </Message>
      <div class="buttons">
        <Button type="button" label="Cancel" severity="secondary" text @click="visible = false" />
        <Button
          type="submit"
          :label="error && !dirty ? 'Save and check again' : 'Save'"
          :loading="busy"
          :disabled="!name.trim() || taken || busy || enabled"
          aria-keyshortcuts="Control+Enter"
        />
      </div>
    </form>
  </Dialog>
</template>

<style scoped>
.grid {
  display: grid;
  gap: 0.75rem;
  width: min(48rem, calc(100vw - 4rem));
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.w-name {
  width: 16rem;
  max-width: 100%;
}
.text {
  width: 100%;
  resize: vertical;
  white-space: pre;
  overflow-x: auto;
  tab-size: 4;
}
.buttons {
  display: flex;
  justify-content: flex-end;
  gap: 0.5rem;
}
@media (pointer: coarse) {
  .text {
    font-size: 16px;
  }
}
</style>
