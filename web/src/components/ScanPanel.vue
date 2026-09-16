<script setup lang="ts">
import { computed, nextTick, onActivated, onDeactivated, onMounted, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import ProgressBar from 'openvue/progressbar'
import Select from 'openvue/select'
import type { Op, Regions, Rounding, ValueType } from '../api'
import {
  explainScanError, formatDuration, hexInput, isFloat, isInt, isRelative, needsValue, opsFor, percent, sentence,
  typeOptions, wireValue,
} from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useScanStore } from '../stores/scan'
import { useSessionStore } from '../stores/session'
import ErrorNote from './ErrorNote.vue'
import KeysHelp from './KeysHelp.vue'
import ResultsTable from './ResultsTable.vue'
import SavedScans from './SavedScans.vue'
import ScanOptions, { type FastScan } from './ScanOptions.vue'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { MOD, isTyping, modKey, overlayOpen, useKeys } from '../composables/shortcuts'
import { coarse } from '../composables/pointer'

const scan = useScanStore()
const daemon = useDaemonStore()

// Each tab keeps its own panel (KeepAlive); a hidden one must not react to another tab's status.
const active = ref(true)
onActivated(() => (active.value = true))
onDeactivated(() => (active.value = false))

const pickedType = ref<ValueType>('int32')
const op = ref<Op>('eq')
const value = ref('')
const value2 = ref('')
const aligned = ref(true)
const not = ref(false)
const start = ref('')
const end = ref('')
// The module picked in the scan options; a different process has different modules.
const moduleStart = ref('')
watch(
  () => daemon.proc?.pid,
  () => (moduleStart.value = ''),
)
// PREVIOUS, FIRST, or a saved scan's name. Not '': Select shows an empty value as blank.
const PREVIOUS = '\u0000previous'
const FIRST = '\u0000first'
const compareTo = ref(PREVIOUS)
const caseSensitive = ref(true)
const pause = ref(false)
const rounding = ref<Rounding>('rounded')
const regions = ref<Regions>({ writable: 'yes', executable: 'any', copyOnWrite: 'any' })
const fast = ref<FastScan>('off')
const fastValue = ref('')
const optionsOpen = ref(false)

const st = computed(() => daemon.status)
const firstScan = computed(() => scan.type === null)
const type = computed(() => scan.type ?? pickedType.value)
const ops = computed(() => opsFor(firstScan.value, type.value))
const intType = computed(() => isInt(type.value))
const hexOn = computed(() => scan.hex && intType.value)
const attached = computed(() => !!st.value?.process)
const otherScanning = computed(() => daemon.scanning && !scan.busy)

// After an unknown-value first scan the hunt goes on with changes, so Changed value takes
// its place; a relative op stays for the next round.
watch(ops, (list) => {
  if (!active.value || list.some((o) => o.id === op.value)) return
  op.value = op.value === 'any' && list.some((o) => o.id === 'changed') ? 'changed' : 'eq'
})
// After a first scan the 11 searches read as two kinds: a value, or a change since a scan.
const opOptions = computed(() =>
  firstScan.value
    ? ops.value
    : [
        { label: 'By value', items: ops.value.filter((o) => !isRelative(o.id)) },
        { label: 'By change', items: ops.value.filter((o) => isRelative(o.id)) },
      ],
)
// One tap per round of an unknown-value hunt, as Cheat Engine users press them: change the
// value in the game, switch to the browser, tap. Byte arrays and strings keep only the first two.
const QUICK: { id: Op; label: string; what: string }[] = [
  { id: 'changed', label: 'Changed', what: 'a changed value' },
  { id: 'unchanged', label: 'Unchanged', what: 'an unchanged value' },
  { id: 'increased', label: 'Increased', what: 'an increased value' },
  { id: 'decreased', label: 'Decreased', what: 'a decreased value' },
]
const quick = computed(() => QUICK.filter((q) => ops.value.some((o) => o.id === q.id)))

const TYPE_GROUPS = typeOptions({ all: true, text: true, grouped: true })
const ROUNDING = [
  { value: 'rounded', label: 'Rounded (default)' },
  { value: 'extreme', label: 'Extreme' },
  { value: 'truncated', label: 'Truncated' },
]

