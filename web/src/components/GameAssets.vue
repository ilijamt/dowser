<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Select from 'openvue/select'
import { api, errorText, type GameAsset } from '../api'
import { closeTool } from '../actions'
import { useDaemonStore } from '../stores/daemon'
import { useToolsStore } from '../stores/tools'
import HelpNote from './HelpNote.vue'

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

// A page where no asset has a name from the game's text would repeat the asset column.
const titled = computed(() => items.value.some((a) => a.title))
const described = computed(() => items.value.some((a) => a.text))

const kindOptions = computed(() => [
  { label: `Every kind (${total.value.toLocaleString()})`, value: '' },
  ...kinds.value.map((k) => ({ label: `${k.name} (${k.count.toLocaleString()})`, value: k.name })),
])

async function loadKinds() {
  error.value = ''
  try {
    const r = await api.unityAssetKinds()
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
    const r = await api.unityAssets(kind.value, q.value.trim(), LIMIT)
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
        for a number the game fills in. Change an asset field in the Unity browser; the id is what it stores.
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
        {{ shown.toLocaleString() }} {{ shown === 1 ? 'asset' : 'assets' }}<template v-if="items.length < shown">, the first {{ items.length }} shown; narrow it down</template><template v-if="loading"> …</template>
      </p>
      <div v-if="items.length" class="table-scroll list">
        <table class="ut">
          <thead>
            <tr><th v-if="titled" scope="col">Name</th><th scope="col">Asset</th><th v-if="described" scope="col">Description</th><th scope="col">Id</th></tr>
          </thead>
          <tbody>
            <tr v-for="a in items" :key="a.id">
              <td v-if="titled" class="name">
                <template v-if="a.title">{{ a.title }}</template>
                <span v-else class="muted" title="No name in the game's text">–</span>
              </td>
              <td>
                <span class="mono">{{ a.name }}</span>
                <span v-if="a.class" class="muted small kind">{{ a.class }}</span>
              </td>
              <td v-if="described" class="desc">{{ a.text ?? '' }}</td>
              <td class="id">
                <span class="mono muted small">{{ a.id }}</span>
                <Button
                  :label="copied === a.id ? 'Copied' : 'Copy'"
                  size="small"
                  text
                  :aria-label="`Copy the id of ${a.title ?? a.name}`"
                  @click="copy(a.id)"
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
.name {
  font-weight: 600;
}
.kind {
  display: block;
}
.desc {
  min-width: 16rem;
  max-width: 40rem;
}
.id {
  white-space: nowrap;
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
  .desc {
    min-width: 0;
  }
}
</style>
