<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Menu from 'openvue/menu'
import type { MenuItem } from 'openvue/menuitem'
import Message from 'openvue/message'
import ProgressBar from 'openvue/progressbar'
import { api, errorText, type AssetRef, type GameAsset, type Preset } from '../api'
import { ask } from '../composables/ask'
import { everyCopy } from '../composables/copies'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { useDaemonStore } from '../stores/daemon'
import { useWatchStore } from '../stores/watch'
import UnityAssetPicker from './UnityAssetPicker.vue'

// Edit presets: browser writes recorded under a name and applied together, so a loadout or
// a set of values goes back in one click after a restart. Kept with the address list.
const emit = defineEmits<{ browse: [path: string] }>()
const w = useWatchStore()
const daemon = useDaemonStore()
const { busy, run } = usePending()
const { confirm, undoable } = useGuard()

const open = ref<string | null>(null)
// Folded, the card starts with the browser; remembered.
const FOLD_KEY = 'dowser.presetsFolded'
const folded = ref(localStorage.getItem(FOLD_KEY) === '1')
watch(folded, (f) => localStorage.setItem(FOLD_KEY, f ? '1' : '0'))
const result = ref<{ name: string; text: string; failed: { path: string; error: string }[] } | null>(null)
const error = ref('')
/** Input values typed before, offered again next time. */
const lastInputs: Record<string, string> = {}
const editing = ref<{ name: string; i: number; path: string; value: string } | null>(null)
const editError = ref('')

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

// An input that is a whole edit's value, where that edit's path leads to an asset
// reference, is picked from the assets the field takes. Found by browsing the path's
// parent and matching the field and the reference's steps (`.Id.Value`).
const STEP = /(\.[A-Za-z0-9_<>`]+|\[[^\]]*\])$/
async function assetKind(p: Preset, name: string, known: Record<string, string>): Promise<AssetRef | null> {
  const e = p.edits.find((x) => x.value.trim() === `{${name}}`)
  if (!e) return null
  const path = e.path.replace(/\{([A-Za-z_][A-Za-z0-9_]*)\}/g, (m, n: string) => known[n] ?? m)
  if (path.includes('{')) return null
  let parent = path
  const tail: string[] = []
  for (let k = 0; k < 3; k++) {
    const m = STEP.exec(parent)
    if (!m) return null
    tail.unshift(m[1])
    parent = parent.slice(0, -m[1].length)
    if (!tail[0].startsWith('.')) continue
    try {
      const v = await api.unityBrowse(parent)
      const f = v.fields.find((x) => x.name === tail[0].slice(1) || x.name === `<${tail[0].slice(1)}>k__BackingField`)
      if (f?.asset && f.asset.steps === tail.slice(1).join('')) return f.asset
    } catch {
      // Not a path that resolves now: ask for the value as text.
    }
  }
  return null
}

const picker = ref<{ kind: string; like: string | null; field: string; resolve: (id: string | null) => void } | null>(null)
const pickerOpen = ref(false)
function pickAsset(a: AssetRef, field: string): Promise<string | null> {
  return new Promise((resolve) => {
    picker.value = { kind: a.kind, like: a.class ?? null, field, resolve }
    pickerOpen.value = true
  })
}
function picked(a: GameAsset) {
  picker.value?.resolve(a.id)
  picker.value = null
  pickerOpen.value = false
}
watch(pickerOpen, (o) => {
  if (o || !picker.value) return
  picker.value.resolve(null)
  picker.value = null
})

async function apply(p: Preset) {
  error.value = ''
  result.value = null
  const copies = everyCopy.value
  // One question per input; Cancel anywhere aborts before anything is written.
  const inputs: Record<string, string> = {}
  for (const name of p.inputs ?? []) {
    const asset = await assetKind(p, name, inputs)
    if (asset !== null) {
      const id = await pickAsset(asset, name)
      if (id === null) return
      inputs[name] = id
      continue
    }
    const v = await ask({
      title: `Apply ${p.name}`,
      label: `Value for ${name}`,
      value: lastInputs[name] ?? '',
      ok: 'Next',
      hint: `Replaces {${name}} in the preset's paths and values.`,
      maxlength: 256,
    })
    if (v === null || !v.trim()) return
    inputs[name] = v.trim()
  }
  Object.assign(lastInputs, inputs)
  await run(`apply${p.name}`, async () => {
    try {
      await api.applyPreset(p.name, copies, inputs)
      applying.value = { name: p.name, total: p.edits.length, copies }
      await daemon.pollNow()
      // Short presets can end before status ever shows the job.
      if (daemon.job !== 'preset') await finish()
    } catch (e) {
      error.value = errorText(e)
    }
  })
}

// The preset being applied (a background job): progress while it runs, the outcome after.
const applying = ref<{ name: string; total: number; copies: boolean } | null>(null)
const running = computed(() => !!applying.value && daemon.job === 'preset')
const done = computed(() => (applying.value ? Math.round(daemon.progress * applying.value.total) : 0))
watch(
  () => daemon.job,
  (j, was) => {
    if (was === 'preset' && j !== 'preset') void finish()
  },
)