const pct = computed(() => percent(daemon.progress))
// The daemon's words for a scan stopped with Stop or Esc: a first scan keeps nothing, a next
// scan has filtered the chunks it finished and left the rest as they were.
const stoppedFirst = computed(() => !scan.busy && firstScan.value && st.value?.error === 'stopped')
const stoppedNext = computed(
  () => !scan.busy && !firstScan.value && !!st.value?.error?.startsWith('stopped before the end'),
)
const summary = computed(() => {
  const s = st.value
  if (!s) return ''
  if (scan.busy) {
    const doing = scan.fileJob === 'save' ? 'Saving' : scan.fileJob === 'load' ? 'Loading' : 'Scanning'
    return `${doing}… ${pct.value}%`
  }
  if (stoppedFirst.value) return 'Stopped. A stopped first scan keeps no results.'
  if (s.type === null) return otherScanning.value ? 'Another scan tab is scanning.' : 'No scan yet.'
  return `${s.count.toLocaleString()} ${s.count === 1 ? 'match' : 'matches'} in ${formatDuration(s.durationMs)}`
})

// A few results that kept the same value through several scans are often copies (a
// display copy, a cached one) of one real value.
const copies = computed(() => {
  const s = st.value
  const items = scan.items
  if (!s || scan.busy || s.scans < 2 || s.count < 2 || s.count > 10 || items.length !== s.count) return false
  const v = items[0].value
  return v !== null && items.every((i) => i.value === v)
})

// What the last load into this tab kept, until its next scan.
const loadNote = computed(() => {
  const n = scan.loadNote
  const s = st.value
  return n && s && !scan.busy && n.tab === s.tab && n.scans === s.scans ? n.text : ''
})

const noMatches = computed(() => attached.value && !scan.busy && !firstScan.value && st.value?.count === 0)

const relative = computed(() => isRelative(op.value))
const savedNames = computed(() => st.value?.saved ?? [])
const compareOptions = computed(() => [
  { value: PREVIOUS, label: 'Previous scan' },
  { value: FIRST, label: 'First scan', disabled: !st.value?.canCompareFirst },
  ...savedNames.value.map((n) => ({ value: n, label: `Saved: ${n}` })),
])
const textType = computed(() => type.value === 'utf8' || type.value === 'utf16')
const floatType = computed(() => isFloat(type.value))
// The on-screen keyboard to offer: numbers for numeric types, letters for hex, bytes and strings.
const inputMode = computed(() => (hexOn.value ? 'text' : floatType.value ? 'decimal' : intType.value ? 'numeric' : 'text'))
// A phone's number pad has no minus key (an iPad's keyboard does), so signed types get a ± key
// beside the field on small touch screens; the pad stays, which suits the usual positive value.
const signed = computed(() => inputMode.value !== 'text' && !type.value.startsWith('uint'))
const SIGN = { type: 'button' as const, class: 'sign', title: 'Make the value negative or positive', onMousedown: (e: Event) => e.preventDefault() }
// Plain object, so the template gets the refs themselves.
const fields = { v1: value, v2: value2 }
function flipSign(field: typeof value, e: Event) {
  const input = (e.currentTarget as HTMLElement).parentElement?.querySelector('input')
  const v = field.value.trim()
  // After a scan the old value is selected, waiting to be replaced: ± starts the new one.
  const replacing = !!input && v !== '' && input.selectionStart === 0 && input.selectionEnd === input.value.length
  field.value = replacing || (selectOnTap && field === value) ? '-' : v.startsWith('-') ? v.slice(1) : '-' + v
  // Keep the keyboard up: the tap did not move focus, the field keeps it with the caret at the end.
  input?.focus()
  input?.setSelectionRange(field.value.length, field.value.length)
  selectOnTap = false
}

watch(savedNames, (names) => {
  const c = compareTo.value
  if (active.value && c !== FIRST && c !== PREVIOUS && !names.includes(c)) compareTo.value = PREVIOUS
})

