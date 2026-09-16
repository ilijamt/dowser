<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import { api, errorText, type UnityClass, type UnityClassItem, type UnityField, type UnityInfo, type UnityMethod } from '../api'
import { addToList, can, closeTool, findWhat, viewCode, viewMemory } from '../actions'
import { toHex, watchSize } from '../format'
import { ask } from '../composables/ask'
import { everyCopy } from '../composables/copies'
import { useDaemonStore } from '../stores/daemon'
import { useScanStore } from '../stores/scan'
import { useToolsStore } from '../stores/tools'
import { useWatchStore } from '../stores/watch'
import HelpNote from './HelpNote.vue'
import UnityBrowse from './UnityBrowse.vue'
import UnityDict from './UnityDict.vue'
import UnityInstances from './UnityInstances.vue'
import UnityPresets from './UnityPresets.vue'

// A Unity IL2CPP game's classes, read from the game's memory: search by name, then a
// class's fields (offsets, static addresses) and methods (code addresses).
const daemon = useDaemonStore()
const tools = useToolsStore()
const scan = useScanStore()
const w = useWatchStore()

const PAGE = 100
const info = ref<UnityInfo | null>(null)
const problem = ref('')
const query = ref('')
const all = ref(false)
const list = ref<UnityClassItem[]>([])
const total = ref(0)
const loading = ref(false)
const cls = ref<UnityClass | null>(null)
const clsError = ref('')
// An object of the shown class, typed in or picked from Find instances: instance fields
// then resolve to it.
const instance = ref('')
// A dictionary field opened below the fields: where it is held, and its name.
const dict = ref<{ at: string; title: string } | null>(null)
// The named path last opened in the browser (the card's body) from elsewhere; null: none.
const browse = ref<string | null>(null)
const browser = ref<InstanceType<typeof UnityBrowse> | null>(null)
// The instance table of the shown class, while open.
const instances = ref(false)

async function load() {
  problem.value = ''
  try {
    info.value = await api.unity()
  } catch (e) {
    info.value = null
    problem.value = errorText(e)
    return
  }
  await search()
}

// Presets can change elsewhere (another browser tab, the API); they are not polled.
const refresh = () => Promise.all([load(), w.loadPresets()])

async function search(more = false) {
  if (!info.value) return
  // Unfiltered, the list starts with compiler-made classes (<>c, $Burst...); ask for a name.
  if (!query.value.trim()) {
    list.value = []
    total.value = 0
    return
  }
  loading.value = true
  try {
    const r = await api.unityClasses(query.value.trim(), all.value, more ? list.value.length : 0, PAGE)
    list.value = more ? [...list.value, ...r.items] : r.items
    total.value = r.total
  } catch (e) {
    problem.value = errorText(e)
  } finally {
    loading.value = false
  }
}

let timer: ReturnType<typeof setTimeout> | undefined
watch([query, all], () => {
  clearTimeout(timer)
  timer = setTimeout(() => void search(), 250)
})

// Found on first open after each attach (it reads the game's data once).
watch(
  () => [tools.open.unity, daemon.proc?.pid] as const,
  ([open, pid], old) => {
    if (pid !== old?.[1]) {
      info.value = null
      list.value = []
      cls.value = null
      instance.value = ''
      dict.value = null
      browse.value = null
      instances.value = false
    }
    if (open && pid && !info.value) void load()
  },
  { immediate: true },
)

// Another card asked for a path (Browse on an asset).
watch(
  () => tools.browse,
  (p) => {
    if (p === null) return
    tools.browse = null
    openBrowse(p)
  },
  { immediate: true },
)

async function open(index: number) {
  clsError.value = ''
  try {
    cls.value = await api.unityClass(index)
    instance.value = ''
    methodQuery.value = ''
    dict.value = null
    instances.value = false
  } catch (e) {
    clsError.value = errorText(e)
  }
}

const full = (c: { namespace: string; name: string }) => (c.namespace ? `${c.namespace}.${c.name}` : c.name)
const staticFields = computed(() => cls.value?.fields.filter((f) => f.static) ?? [])
const instanceFields = computed(() => cls.value?.fields.filter((f) => !f.static) ?? [])

