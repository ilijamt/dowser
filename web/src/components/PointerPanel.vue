<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import Message from 'openvue/message'
import ProgressBar from 'openvue/progressbar'
import Select from 'openvue/select'
import type { PointerStatus } from '../api'
import { closeTool } from '../actions'
import { formatDuration, percent, sentence } from '../format'
import { usePointerStore } from '../stores/pointers'
import { useDaemonStore } from '../stores/daemon'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import PathTable from './PathTable.vue'
import PointerRescanForm from './PointerRescanForm.vue'
import PointerScanForm from './PointerScanForm.vue'
import PointerTargets from './PointerTargets.vue'
import SavedLists from './SavedLists.vue'
import TabBar from './TabBar.vue'

// Cheat Engine's "pointer scan for this address": paths from a module that lead to the
// address, so it can be found again after the game restarts.
const p = usePointerStore()
const daemon = useDaemonStore()

const formError = ref('')
const pct = computed(() => percent(daemon.progress))
const info = computed(() => p.result)
// A pointer scan that finished with nothing; rescans and loaded lists are not hinted.
const noPaths = computed(() => {
  const i = info.value
  return !!i && !p.running && !i.count && !i.rescans && !i.file && !i.stopped && !i.truncated && !!i.address
})
const compareWith = ref('')
const compareOptions = computed(() => p.files.map((f) => f.name).filter((n) => n !== info.value?.file))

const describe = (t: PointerStatus) =>
  t.count || t.address || t.file || t.durationMs ? t.count.toLocaleString() : 'new'

const pathsLost = (t: PointerStatus) =>
  t.count ? `Its ${t.count.toLocaleString()} ${t.count === 1 ? 'path is' : 'paths are'} lost.` : ''

const summary = computed(() => {
  if (p.running) {
    const phase = daemon.status?.phase
    if (phase === 'rescan') {
      return p.checking
        ? `Checking the paths about once a second for ${p.checking} s; keep playing… ${pct.value}%`
        : `Checking every path… ${pct.value}%`
    }
    return phase === 'paths'
      ? `Following pointers… ${pct.value}%`
      : `Reading memory into the pointer map… ${pct.value}%`
  }
  const i = info.value
  if (!i) return ''
  const took = formatDuration(i.durationMs)
  const from = i.file ? ` from "${i.file}"` : ''
  if (i.rescans) {
    return `${i.count.toLocaleString()} paths${from} left after ${i.rescans} rescan${i.rescans > 1 ? 's' : ''} (last took ${took})`
  }
  if (!i.durationMs) return `${i.count.toLocaleString()} paths${from}`
  const map = i.entries ? `, ${i.entries.toLocaleString()} pointers in memory` : ''
  return `${i.count.toLocaleString()} paths to ${i.address} in ${took}${map}`
})
</script>

<template>
  <section id="pointer-scan" class="card pointers">
    <header class="toolbar">
      <h2>Pointer scan</h2>
      <SavedLists
        v-if="daemon.has('files')"
        kind="pointers"
        :files="p.files"
        :error="p.filesError"
        :can-save="!!info?.count"
        save-label="Save these paths as"
        :suggest="p.info?.file"
        load-label="Load into this tab"
        load-title="Replaces this tab's paths"
        :replaces="info?.count ? `this tab's ${info.count.toLocaleString()} ${info.count === 1 ? 'path' : 'paths'}` : ''"
        :disabled="p.running"
        @save="p.save"
        @load="p.loadFile"
        @remove="p.deleteFile"
        @uploaded="p.loadFiles"
      >
        <form v-if="info?.count && compareOptions.length" class="row" @submit.prevent="p.compare(compareWith)">
          <div class="field">
            <label id="ps-compare-label" for="ps-compare">Keep only paths also in</label>
            <Select
              v-model="compareWith"
              input-id="ps-compare"
              :options="compareOptions"
              placeholder="a saved list"
            />
          </div>
          <Button
            type="submit"
            label="Compare"
            size="small"
            severity="secondary"
            :disabled="p.running || !compareOptions.includes(compareWith)"
          />
          <small class="muted hint">
            Saved a list in an earlier game session? Paths found in both sessions usually survive restarts.
          </small>
        </form>
      </SavedLists>
      <Button
        label="Close"
        size="small"
        text
        severity="secondary"
        class="close"
        aria-label="Close pointer scan"
        @click="closeTool('pointers')"
      />
    </header>
    <TabBar
      :tabs="p.tabs"
      :active="p.tab"
      noun="Pointers"
      what="pointer scan"
      :describe="describe"
      :running="daemon.status?.pointerTab"
      running-title="Running"
      kind="pointer scan"
      new-title="Another independent list of paths"
      :close-disabled="p.running"
      :close-loses="pathsLost"
      @select="p.tab = $event"
      @add="p.addTab()"
      @rename="(_, name) => p.renameTab(name)"
      @close="p.closeTab()"
    />
    <HelpNote lead="Finds pointer chains from a game module to an address; a chain usually survives a restart.">
      Unlike the address itself, a chain of pointers from a module usually still works after the game restarts. Use
      <em>Find pointers</em> on an address list entry, or type the address. After a restart, attach to the new process
      and rescan the paths below until a few are left.
    </HelpNote>

    <PointerScanForm v-model:error="formError" />
    <PointerRescanForm v-if="info && !info.error?.startsWith('the pointer map')" />

    <Message v-if="formError" severity="error">{{ formError }}</Message>
    <ErrorNote at="pointers" />
    <Message v-if="info?.error" severity="error">{{ sentence(info.error) }}</Message>
    <Message v-else-if="info?.truncated" severity="warn">
      Stopped at the path limit. Lower Max level or Max offset, or pick a module in Starting in, to get fewer and
      shorter paths.
    </Message>
    <Message v-else-if="noPaths" severity="info">
      No paths found. Raise Max offset (to 10000, say: a value deep in an array or a large object sits thousands of
      bytes into it) or Max level, and scan again. Some values have no stable pointer at all.
    </Message>
    <Message v-else-if="info?.stopped" severity="warn">
      {{
        info.rescans
          ? 'Stopped before the end; these paths held until then.'
          : 'Stopped before the end; these are the paths found so far.'
      }}
    </Message>

    <div v-if="p.running || info" class="progress">
      <ProgressBar :value="p.running ? pct : 0" :show-value="false" class="bar" aria-label="Pointer scan progress" />
      <span role="status">{{ summary }}</span>
      <Button v-if="info?.count" type="button" label="Refresh values" size="small" text @click="p.load()" />
      <Button
        v-if="info?.count && !p.running"
        type="button"
        label="Where do they lead?"
        size="small"
        text
        :loading="p.targetsBusy"
        title="Resolves every path now and counts the addresses they lead to"
        @click="p.loadTargets()"
      />
    </div>
    <PointerTargets v-if="!p.running" />
    <PathTable v-if="info?.count && !p.running" />
  </section>
</template>

<style scoped>
.close {
  margin-left: auto;
}
.pointers {
  display: flex;
  flex-direction: column;
  gap: 0.75rem;
}
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.75rem;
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
.hint {
  flex-basis: 100%;
}
.progress {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  flex-wrap: wrap;
}
.bar {
  width: 10rem;
  height: 0.4rem;
}
</style>