const { confirm } = useGuard()
const { busy, run } = usePending()
function reset(e: Event) {
  const n = st.value?.count ?? 0
  const what = n === 1 ? '1 result is' : `${n.toLocaleString()} results are`
  confirm(e, `Reset this scan? Its ${what} dropped and cannot be undone.`, 'Reset', () => run('reset', scan.reset), n > 0)
}

// Why Undo scan is off. Undo is one level deep, so right after an undo there is nothing left.
const undoneAt = ref(-1)
async function undo() {
  await run('undo', scan.undo)
  undoneAt.value = st.value?.canUndo ? -1 : (st.value?.scans ?? -1)
}
const undoNote = computed(() => {
  const s = st.value
  if (!s || firstScan.value || s.canUndo || scan.busy) return ''
  if (s.scans <= 1) return 'Undo scan works after a next scan.'
  if (s.scans === undoneAt.value) return 'Undo scan goes back one scan only.'
  return 'The last next scan cannot be undone: a copy of its results did not fit in free memory.'
})

// An error about the form's input goes stale once the input changes.
const session = useSessionStore()
watch([value, value2, op, pickedType, not, () => scan.hex], () => {
  if (active.value && session.errorAt === 'scan') session.error = ''
})
const explain = (m: string) => explainScanError(m, hexOn.value, !firstScan.value)

const canScan = computed(() => attached.value && !daemon.running && !busy('scan'))
const scanKeys = MOD === '⌘' ? 'Meta+Enter' : 'Control+Enter'

const form = ref<HTMLFormElement | null>(null)
const valueInput = ref<{ $el: HTMLInputElement } | null>(null)
const submitButton = ref<{ $el: HTMLButtonElement } | null>(null)
const quickGroup = ref<HTMLElement | null>(null)

// The loop: type a value, Enter, change it in the game, type again. Focus comes back to the
// value (selected, so typing replaces it) unless the user went somewhere else meanwhile.
function focusValue() {
  const input = valueInput.value?.$el
  // A one-tap scan keeps its button focused, so Space runs the same search again.
  if (quickGroup.value?.contains(startedFrom) && (startedFrom as HTMLElement).isConnected) {
    ;(startedFrom as HTMLElement).focus()
  } else if (input) {
    input.focus()
    input.select()
  } else submitButton.value?.$el.focus()
}
const idle = (el: Element | null) => !el || el === document.body
// A tab just opened with New tab: its value is where the user goes next.
onMounted(() => (idle(document.activeElement) || document.activeElement?.closest('[data-new-tab]')) && focusValue())

// On a touch screen the tap that brings up the keyboard also places the caret, which undoes
// the selection above, so the next value would be appended to the old one. The first tap after
// a scan selects the whole value again; typing (or a second tap) behaves as usual.
let selectOnTap = true
function tapValue(e: MouseEvent) {
  if (!selectOnTap || !coarse.value) return
  selectOnTap = false
  const input = e.currentTarget as HTMLInputElement
  // After the browser has placed the caret for this tap.
  setTimeout(() => input.setSelectionRange(0, input.value.length))
}

// Where the keyboard was when the scan started; the scan may end before status shows it running.
let startedFrom: Element | null = null
let awaiting = false
function scanEnded() {
  awaiting = false
  selectOnTap = true
  if (!active.value) return
  const a = document.activeElement
  if (idle(a) || a === startedFrom || form.value?.contains(a)) focusValue()
}
watch(
  () => scan.busy,
  async (now) => {
    if (now || !awaiting) return
    await nextTick()
    scanEnded()
  },
)

// Ctrl+Enter (Cmd+Enter on a Mac) runs First/Next scan from anywhere but another field or an
// open dialog; inside this form plain Enter does too (the form submits).
useKeys((e) => {
  if (e.key !== 'Enter' || !modKey(e) || e.repeat || overlayOpen()) return
  if (isTyping(e.target) && !form.value?.contains(e.target as Node)) return
  e.preventDefault()
  // The same checks as Enter in the form (a required value), with the browser's own message.
  if (canScan.value && form.value?.reportValidity() !== false) void submit()
})