async function finish() {
  const a = applying.value
  if (!a) return
  applying.value = null
  let r
  try {
    r = await api.presetRun(a.name)
  } catch (e) {
    error.value = errorText(e)
    return
  }
  if (!r) return
  const ok = r.items.filter((x) => x.changed !== undefined)
  const objects = ok.reduce((n, x) => n + (x.changed ?? 0), 0)
  // Undo writes back what each edit replaced, last first.
  const back = ok.filter((x) => x.previous !== undefined).reverse()
  if (back.length) {
    undoable(`Applied ${a.name}: ${back.length} ${back.length === 1 ? 'value' : 'values'} written.`, async () => {
      const failed: { path: string; error: string }[] = []
      for (const x of back) {
        try {
          await api.setUnityPath(x.path, x.previous!, a.copies)
        } catch (e) {
          failed.push({ path: x.path, error: errorText(e) })
        }
      }
      result.value = { name: a.name, text: `${a.name}: put back ${back.length - failed.length} of ${back.length}.`, failed }
    })
  }
  const copiesNote = objects > ok.length ? ` (${objects} objects with copies)` : ''
  result.value = {
    name: a.name,
    text: r.stopped
      ? `${a.name}: stopped after ${r.items.length} of ${r.total} edits, ${ok.length} written${copiesNote}. The edits already written stay written.`
      : `${a.name}: ${ok.length} of ${r.total} written${copiesNote}.`,
    failed: r.items.filter((x) => x.error).map((x) => ({ path: x.path, error: x.error! })),
  }
}

function removePreset(ev: Event | HTMLElement, p: Preset) {
  confirm(ev, `Delete the preset ${p.name} (${p.edits.length} edits)?`, 'Delete', async () => {
    if (w.recording === p.name) w.recording = null
    await w.deletePreset(p.name)
  })
}

// A preset's other actions in one menu, as address list entries have; Apply stays in view.
const menu = ref<InstanceType<typeof Menu> | null>(null)
const menuFor = ref<Preset | null>(null)
const menuOpen = ref(false)
// The "…" button that opened it: Delete asks next to it (the menu item is gone by then).
let menuButton: HTMLElement | null = null
function openMenu(e: Event, p: Preset) {
  const same = menuOpen.value && menuFor.value?.name === p.name
  menuFor.value = p
  menuButton = e.currentTarget as HTMLElement
  if (same) menu.value?.hide()
  else menu.value?.show(e)
}
const menuItems = computed<MenuItem[]>(() => {
  const p = menuFor.value
  if (!p) return []
  const rec = w.recording === p.name
  return [
    { label: rec ? 'Stop recording' : 'Record', command: () => toggleRecord(p) },
    { label: open.value === p.name ? 'Hide edits' : 'Show edits', command: () => (open.value = open.value === p.name ? null : p.name) },
    { separator: true },
    { label: 'Delete…', class: 'danger', command: () => menuButton && removePreset(menuButton, p) },
  ]
})

function startEdit(p: Preset, i: number) {
  editError.value = ''
  editing.value = { name: p.name, i, path: p.edits[i]!.path, value: p.edits[i]!.value }
  void nextTick(() => document.getElementById(`preset-path-${p.name}-${i}`)?.focus())
}

async function saveEdit(p: Preset) {
  const ed = editing.value
  if (!ed) return
  const path = ed.path.trim()
  const value = ed.value.trim()
  const edits = p.edits.map((e, j) => (j === ed.i ? { path, value } : e))
  await run(`edit${p.name}`, async () => {
    try {
      await api.setPreset(p.name, edits)
      editing.value = null
      await w.loadPresets()
      document.getElementById(`preset-edit-${p.name}-${ed.i}`)?.focus()
    } catch (e) {
      editError.value = errorText(e)
    }
  })
}