// IL2CPP gives field offsets within a boxed object, after its 16-byte header. A struct
// stored as is (a Quantum component in frame memory) has no header.
const isStruct = computed(() => cls.value?.parent?.namespace === 'System' && cls.value.parent.name === 'ValueType')
const memOffset = (f: UnityField) => BigInt(f.offset) - (isStruct.value ? 0x10n : 0n)

/**
 * The address list base of a field: its static address, or the object plus its offset.
 * The object may be a variable (`$obj`), so the entry follows a catcher.
 */
function fieldBase(f: UnityField): string | null {
  if (f.static) return f.address
  const obj = instance.value.trim()
  const off = memOffset(f)
  if (!obj || off < 0n) return null
  if (/^\$[A-Za-z_][A-Za-z0-9_]*$/.test(obj)) return off ? `${obj}+${toHex(off)}` : obj
  try {
    return toHex(BigInt(obj) + off)
  } catch {
    return null
  }
}

const isDict = (f: UnityField) => f.type.startsWith('Dictionary<')

// A class can have hundreds of methods: folded, with a name filter.
const methodQuery = ref('')
const methods = computed(() => {
  const q = methodQuery.value.trim().toLowerCase()
  return cls.value?.methods.filter((m) => !q || m.name.toLowerCase().includes(q)) ?? []
})

// Bookmarks: variables holding a named path (Save as variable in the browser), saved with
// the address list, so a place found once is one tap away after a restart or an update.
const bookmarks = computed(() =>
  w.vars.filter((v) => !v.catch && (v.base.includes('::') || v.base.startsWith('@')) && !v.offsets.length),
)
function openBrowse(p: string) {
  // The same path again (a bookmark clicked twice) still goes back there.
  if (browse.value === p) browser.value?.go(p)
  browse.value = p
  void Promise.resolve().then(() => document.getElementById('ub-title')?.scrollIntoView({ behavior: 'smooth' }))
}

// A path step names a property's backing field by the property's name.
const stepName = (n: string) => /^<(.+)>k__BackingField$/.exec(n)?.[1] ?? n
function browseStatic(f: UnityField) {
  if (cls.value) openBrowse(`${full(cls.value)}::${stepName(f.name)}`)
}

/** An instance field's path in the browser, when the object is a bookmark ($name of a path). */
function browsePath(f: UnityField): string | null {
  const m = /^\$([A-Za-z_][A-Za-z0-9_]*)$/.exec(instance.value.trim())
  const v = m && bookmarks.value.find((b) => b.name === m[1])
  return v ? `$${v.name}.${stepName(f.name)}` : null
}

function openDict(f: UnityField) {
  const at = fieldBase(f)
  if (at && cls.value) dict.value = { at, title: `${cls.value.name}.${f.name}` }
}

async function addField(f: UnityField) {
  // A static field by name, so the entry finds it again after an update.
  const base = f.static && cls.value ? `${full(cls.value)}::${stepName(f.name)}` : fieldBase(f)
  if (!base || !f.valueType) return
  await addToList(base, f.valueType)
  // Name it after the field, so the list says what it is.
  const added = w.items.at(-1)
  if (added && !added.label) await w.patch(added.id, { label: `${cls.value?.name}.${f.name}` })
}

// Objects start with their class pointer, so a search for it finds the instances.
async function findInstances() {
  const c = cls.value
  if (!c) return
  await scan.addTab()
  await scan.startScan({ type: 'uint64', op: 'eq', value: c.address, value2: '', aligned: true, pause: false })
  const tab = scan.tab
  if (tab !== undefined) await scan.renameTab(tab, c.name.slice(0, 32))
  document.getElementById('scan-heading')?.scrollIntoView({ behavior: 'smooth' })
}

// The first argument (rcx under Windows x64, rdi under System V on a native Linux build):
// `this` for an instance method.
async function catchArg(m: UnityMethod) {
  const c = cls.value
  if (!m.code || !c) return
  const reg = info.value?.firstArg ?? 'rcx'
  const name = await ask({
    title: `Catch ${m.name}'s ${m.static ? 'first argument' : 'object'}`,
    label: 'Variable name',
    value: c.name.replace(/[^A-Za-z0-9_]/g, '').replace(/^[^A-Za-z_]/, '_').slice(0, 24).toLowerCase() || 'obj',
    ok: 'Catch',
    hint:
      `Patches the game's code at ${m.code} to keep ${reg} each time ${c.name}.${m.name} runs, until you ` +
      `uninstall or detach. ${reg} holds ${m.static ? 'its first argument' : 'the object it runs on'}. Name: a letter ` +
      'or _, then letters, digits or _.',
    pattern: '[A-Za-z_][A-Za-z0-9_]{0,31}',
  })
  if (!name) return
  await w.setCatch(name, m.code, reg)
  await w.installCatch(name)
}
</script>