function quickScan(e: Event, id: Op) {
  if (!canScan.value) return
  op.value = id
  // A tap on a touch screen or in Safari does not focus the button; the scan's end returns there.
  ;(e.currentTarget as HTMLElement).focus()
  void submit()
}

async function submit() {
  startedFrom = document.activeElement
  awaiting = false
  await run('scan', () => scan.startScan({
    type: type.value,
    op: op.value,
    value: needsValue(op.value) ? wireValue(value.value, type.value, hexOn.value) : '',
    value2: op.value === 'range' ? wireValue(value2.value, type.value, hexOn.value) : '',
    aligned: firstScan.value ? aligned.value : (st.value?.aligned ?? aligned.value),
    not: op.value !== 'any' && not.value,
    start: firstScan.value ? hexInput(start.value) : '',
    end: firstScan.value ? hexInput(end.value) : '',
    compareFirst: !firstScan.value && relative.value && compareTo.value === FIRST,
    compareTo:
      !firstScan.value && relative.value && compareTo.value !== FIRST && compareTo.value !== PREVIOUS
        ? compareTo.value
        : undefined,
    caseSensitive: textType.value ? caseSensitive.value : undefined,
    regions: firstScan.value ? { ...regions.value } : undefined,
    rounding: floatType.value && needsValue(op.value) ? rounding.value : undefined,
    alignment: firstScan.value && fast.value === 'alignment' ? hexInput(fastValue.value) : undefined,
    lastDigits: firstScan.value && fast.value === 'lastDigits' ? fastValue.value.trim() : undefined,
    pause: pause.value,
  }))
  if (scan.busy) awaiting = true
  else scanEnded()
}
</script>