function cancelEdit(p: Preset, i: number) {
  editing.value = null
  void nextTick(() => document.getElementById(`preset-edit-${p.name}-${i}`)?.focus())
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
      <h3 id="up-title" class="small">
        <button type="button" class="fold" :aria-expanded="!folded" aria-controls="up-list" @click="folded = !folded">
          <span aria-hidden="true">{{ folded ? '▸' : '▾' }}</span> Presets
          <span class="muted count">{{ w.presets.length }}</span>
        </button>
      </h3>
      <span v-if="folded && w.recording" class="rec small">recording {{ w.recording }}</span>
      <span class="push"></span>
      <Button label="New preset" size="small" text @click="create()" />
    </div>
    <p v-if="!w.presets.length" v-show="!folded" class="muted small">
      A preset keeps values written in the browser (numbers, enums, assets) under a name, and Apply writes them all
      again, after a restart too. Saved with the address list.
    </p>
    <ul v-else v-show="!folded" id="up-list" class="list">
      <li v-for="p in w.presets" :key="p.name">
        <div class="head">
          <span class="name">{{ p.name }}</span>
          <span class="muted small">{{ editCount(p.edits.length) }}</span>
          <span v-if="p.inputs?.length" class="muted small">Inputs: {{ p.inputs.join(', ') }}</span>
          <span v-if="w.recording === p.name" class="rec small">recording</span>
          <span class="push"></span>
          <Button
            label="Apply"
            size="small"
            outlined
            :aria-label="`Apply ${p.name}`"
            :disabled="!p.edits.length || daemon.running || busy(`apply${p.name}`)"
            @click="apply(p)"
          />
          <Button
            v-if="running && applying?.name === p.name"
            label="Stop"
            size="small"
            severity="danger"
            outlined
            :aria-label="`Stop applying ${p.name}`"
            aria-keyshortcuts="Escape"
            @click="daemon.stopJob()"
          />
          <Button
            size="small"
            text
            severity="secondary"
            class="more"
            :aria-label="`Actions for ${p.name}`"
            aria-haspopup="menu"
            :aria-expanded="menuOpen && menuFor?.name === p.name"
            title="Record, show its edits, delete"
            @click="openMenu($event, p)"
          >
            <svg viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" fill="currentColor">
              <circle cx="3" cy="8" r="1.5" />
              <circle cx="8" cy="8" r="1.5" />
              <circle cx="13" cy="8" r="1.5" />
            </svg>
          </Button>
        </div>
        <ol v-if="open === p.name" class="edits">
          <li v-if="!p.edits.length" class="muted small">
            No edits yet. Record, then write values in the browser.
          </li>
          <li v-for="(e, i) in p.edits" :key="i">
            <form
              v-if="editing && editing.name === p.name && editing.i === i"
              class="edit-form"
              @submit.prevent="saveEdit(p)"
              @keydown.esc.stop="cancelEdit(p, i)"
            >
              <InputText
                :id="`preset-path-${p.name}-${i}`"
                v-model="editing.path"
                class="mono grow"
                size="small"
                :aria-label="`Path of edit ${i + 1} in ${p.name}`"
                title="Use {name} for a value asked for when applying"
              />
              <InputText
                v-model="editing.value"
                class="mono grow"
                size="small"
                :aria-label="`Value of edit ${i + 1} in ${p.name}`"
                enterkeyhint="done"
              />
              <span class="muted small">Enter saves, Esc cancels</span>
              <Button type="submit" label="Save" size="small" :aria-label="`Save edit ${i + 1} of ${p.name}`" :disabled="busy(`edit${p.name}`)" />
              <Button
                label="Cancel"
                size="small"
                text
                :aria-label="`Cancel editing edit ${i + 1} of ${p.name}`"
                @click="cancelEdit(p, i)"
              />
              <Message v-if="editError" severity="error" class="grow">{{ editError }}</Message>
            </form>
            <template v-else>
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
              :id="`preset-edit-${p.name}-${i}`"
              label="Edit"
              size="small"
              text
              :aria-label="`Edit ${e.path} in ${p.name}`"
              @click="startEdit(p, i)"
            />
            <Button
              label="Remove"
              size="small"
              text
              :aria-label="`Remove ${e.path} from ${p.name}`"
              @click="removeEdit(p, i)"
            />
            </template>
          </li>
        </ol>
      </li>
    </ul>
    <div v-if="running && applying" class="progress">
      <ProgressBar
        :value="(done / Math.max(applying.total, 1)) * 100"
        :show-value="false"
        class="bar"
        :aria-label="`Applying ${applying.name}`"
      />
      <span role="status" class="small">Applying {{ applying.name }}: {{ done }} of {{ editCount(applying.total) }}</span>
    </div>
    <div v-else-if="result" role="status" class="small">
      <p>{{ result.text }}</p>
      <ul v-if="result.failed.length" class="failed">
        <li v-for="f in result.failed" :key="f.path"><span class="mono">{{ f.path }}</span>: {{ f.error }}</li>
      </ul>
    </div>
    <Message v-if="error" severity="error" closable @close="error = ''">{{ error }}</Message>
    <Menu
      ref="menu"
      :model="menuItems"
      popup
      :aria-label="menuFor ? `Actions for ${menuFor.name}` : undefined"
      @show="menuOpen = true"
      @hide="menuOpen = false"
    />
  </section>
  <UnityAssetPicker
    v-if="picker"
    v-model:open="pickerOpen"
    :kind="picker.kind"
    :like="picker.like"
    :field="picker.field"
    :current="null"
    verb="Use"
    @pick="picked"
  />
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
.edit-form {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.4rem;
  width: 100%;
}
.grow {
  flex: 1 1 14rem;
}
.name {
  font-weight: 600;
}
.progress {
  display: flex;
  align-items: center;
  gap: 0.6rem;
}
.bar {
  flex: 0 0 8rem;
  height: 0.4rem;
}
.fold {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
  border: 0;
  padding: 0.2rem 0;
  background: none;
  color: inherit;
  font: inherit;
  font-weight: 600;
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
.rec {
  color: var(--p-primary-color);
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