<template>
  <section id="unity-classes" class="card un">
    <header class="toolbar">
      <h2>Unity classes</h2>
      <span v-if="info" class="muted small">
        IL2CPP {{ info.version }} · {{ info.loaded.toLocaleString() }} of {{ info.classes.toLocaleString() }} classes
        loaded
      </span>
      <span class="push"></span>
      <label
        v-if="info"
        class="check small"
        title="Writes from this card also go to the copies the game keeps of an object (one per frame, say), which would otherwise overwrite the change"
      >
        <Checkbox v-model="everyCopy" binary /> Every copy
      </label>
      <Button label="Refresh" size="small" text severity="secondary" :disabled="!daemon.proc" @click="refresh()" />
      <Button
        label="Close"
        size="small"
        text
        severity="secondary"
        aria-label="Close Unity classes"
        @click="closeTool('unity')"
      />
    </header>
    <Message v-if="problem" severity="warn" :closable="false">{{ problem }}</Message>

    <template v-if="info">
      <HelpNote lead="The game's C# classes, read from its memory: fields with offsets, statics, methods.">
        Classes appear once the game uses them; tick "not loaded yet" to see every name. Static fields have fixed
        addresses for the session; instance fields need an object of the class (Instances lists them). A method's
        address can be hooked with a catcher, which keeps the object it runs on.
      </HelpNote>
      <nav v-if="bookmarks.length" class="marks" aria-label="Bookmarks">
        <span class="muted small">Bookmarks</span>
        <Button
          v-for="b in bookmarks"
          :key="b.name"
          :label="'$' + b.name"
          size="small"
          outlined
          class="mono"
          :title="b.base"
          :aria-label="'Browse $' + b.name + ': ' + b.base"
          @click="openBrowse('$' + b.name)"
        />
      </nav>
      <UnityPresets @browse="openBrowse" />
      <UnityBrowse ref="browser" :start="browse ?? ''" />
      <h3 class="section">Classes</h3>
      <div class="row">
        <div class="field grow">
          <label for="un-q">Class</label>
          <InputText
            id="un-q"
            v-model="query"
            class="mono"
            placeholder="Name or Namespace.Name"
            autocomplete="off"
            spellcheck="false"
          />
        </div>
        <label class="check"><Checkbox v-model="all" binary /> Also classes not loaded yet</label>
      </div>
      <p class="muted small" role="status">
        <template v-if="!query.trim()">Type a class name to list matching classes, e.g. Player or Manager.</template>
        <template v-else>
          {{ total.toLocaleString() }} {{ total === 1 ? 'class' : 'classes' }}<template v-if="loading"> …</template>
        </template>
      </p>
      <div v-if="list.length" class="table-scroll list">
        <table class="ut">
          <tbody>
            <tr v-for="c in list" :key="c.index" :class="{ on: cls?.index === c.index, off: !c.address }">
              <td>
                <button type="button" class="link mono" :disabled="!c.address" @click="open(c.index)">
                  {{ c.name }}
                </button>
              </td>
              <td class="mono muted small">{{ c.namespace }}</td>
              <td class="muted small">{{ c.address ? '' : 'not loaded' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <Button
        v-if="list.length < total"
        :label="`Show more (${(total - list.length).toLocaleString()} left)`"
        size="small"
        text
        @click="search(true)"
      />
    </template>

    <Message v-if="clsError" severity="error" closable @close="clsError = ''">{{ clsError }}</Message>
    <article v-if="cls" class="detail" aria-labelledby="un-class">
      <header class="toolbar">
        <h3 id="un-class" class="mono">{{ full(cls) }}</h3>
        <span class="mono muted small">{{ cls.address }}</span>
        <span class="push"></span>
        <Button
          label="Instances"
          size="small"
          outlined
          :disabled="daemon.running"
          :aria-expanded="instances"
          title="A table of the class's objects, with fields of your choice"
          @click="instances = !instances"
        />
        <Button
          label="Find instances"
          size="small"
          text
          :disabled="daemon.running"
          title="A new search tab with the scan for the class pointer, to narrow down with next scans"
          @click="findInstances()"
        />
      </header>
      <p v-if="cls.parent" class="small">
        Inherits from
        <button type="button" class="link mono" :disabled="!cls.parent.address" @click="open(cls.parent.index)">
          {{ full(cls.parent) }}
        </button>
        <span class="muted"> (its fields are listed there)</span>
      </p>
      <UnityInstances
        v-if="instances"
        :index="cls.index"
        :name="cls.name"
        :fields="instanceFields"
        :parent="cls.parent"
        @browse="openBrowse"
        @close="instances = false"
      />

      <template v-if="staticFields.length">
        <h4>Static fields</h4>
        <p class="muted small">
          <template v-if="cls.staticFields">Stored at <span class="mono">{{ cls.staticFields }}</span> this session.</template>
          <template v-else>No storage yet: the class's static constructor has not run.</template>
        </p>
        <div class="table-scroll">
          <table class="ut">
            <thead>
              <tr><th scope="col">Offset</th><th scope="col">Name</th><th scope="col">Type</th><th scope="col">Address</th><th scope="col"><span class="sr-only">Actions</span></th></tr>
            </thead>
            <tbody>
              <tr v-for="f in staticFields" :key="f.name">
                <td class="mono muted">{{ f.literal ? 'const' : f.offset }}</td>
                <td class="mono">{{ f.name }}</td>
                <td class="mono muted">{{ f.type }}</td>
                <td class="mono">{{ f.address ?? '–' }}</td>
                <td class="acts">
                  <template v-if="f.address">
                    <Button v-if="can.viewMemory" label="View memory" size="small" text @click="viewMemory(f.address)" />
                    <Button label="Browse" size="small" text :aria-label="`Browse ${f.name}`" @click="browseStatic(f)" />
                    <Button v-if="isDict(f)" label="Open" size="small" text :aria-label="`Open ${f.name}`" @click="openDict(f)" />
                    <Button v-if="f.valueType" label="Add to list" size="small" text :aria-label="`Add to list: ${f.name}`" @click="addField(f)" />
                    <Button
                      v-if="can.trace && f.valueType && watchSize(f.valueType)"
                      label="Find what writes"
                      size="small"
                      text
                      @click="findWhat(f.address, f.valueType, 'write')"
                    />
                  </template>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </template>

      <template v-if="instanceFields.length">
        <h4>Instance fields</h4>
        <div class="row">
          <div class="field">
            <label for="un-obj">Object</label>
            <InputText id="un-obj" v-model="instance" class="mono w-addr" placeholder="0x… or $variable" autocomplete="off" spellcheck="false" />
          </div>
          <Button v-if="instance && can.viewMemory" label="View memory" size="small" text @click="viewMemory(instance)" />
        </div>
        <p class="muted small">
          <template v-if="isStruct">
            A struct: offsets are from its first byte (as Quantum components sit in frame memory).
          </template>
          <template v-else>An object: offsets are from its start, its class pointer.</template>
          A variable such as a catcher's <span class="mono">$name</span> keeps the entries valid across restarts; with
          a bookmark, Browse opens a field in the browser.
        </p>
        <div class="table-scroll">
          <table class="ut">
            <thead>
              <tr><th scope="col">Offset</th><th scope="col">Name</th><th scope="col">Type</th><th scope="col"><span class="sr-only">Actions</span></th></tr>
            </thead>
            <tbody>
              <tr v-for="f in instanceFields" :key="f.name">
                <td class="mono muted">{{ toHex(memOffset(f)) }}</td>
                <td class="mono">{{ f.name }}</td>
                <td class="mono muted">{{ f.type }}</td>
                <td class="acts">
                  <template v-if="fieldBase(f)">
                    <Button v-if="can.viewMemory" label="View memory" size="small" text @click="viewMemory(fieldBase(f)!)" />
                    <Button
                      v-if="browsePath(f)"
                      label="Browse"
                      size="small"
                      text
                      :aria-label="`Browse ${f.name}`"
                      @click="openBrowse(browsePath(f)!)"
                    />
                    <Button v-if="isDict(f)" label="Open" size="small" text :aria-label="`Open ${f.name}`" @click="openDict(f)" />
                    <Button v-if="f.valueType" label="Add to list" size="small" text :aria-label="`Add to list: ${f.name}`" @click="addField(f)" />
                  </template>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </template>

      <UnityDict v-if="dict" :at="dict.at" :title="dict.title" closable @close="dict = null" />

      <details v-if="cls.methods.length" class="methods">
        <summary>
          <h4>Methods ({{ cls.methods.length.toLocaleString() }})</h4>
        </summary>
        <div class="field">
          <label for="un-mq">Filter</label>
          <InputText id="un-mq" v-model="methodQuery" class="mono w-addr" placeholder="Method name" autocomplete="off" spellcheck="false" />
        </div>
        <div class="table-scroll">
          <table class="ut">
            <thead>
              <tr><th scope="col">Name</th><th scope="col">Returns</th><th scope="col">Code</th><th scope="col"><span class="sr-only">Actions</span></th></tr>
            </thead>
            <tbody>
              <tr v-for="(m, i) in methods" :key="i">
                <td class="mono">
                  {{ m.name }}<span class="muted">({{ m.params ? `${m.params} ${m.params === 1 ? 'arg' : 'args'}` : '' }})</span>
                  <span v-if="m.static" class="muted small"> static</span>
                </td>
                <td class="mono muted">{{ m.returns }}</td>
                <td class="mono small">{{ m.code ?? m.address ?? '–' }}</td>
                <td class="acts">
                  <template v-if="m.address">
                    <Button v-if="can.viewMemory" label="View memory" size="small" text @click="viewMemory(m.address)" />
                    <Button
                      v-if="can.viewMemory && m.code"
                      label="View code"
                      :aria-label="`View code: ${m.name}`"
                      size="small"
                      text
                      title="Show the method's code in the memory viewer"
                      @click="viewCode(m.code)"
                    />
                    <Button
                      v-if="daemon.has('catchers') && m.code && (!m.static || m.params)"
                      label="Catch"
                      size="small"
                      text
                      :title="`Hook this method and keep ${m.static ? 'its first argument' : 'the object it runs on'} in a variable`"
                      @click="catchArg(m)"
                    />
                  </template>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </details>
    </article>
  </section>
</template>

<style scoped>
.un {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.push {
  flex: 1;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem 1rem;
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
.grow {
  flex: 1 1 16rem;
}
.marks {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.4rem;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.list {
  max-height: 18rem;
  overflow-y: auto;
}
.ut {
  width: 100%;
  border-collapse: collapse;
}
.ut th,
.ut td {
  text-align: left;
  padding: 0.25rem 0.5rem 0.25rem 0;
  border-bottom: 1px solid var(--p-content-border-color);
  vertical-align: top;
}
.ut tr.on td {
  background: var(--p-highlight-background);
}
.ut tr.off .link {
  color: var(--p-text-muted-color);
}
.acts {
  white-space: nowrap;
}
/* A static field has up to five actions: they wrap instead of running off the card. */
.detail .acts {
  white-space: normal;
}
.methods summary {
  cursor: pointer;
}
.methods summary h4 {
  display: inline;
}
.methods[open] summary {
  margin-bottom: 0.5rem;
}
.link {
  background: none;
  border: 0;
  padding: 0;
  font: inherit;
  color: var(--p-primary-color);
  cursor: pointer;
  text-align: left;
}
.link:disabled {
  cursor: default;
}
.detail {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
  border-top: 1px solid var(--p-content-border-color);
  padding-top: 0.75rem;
}
h3 {
  margin: 0;
  font-size: var(--text-h3);
}
/* A section of the card, labelled like the browser's and the presets'. */
h3.section {
  margin-top: 0.5rem;
  padding-top: 0.75rem;
  border-top: 1px solid var(--p-content-border-color);
  font-size: var(--text-meta);
  font-weight: 600;
}
h4 {
  margin: 0.5rem 0 0;
  font-size: var(--text-meta);
  font-weight: 600;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
.w-addr {
  width: 15rem;
  max-width: 100%;
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}
</style>