<template>
  <div class="scan">
    <form ref="form" class="form" @submit.prevent="submit">
      <div class="field">
        <label id="vt-label" for="vt">Value type</label>
        <Select
          v-model="pickedType"
          input-id="vt"
          :options="TYPE_GROUPS"
          option-group-label="label"
          option-group-children="items"
          option-label="label"
          option-value="value"
          :disabled="!firstScan"
          :pt="{ label: { 'aria-describedby': firstScan ? undefined : 'scan-locked' } }"
          class="w-type"
        />
      </div>
      <div class="field">
        <label id="op-label" for="op">Scan type</label>
        <Select
          v-model="op"
          input-id="op"
          :options="opOptions"
          :option-group-label="firstScan ? undefined : 'label'"
          :option-group-children="firstScan ? undefined : 'items'"
          option-label="label"
          option-value="id"
          class="w-op"
        />
      </div>
      <div v-if="needsValue(op)" class="field value-field">
        <label for="v1">{{ op === 'range' ? 'From' : 'Value' }}</label>
        <InputText
          id="v1"
          ref="valueInput"
          v-model="value"
          required
          autocomplete="off"
          spellcheck="false"
          class="mono"
          :placeholder="type === 'bytes' ? '12 ?? AB' : ''"
          :inputmode="inputMode"
          enterkeyhint="search"
          @click="tapValue"
          @input="selectOnTap = false"
        />
        <button v-if="signed" v-bind="SIGN" @touchend.prevent="flipSign(fields.v1, $event)" @click="flipSign(fields.v1, $event)">±</button>
      </div>
      <div v-if="op === 'range'" class="field value-field">
        <label for="v2">To</label>
        <InputText
          id="v2"
          v-model="value2"
          required
          autocomplete="off"
          spellcheck="false"
          class="mono"
          :inputmode="inputMode"
          enterkeyhint="search"
        />
        <button v-if="signed" v-bind="SIGN" @touchend.prevent="flipSign(fields.v2, $event)" @click="flipSign(fields.v2, $event)">±</button>
      </div>
      <div v-if="floatType && needsValue(op)" class="field">
        <label id="rnd-label" for="rnd">Rounding</label>
        <Select v-model="rounding" input-id="rnd" :options="ROUNDING" option-label="label" option-value="value" />
      </div>
      <div v-if="!firstScan && relative" class="field">
        <label id="cmp-label" for="cmp">Compare to</label>
        <Select
          v-model="compareTo"
          input-id="cmp"
          :options="compareOptions"
          option-label="label"
          option-value="value"
          option-disabled="disabled"
        />
      </div>
      <div v-if="!firstScan && quick.length" class="field quick-field">
        <span id="quick-label" class="label">Next scan for</span>
        <div ref="quickGroup" role="group" aria-labelledby="quick-label" class="quick">
          <Button
            v-for="q in quick"
            :key="q.id"
            type="button"
            :label="q.label"
            severity="secondary"
            outlined
            :disabled="!canScan"
            :title="`Next scan for ${not ? 'anything but ' : ''}${q.what}`"
            @click="quickScan($event, q.id)"
          />
        </div>
      </div>

      <div class="checks">
        <label class="check"><Checkbox v-model="scan.hex" binary :disabled="!intType" /> Hex</label>
        <label class="check"><Checkbox v-model="not" binary :disabled="op === 'any'" /> Not</label>
        <label class="check">
          <Checkbox
            v-model="aligned"
            binary
            :disabled="!firstScan"
            :pt="{ input: { 'aria-describedby': firstScan ? undefined : 'scan-locked' } }"
          />
          Aligned
        </label>
        <label v-if="textType && needsValue(op)" class="check">
          <Checkbox v-model="caseSensitive" binary /> Case sensitive
        </label>
        <label class="check"><Checkbox v-model="pause" binary /> Pause the game while scanning</label>
      </div>

      <ScanOptions
        v-if="firstScan"
        v-model:open="optionsOpen"
        v-model:regions="regions"
        v-model:start="start"
        v-model:end="end"
        v-model:module="moduleStart"
        v-model:fast="fast"
        v-model:fastValue="fastValue"
        class="options"
      />

      <div class="actions">
        <Button
          ref="submitButton"
          type="submit"
          :label="firstScan ? 'First scan' : 'Next scan'"
          :disabled="!canScan"
          :aria-keyshortcuts="scanKeys"
          :title="
            otherScanning
              ? 'Another scan tab is scanning'
              : daemon.job === 'pointers'
                ? 'A pointer scan is running'
                : `${firstScan ? 'First scan' : 'Next scan'} (Enter in Value, or ${MOD}Enter)`
          "
        />
        <Button
          v-if="scan.busy"
          type="button"
          label="Stop"
          severity="danger"
          outlined
          aria-keyshortcuts="Escape"
          title="Stop the scan (Esc)"
          @click="scan.stopScan()"
        />
        <template v-if="!firstScan">
          <Button
            type="button"
            label="Undo scan"
            severity="secondary"
            outlined
            :disabled="scan.busy || !st?.canUndo || busy('undo')"
            :title="st?.canUndo ? 'Back to the results before the last next scan' : undefined"
            :aria-describedby="undoNote ? 'scan-undo-note' : undefined"
            @click="undo"
          />
          <Button
            type="button"
            label="Reset"
            severity="secondary"
            outlined
            :disabled="scan.busy || busy('reset')"
            title="Drop this tab's results and start over with a first scan (Cheat Engine's New Scan)"
            @click="reset"
          />
          <SavedScans />
        </template>
      </div>
      <p v-if="!firstScan" class="locked muted">
        <span id="scan-locked">Value type and Aligned stay fixed until Reset.</span>
        <template v-if="undoNote">{{ ' ' }}<span id="scan-undo-note">{{ undoNote }}</span></template>
      </p>
    </form>

    <ErrorNote at="scan" :explain="explain" />

    <Message v-if="!attached" severity="secondary" variant="simple">Attach to a process to scan.</Message>
    <Message v-else-if="st?.process?.alive === false" severity="error">
      {{ st.process.name }} (PID {{ st.process.pid }}) is no longer running.
    </Message>
    <Message v-if="stoppedNext" severity="warn">
      Stopped before the end: only the part already scanned was filtered. Run the same search again to finish
      it{{ st?.canUndo ? ', or Undo scan to go back' : '' }}.
    </Message>
    <Message v-else-if="st?.error && !stoppedFirst" severity="error">{{ sentence(st.error) }}</Message>
    <Message v-else-if="noMatches" severity="secondary" variant="simple">
      {{
        st?.canUndo
          ? 'Nothing matched. Undo scan goes back one step; Reset starts over.'
          : 'Nothing matched. Reset and try another value or scan type.'
      }}
    </Message>
    <Message v-else-if="loadNote" severity="secondary" variant="simple">{{ loadNote }}</Message>
    <Message v-else-if="copies" severity="info">
      These addresses move together, so they are probably copies of one value. Write a new value to one of them and see
      whether the game uses it.
    </Message>

    <div class="progress">
      <ProgressBar v-if="scan.busy" :value="pct" :show-value="false" class="bar" aria-label="Scan progress" />
      <span role="status">{{ attached ? summary : '' }}</span>
      <KeysHelp class="keys" />
    </div>

    <ResultsTable v-if="scan.total" />
  </div>
