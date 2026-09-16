<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import Message from 'openvue/message'
import { api, errorText, type Preset } from '../api'
import { ask } from '../composables/ask'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { useWatchStore } from '../stores/watch'

// Edit presets: browser writes recorded under a name and applied together, so a loadout or
// a set of values goes back in one click after a restart. Kept with the address list.
const emit = defineEmits<{ browse: [path: string] }>()
const w = useWatchStore()
const { busy, run } = usePending()
const { confirm } = useGuard()

const copies = ref(true)
const open = ref<string | null>(null)
const result = ref<{ name: string; text: string; failed: { path: string; error: string }[] } | null>(null)
const error = ref('')

const names = computed(() => w.presets.map((p) => p.name))

async function create() {
  const name = await ask({
    title: 'New preset',
    label: 'Preset name',
    value: '',
    ok: 'Create and record',
    hint: 'Values you then write in the browser are added to it, until you stop recording. At most 32 characters.',
    maxlength: 32,
  })
  if (!name?.trim()) return
  const n = name.trim()
  if (!names.value.includes(n)) await w.setPreset({ name: n, edits: [] })
  if (w.presets.some((p) => p.name === n)) w.recording = n
}

function toggleRecord(p: Preset) {
  w.recording = w.recording === p.name ? null : p.name
}

async function apply(p: Preset) {
  error.value = ''
  result.value = null
  await run(`apply${p.name}`, async () => {
    try {
      const r = await api.applyPreset(p.name, copies.value)
      const ok = r.filter((x) => x.changed !== undefined)
      const objects = ok.reduce((n, x) => n + (x.changed ?? 0), 0)
      result.value = {
        name: p.name,
        text:
          `${p.name}: ${ok.length} of ${r.length} written` +
          (objects > ok.length ? ` (${objects} objects with copies).` : '.'),
        failed: r.filter((x) => x.error).map((x) => ({ path: x.path, error: x.error! })),
      }
    } catch (e) {
      error.value = errorText(e)
    }
  })
}

function removePreset(ev: Event, p: Preset) {
  confirm(ev, `Delete the preset ${p.name} (${p.edits.length} edits)?`, 'Delete', async () => {
    if (w.recording === p.name) w.recording = null
    await w.deletePreset(p.name)
  })
}

async function removeEdit(p: Preset, i: number) {
  await w.setPreset({ name: p.name, edits: p.edits.filter((_, j) => j !== i) })
}

/** The last two steps of a path (`equippedBoons[0].index`; an asset's `.Id.Value` left out);
 * the full one is in the tooltip. */
function tail(path: string) {
  const steps = path.replace(/\.Id\.Value$/, '').split(/\.(?![^[]*\])/)
  return steps.length > 2 ? '…' + steps.slice(-2).join('.') : path
}

const editCount = (n: number) => (n === 1 ? '1 edit' : `${n} edits`)
</script>

<template>
  <section class="presets" aria-labelledby="up-title">
    <div class="toolbar">
      <h3 id="up-title" class="small">Presets</h3>
      <span class="push"></span>
      <label v-if="w.presets.length" class="check small">
        <Checkbox v-model="copies" binary /> Every copy
      </label>
      <Button label="New preset" size="small" text @click="create()" />
    </div>
    <p v-if="!w.presets.length" class="muted small">
      A preset keeps values written in the browser (numbers, enums, assets) under a name, and Apply writes them all
      again, after a restart too. Saved with the address list.
    </p>
    <ul v-else class="list">
      <li v-for="p in w.presets" :key="p.name">
        <div class="head">
          <span class="name">{{ p.name }}</span>
          <span class="muted small">{{ editCount(p.edits.length) }}</span>
          <span v-if="w.recording === p.name" class="rec small">recording</span>
          <span class="push"></span>
          <Button
            label="Apply"
            size="small"
            outlined
            :aria-label="`Apply ${p.name}`"
            :disabled="!p.edits.length || busy(`apply${p.name}`)"
            @click="apply(p)"
          />
          <Button
            :label="w.recording === p.name ? 'Stop recording' : 'Record'"
            size="small"
            text
            :aria-pressed="w.recording === p.name"
            :aria-label="`${w.recording === p.name ? 'Stop recording' : 'Record'}: ${p.name}`"
            :title="'Values written in the browser are added to ' + p.name"
            @click="toggleRecord(p)"
          />
          <Button
            :label="open === p.name ? 'Hide' : 'Show'"
            size="small"
            text
            :aria-expanded="open === p.name"
            :aria-label="`${open === p.name ? 'Hide' : 'Show'} the edits of ${p.name}`"
            @click="open = open === p.name ? null : p.name"
          />
          <Button
            label="Delete"
            size="small"
            text
            severity="danger"
            :aria-label="`Delete ${p.name}`"
            @click="removePreset($event, p)"
          />
        </div>
        <ol v-if="open === p.name" class="edits">
          <li v-if="!p.edits.length" class="muted small">
            No edits yet. Record, then write values in the browser.
          </li>
          <li v-for="(e, i) in p.edits" :key="i">
            <button
              type="button"
              class="link mono"
              :title="e.path"
              :aria-label="`Browse ${e.path}`"
              @click="emit('browse', e.path)"
            >
              {{ tail(e.path) }}
            </button>
            <span class="mono">= {{ e.value }}</span>
            <Button
              label="Remove"
              size="small"
              text
              :aria-label="`Remove ${e.path} from ${p.name}`"
              @click="removeEdit(p, i)"
            />
          </li>
        </ol>
      </li>
    </ul>
    <div v-if="result" role="status" class="small">
      <p>{{ result.text }}</p>
      <ul v-if="result.failed.length" class="failed">
        <li v-for="f in result.failed" :key="f.path"><span class="mono">{{ f.path }}</span>: {{ f.error }}</li>
      </ul>
    </div>
    <Message v-if="error" severity="error" closable @close="error = ''">{{ error }}</Message>
  </section>
</template>

<style scoped>
.presets {
  display: flex;
  flex-direction: column;
  gap: 0.4rem;
}
.toolbar,
.head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.4rem;
}
h3 {
  margin: 0;
}
.push {
  flex: 1;
}
.list,
.edits,
.failed {
  margin: 0;
  padding: 0;
  list-style: none;
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
}
.edits {
  padding-left: 1rem;
}
.edits li {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.4rem;
}
.name {
  font-weight: 600;
}
.rec {
  color: var(--p-primary-color);
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.3rem;
}
.link {
  background: none;
  border: 0;
  padding: 0;
  color: var(--p-primary-color);
  cursor: pointer;
  text-align: left;
  overflow-wrap: anywhere;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
</style>
