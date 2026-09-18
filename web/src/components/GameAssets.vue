<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Select from 'openvue/select'
import { errorText } from '../api'
import { unityApi, type GameAsset } from '../api/unity'
import { browseUnity, closeTool } from '../actions'
import { useDaemonStore } from '../stores/daemon'
import { useToolsStore } from '../stores/tools'
import HelpNote from './HelpNote.vue'
import { count } from '../format'

// Every asset the game's asset engine knows (weapons, items, ...), by kind, with its name
// and description in the game's own text when it has them: a reference while choosing what
// to put in a field.
const daemon = useDaemonStore()
const tools = useToolsStore()

const LIMIT = 500
const kinds = ref<{ name: string; count: number }[]>([])
const engine = ref('')
const total = ref(0)
const labeled = ref(false)
const kind = ref('')
const q = ref('')
const items = ref<GameAsset[]>([])
const shown = ref(0)
const error = ref('')
const loading = ref(false)

const kindOptions = computed(() => [
  { label: `Every kind (${total.value.toLocaleString()})`, value: '' },
  ...kinds.value.map((k) => ({ label: `${k.name} (${k.count.toLocaleString()})`, value: k.name })),
])

async function loadKinds() {
  error.value = ''
  try {
    const r = await unityApi.assetKinds()
    kinds.value = r.kinds
    engine.value = r.engine
    total.value = r.total
    labeled.value = r.labeled
    await list()
  } catch (e) {
    kinds.value = []
    items.value = []
    error.value = errorText(e)
  }
}

async function list() {
  loading.value = true
  try {
    const r = await unityApi.assets(kind.value, q.value.trim(), 0, LIMIT)
    items.value = r.items
    shown.value = r.total
    error.value = ''
  } catch (e) {
    error.value = errorText(e)
  } finally {
    loading.value = false
  }
}

let timer: ReturnType<typeof setTimeout> | undefined
watch([kind, q], () => {
  clearTimeout(timer)
  timer = setTimeout(() => void list(), 200)
})

// Read on first open after each attach (detecting the engine scans memory once).
watch(
  () => [tools.open.assets, daemon.proc?.pid] as const,
  ([open, pid], old) => {
    if (pid !== old?.[1]) {
      kinds.value = []
      items.value = []
      engine.value = ''
    }
    if (open && pid && !engine.value && !loading.value) void loadKinds()
  },
  { immediate: true },
)

const copied = ref('')
async function copy(id: string) {
  try {
    await navigator.clipboard.writeText(id)
    copied.value = id
    setTimeout(() => {
      if (copied.value === id) copied.value = ''
    }, 1500)
  } catch {
    copied.value = ''
  }
}
</script>

<template>
  <section id="game-assets" class="card ga" aria-labelledby="ga-title">
    <header class="toolbar">
      <h2 id="ga-title">Unity assets</h2>
      <span v-if="engine" class="muted small">
        {{ engine }} · {{ total.toLocaleString() }} assets<template v-if="labeled"> · names from the game's text</template>
      </span>
      <span class="push"></span>
      <Button label="Refresh" size="small" text severity="secondary" :disabled="!daemon.proc" @click="loadKinds()" />
      <Button label="Close" size="small" text severity="secondary" aria-label="Close Unity assets" @click="closeTool('assets')" />
    </header>
    <Message v-if="error" severity="warn" :closable="false">{{ error }}</Message>

    <template v-if="engine">
      <HelpNote lead="What a field that refers to an asset can hold, by kind.">
        The asset engine that recognised the game lists its assets; names and descriptions come from the game's
        own string tables (Unity's Localization package) when it uses them, matched to an asset by spelling. X stands
        for a number the game fills in. Change an asset field in the Unity browser; the id is what it stores. Browse opens a loaded asset itself there (@id).
      </HelpNote>
      <div class="row">
        <div class="field">
          <label id="ga-kind-label" for="ga-kind">Kind</label>
          <Select v-model="kind" input-id="ga-kind" :options="kindOptions" option-label="label" option-value="value" :placeholder="kindOptions[0].label" filter class="w-kind" />
        </div>
        <div class="field grow">
          <label for="ga-q">Search</label>
          <InputText id="ga-q" v-model="q" placeholder="Name, asset or folder" autocomplete="off" spellcheck="false" />
        </div>
      </div>
      <p class="muted small" role="status">
        {{ count(shown, 'asset') }}<template v-if="items.length < shown">, the first {{ items.length }} shown; narrow it down</template><template v-if="loading"> …</template>
      </p>
      <div v-if="items.length" class="table-scroll list">
        <table class="ut">
          <thead>
            <tr><th scope="col">Asset</th><th scope="col">Id</th></tr>
          </thead>
          <tbody>
            <tr v-for="a in items" :key="a.id">
              <td>
                <div class="what">
                  <span v-if="a.title" class="name">{{ a.title }}</span>
                  <span class="line">
                    <span class="mono">{{ a.name }}</span>
                    <span v-if="a.class" class="muted small"> · {{ a.class }}</span>
                  </span>
                  <span v-if="a.text" class="muted small desc">{{ a.text }}</span>
                </div>
              </td>
              <td class="id">
                <span class="mono muted small">{{ a.id }}</span>
                <Button
                  :label="copied === a.id ? 'Copied' : 'Copy'"
                  size="small"
                  text
                  :aria-label="`Copy the id of ${a.title ?? a.name}`"
                  @click="copy(a.id)"
                />
                <Button
                  v-if="a.class"
                  label="Browse"
                  size="small"
                  text
                  :aria-label="`Browse ${a.title ?? a.name}`"
                  title="Open the asset's object in the Unity browser"
                  @click="browseUnity('@' + a.id)"
                />
              </td>
            </tr>
          </tbody>
        </table>
      </div>
    </template>
  </section>
</template>

<style scoped>
.ga {
  container: assets / inline-size;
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
  flex: 1 1 14rem;
}
.w-kind {
  width: 16rem;
  max-width: 100%;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
.list {
  max-height: 32rem;
  overflow-y: auto;
}
.ut {
  width: 100%;
  border-collapse: collapse;
}
.ut th,
.ut td {
  text-align: left;
  padding: 0.3rem 0.6rem 0.3rem 0;
  border-bottom: 1px solid var(--p-content-border-color);
  vertical-align: top;
}
.ut th {
  position: sticky;
  top: 0;
  background: var(--p-content-background);
  font-size: var(--text-meta);
}
.what {
  display: grid;
  gap: 0.1rem;
}
.name {
  font-weight: 600;
}
.line {
  overflow-wrap: anywhere;
}
.desc {
  max-width: 48rem;
}
.id {
  white-space: nowrap;
  width: 1%;
}
@container assets (max-width: 40rem) {
  .ut thead {
    display: none;
  }
  .ut tr {
    display: grid;
    padding: 0.4rem 0;
    border-bottom: 1px solid var(--p-content-border-color);
  }
  .ut td {
    border: 0;
    padding: 0.1rem 0;
  }
  .id {
    width: auto;
  }
}
</style>