</template>

<style scoped>
.scan {
  display: flex;
  flex-direction: column;
  gap: 1rem;
  min-height: 0;
  container: scan / inline-size;
}
.form {
  display: flex;
  flex-wrap: wrap;
  align-items: end;
  gap: 0.75rem 1rem;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label,
.field > .label {
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.sign {
  display: none;
}
/* A phone (portrait or landscape): the ± key beside Value, as tall as the field. */
@media (pointer: coarse) and (max-width: 40rem), (pointer: coarse) and (max-height: 30rem) {
  .value-field {
    grid-template-columns: minmax(0, 1fr) auto;
    column-gap: 0.25rem;
  }
  .value-field > label {
    grid-column: 1 / -1;
  }
  .sign {
    display: block;
    min-width: 44px;
    min-height: 40px;
    border: 1px solid var(--p-inputtext-border-color);
    border-radius: var(--p-inputtext-border-radius);
    background: var(--p-inputtext-background);
    color: var(--p-text-color);
    font: inherit;
    font-size: 1.25rem;
    line-height: 1;
  }
  .sign:active {
    background: var(--p-content-hover-background);
  }
}
.w-type {
  min-width: 12rem;
}
.w-op {
  min-width: 13rem;
}
/* One segmented control: the four buttons share borders, like Cheat Engine's toolbar row. */
/* A row of its own under the fields, so Value sits in the same place as on a first scan. */
.quick-field {
  flex-basis: 100%;
}
.quick {
  display: flex;
}
.quick > .p-button:not(:first-child) {
  margin-left: -1px;
  border-top-left-radius: 0;
  border-bottom-left-radius: 0;
}
.quick > .p-button:not(:last-child) {
  border-top-right-radius: 0;
  border-bottom-right-radius: 0;
}
.quick > .p-button:focus-visible {
  z-index: 1;
}
.checks {
  display: flex;
  flex-wrap: wrap;
  gap: 1rem;
  flex-basis: 100%;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  cursor: pointer;
}
.options {
  flex-basis: 100%;
}
.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  flex-basis: 100%;
}
.locked {
  flex-basis: 100%;
  margin: -0.25rem 0 0;
  font-size: var(--text-meta);
}
.progress {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.25rem 0.75rem;
}
.bar {
  flex: none;
  width: 12rem;
  height: 0.5rem;
}
/* The keys line sits at the end of the progress row; opened, its list takes a line of its own
   under the row and the line itself stays put. */
.progress > :deep(details.keys) {
  margin-left: auto;
  white-space: nowrap;
}
.progress > :deep(.keys.detached) {
  flex-basis: 100%;
  max-width: none;
}
/* A phone: the scan button gets a line of its own (the one pressed every round), the rest
   share the next one instead of one of them wrapping alone. */
@container scan (max-width: 26rem) {
  .actions > [type='submit'] {
    flex: 1 1 100%;
  }
  /* Four equal buttons across the card instead of running past its edge. */
  .quick {
    display: grid;
    grid-auto-flow: column;
    grid-auto-columns: 1fr;
  }
  .quick > .p-button {
    padding-inline: 0.25rem;
  }
  .bar {
    flex: 1 1 4rem;
  }
}
</style>
