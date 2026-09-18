<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import Message from 'openvue/message'
import { unityApi, type UnityClass } from '../api/unity'
import { closeTool } from '../actions'
import { everyCopy } from '../composables/copies'
import { useDaemonStore } from '../stores/daemon'
import { useToolsStore } from '../stores/tools'
import { useUnityStore } from '../stores/unity'
import { useWatchStore } from '../stores/watch'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import UnityBrowse from './UnityBrowse.vue'
import UnityClassSearch from './UnityClassSearch.vue'
import UnityClassView from './UnityClassView.vue'
import UnityPresets from './UnityPresets.vue'

// The Unity card: bookmarks, presets, the browser, then the game's classes (search by name,
// a class's fields and methods), read from the game's memory.
const daemon = useDaemonStore()
const tools = useToolsStore()
const unity = useUnityStore()
const w = useWatchStore()

const cls = ref<UnityClass | null>(null)
// The named path last opened in the browser (the card's body) from elsewhere; null: none.
const browse = ref<string | null>(null)
const browser = ref<InstanceType<typeof UnityBrowse> | null>(null)
const search = ref<InstanceType<typeof UnityClassSearch> | null>(null)

async function load(force = false) {
  await unity.loadInfo(force)
  await search.value?.search()
}

// Presets can change elsewhere (another browser tab, the API); they are not polled.
const refresh = () => Promise.all([load(true), w.loadPresets()])

// Found on first open after each attach (it reads the game's data once).
watch(
  () => [tools.open.unity, daemon.proc?.pid] as const,
  ([open, pid], old) => {
    if (pid !== old?.[1]) {
      cls.value = null
      browse.value = null
    }
    if (open && pid) void load()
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
  const c = await unity.call(() => unityApi.class(index), 'unity')
  if (c) cls.value = c
}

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
</script>

<template>
  <section id="unity-classes" class="card un">
    <header class="toolbar">
      <h2>Unity classes</h2>
      <span v-if="unity.info" class="muted small">
        IL2CPP {{ unity.info.version }} · {{ unity.info.loaded.toLocaleString() }} of {{ unity.info.classes.toLocaleString() }} classes
        loaded
      </span>
      <span class="push"></span>
      <label
        v-if="unity.info"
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
    <Message v-if="unity.infoError" severity="warn" :closable="false">{{ unity.infoError }}</Message>

    <template v-if="unity.info">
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
      <UnityClassSearch ref="search" :selected="cls?.index ?? null" @open="open" />
    </template>

    <ErrorNote at="unity" />
    <UnityClassView v-if="cls" :cls="cls" @open="open" @browse="openBrowse" />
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
/* A section of the card, labelled like the browser's and the presets'. */
h3.section {
  margin: 0.5rem 0 0;
  padding-top: 0.75rem;
  border-top: 1px solid var(--p-content-border-color);
  font-size: var(--text-meta);
  font-weight: 600;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
</style>
