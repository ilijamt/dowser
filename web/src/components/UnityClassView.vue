<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import type { UnityClass, UnityField, UnityMethod } from '../api/unity'
import { addressActions, can, viewCode, viewMemory } from '../actions'
import { count, toHex, watchSize } from '../format'
import { ask } from '../composables/ask'
import { useDaemonStore } from '../stores/daemon'
import { useScanStore } from '../stores/scan'
import { useUnityStore } from '../stores/unity'
import { useWatchStore } from '../stores/watch'
import { addPath } from '../unityPath'
import AddressButtons from './AddressButtons.vue'
import UnityDict from './UnityDict.vue'
import UnityInstances from './UnityInstances.vue'

// A class of the game: its parent, static fields (addresses for the session), instance
// fields resolved against an object typed in, and methods (code addresses, catchers).
const props = defineProps<{ cls: UnityClass }>()
const emit = defineEmits<{ open: [index: number]; browse: [path: string] }>()
const daemon = useDaemonStore()
const scan = useScanStore()
const unity = useUnityStore()
const w = useWatchStore()

// An object of the shown class, typed in or picked from Find instances: instance fields
// then resolve to it.
const instance = ref('')
// A dictionary field opened below the fields: where it is held, and its name.
const dict = ref<{ at: string; title: string } | null>(null)
// The instance table of the shown class, while open.
const instances = ref(false)
// A class can have hundreds of methods: folded, with a name filter.
const methodQuery = ref('')
// Each class opened (again) starts afresh.
watch(
  () => props.cls,
  () => {
    instance.value = ''
    methodQuery.value = ''
    dict.value = null
    instances.value = false
  },
)

const full = (c: { namespace: string; name: string }) => (c.namespace ? `${c.namespace}.${c.name}` : c.name)
const staticFields = computed(() => props.cls.fields.filter((f) => f.static))
const instanceFields = computed(() => props.cls.fields.filter((f) => !f.static))

// IL2CPP gives field offsets within a boxed object, after its 16-byte header. A struct
// stored as is (a Quantum component in frame memory) has no header.
const isStruct = computed(() => props.cls.parent?.namespace === 'System' && props.cls.parent.name === 'ValueType')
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
const methods = computed(() => {
  const q = methodQuery.value.trim().toLowerCase()
  return props.cls.methods.filter((m) => !q || m.name.toLowerCase().includes(q))
})

// A path step names a property's backing field by the property's name.
const stepName = (n: string) => /^<(.+)>k__BackingField$/.exec(n)?.[1] ?? n
const browseStatic = (f: UnityField) => emit('browse', `${full(props.cls)}::${stepName(f.name)}`)

/** An instance field's path in the browser, when the object is a bookmark ($name of a path). */
function browsePath(f: UnityField): string | null {
  const m = /^\$([A-Za-z_][A-Za-z0-9_]*)$/.exec(instance.value.trim())
  const v = m && w.vars.find((b) => b.name === m[1] && !b.catch && (b.base.includes('::') || b.base.startsWith('@')) && !b.offsets.length)
  return v ? `$${v.name}.${stepName(f.name)}` : null
}

function openDict(f: UnityField) {
  const at = fieldBase(f)
  if (at) dict.value = { at, title: `${props.cls.name}.${f.name}` }
}

async function addField(f: UnityField) {
  // A static field by name, so the entry finds it again after an update.
  const base = f.static ? `${full(props.cls)}::${stepName(f.name)}` : fieldBase(f)
  if (base && f.valueType) await addPath(base, f.valueType, `${props.cls.name}.${f.name}`)
}

// Objects start with their class pointer, so a search for it finds the instances.
async function findInstances() {
  const c = props.cls
  await scan.addTab()
  await scan.startScan({ type: 'uint64', op: 'eq', value: c.address, value2: '', aligned: true, pause: false })
  const tab = scan.tab
  if (tab !== undefined) await scan.renameTab(tab, c.name.slice(0, 32))
  document.getElementById('scan-heading')?.scrollIntoView({ behavior: 'smooth' })
}

// The first argument (rcx under Windows x64, rdi under System V on a native Linux build):
// `this` for an instance method.
async function catchArg(m: UnityMethod) {
  const c = props.cls
  if (!m.code) return
  const reg = unity.info?.firstArg ?? 'rcx'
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
      <button type="button" class="link mono" :disabled="!cls.parent.address" @click="emit('open', cls.parent.index)">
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
      @browse="(p) => emit('browse', p)"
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
                  <AddressButtons :actions="addressActions(f.address, 'uint8', { only: ['view'] })" />
                  <Button label="Browse" size="small" text :aria-label="`Browse ${f.name}`" @click="browseStatic(f)" />
                  <Button v-if="isDict(f)" label="Open" size="small" text :aria-label="`Open ${f.name}`" @click="openDict(f)" />
                  <Button v-if="f.valueType" label="Add to list" size="small" text :aria-label="`Add to list: ${f.name}`" @click="addField(f)" />
                  <AddressButtons
                    v-if="f.valueType && watchSize(f.valueType)"
                    :actions="addressActions(f.address, f.valueType, { only: ['writes'] })"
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
                    @click="emit('browse', browsePath(f)!)"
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
                {{ m.name }}<span class="muted">({{ m.params ? count(m.params, 'arg') : '' }})</span>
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
                    v-if="can.catchers && m.code && (!m.static || m.params)"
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
</template>

<style scoped>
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
.push {
  flex: 1;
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
/* A static field has up to five actions: they wrap instead of running off the card. */
.acts {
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
