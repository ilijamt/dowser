<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Select from 'openvue/select'
import Textarea from 'openvue/textarea'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import { can, closeTool } from '../actions'
import type { RepoFile } from '../api'
import { ask } from '../composables/ask'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { useKnowledgeStore } from '../stores/knowledge'

const k = useKnowledgeStore()
const guard = useGuard()
const { busy, run } = usePending()

const text = ref('')
watch(
  () => k.notes?.text,
  (t) => {
    text.value = t ?? ''
  },
  { immediate: true },
)
const changed = computed(() => !!k.notes && text.value !== k.notes.text)
const save = () => run('save', () => k.saveNotes(text.value))
const onKey = (e: KeyboardEvent) => {
  if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && changed.value) {
    e.preventDefault()
    void save()
  }
}

const STATE: Record<RepoFile['state'], string> = {
  same: 'same',
  differs: 'differs',
  local: 'only here',
  remote: 'only in the repository',
}
const fmtSize = (n?: number) => (n == null ? '' : n < 1024 ? `${n} B` : `${(n / 1024).toFixed(1)} KB`)
const remoteFiles = computed(() => k.repo?.files.filter((f) => f.state === 'remote' || f.state === 'differs') ?? [])
const localFiles = computed(() => k.repo?.files.filter((f) => f.state === 'local' || f.state === 'differs') ?? [])

const download = (e: Event, f?: RepoFile) => {
  const files = f ? [f.path] : undefined
  const differs = f ? f.state === 'differs' : remoteFiles.value.some((x) => x.state === 'differs')
  if (!differs) return run('download', () => k.download(files))
  guard.confirm(
    e,
    f ? `Replace your ${f.path} with the repository's?` : 'Replace your files that differ with the repository\'s?',
    'Replace',
    () => run('download', () => k.download(files, true)),
  )
}
// Files that differ are kept by a plain download; this fetches only what is missing here.
const downloadMissing = () => run('download', () => k.download())

async function upload(f?: RepoFile) {
  const title = await ask({
    title: f ? `Upload ${f.path}` : 'Upload changes',
    label: 'Pull request title',
    value: `${k.repo?.game ?? 'Game'}: ${f ? f.path : 'notes and saved lists'}`,
    ok: 'Open pull request',
    hint: 'Public: anyone can read it once opened. The repository\'s maintainers review it before it is shared.',
    maxlength: 200,
  })
  if (title === null) return
  await run('upload', () => k.upload(f ? [f.path] : undefined, title))
}

const working = computed(() => busy('download') || busy('upload') || busy('check'))
</script>

<template>
  <section id="knowledge" class="card kb" aria-labelledby="knowledge-heading">
    <header class="toolbar">
      <h2 id="knowledge-heading">Knowledge</h2>
      <span v-if="k.notes" class="muted">{{ k.notes.game }}</span>
      <span class="push"></span>
      <Button label="Close" size="small" text severity="secondary" aria-label="Close knowledge" @click="closeTool('knowledge')" />
    </header>

    <HelpNote lead="Notes on this game, kept by dowser with its saved lists.">
      What was found where, which pointer paths and catchers hold, what did not work. Start with a short summary, then
      one <code>## </code> section per value: AI agents (MCP) see the summary and the section titles when they attach,
      and read a section when they need it. Each save records the game's version, so notes from an older version are marked.
      A section that holds only on some platforms carries them in its title, <code>## Shells [proton]</code> (tags
      <code>linux</code>, <code>windows</code>, <code>macos</code>, <code>proton</code>, <code>native</code>); this game
      here is <code>{{ k.notes?.platform.join(' ') }}</code>.
    </HelpNote>

    <template v-if="k.notes">
      <div class="field">
        <label for="kb-notes">Notes (Markdown)</label>
        <Textarea
          id="kb-notes"
          v-model="text"
          class="mono"
          rows="10"
          spellcheck="false"
          aria-describedby="kb-version"
          aria-keyshortcuts="Control+Enter"
          @keydown="onKey"
        />
        <small id="kb-version" class="muted" :class="{ warn: k.notes.stale }">
          <template v-if="!k.notes.text">No notes yet.</template>
          <template v-else-if="k.notes.stale">
            Written for another version of the game: offsets and code addresses may have moved.
          </template>
          <template v-else-if="k.notes.written">Written for this version of the game.</template>
          <template v-if="k.notes.text && k.notes.writtenOn"> Written on {{ k.notes.writtenOn }}.</template>
        </small>
      </div>
      <div class="row">
        <Button label="Save notes" size="small" :disabled="!changed || busy('save')" @click="save" />
        <Button v-if="changed" label="Revert" size="small" text severity="secondary" @click="text = k.notes.text" />
      </div>
    </template>
    <ErrorNote at="knowledge" />

    <template v-if="can.repo">
      <h3 class="sub">Shared repository</h3>
      <div v-if="(k.repos?.length ?? 0) > 1" class="row">
        <label id="kb-repo-label" for="kb-repo">Repository</label>
        <Select
          :model-value="k.selected"
          input-id="kb-repo"
          :options="k.repos ?? []"
          option-label="repo"
          option-value="repo"
          size="small"
          :disabled="working"
          @update:model-value="k.pick"
        />
      </div>
      <p v-else-if="k.repos && !k.repos.length" class="muted small">No repository is set in dowser's settings.</p>
      <div v-if="k.selected" class="row">
        <Button
          :label="k.repo ? 'Check again' : 'Compare with the repository'"
          size="small"
          outlined
          :disabled="working"
          @click="run('check', k.check)"
        />
        <a v-if="k.repo" :href="k.repo.url" target="_blank" rel="noopener noreferrer">{{ k.repo.repo }}</a>
        <span v-if="k.repo && !k.repo.canUpload" class="muted small">Download only: no upload token is set.</span>
      </div>

      <template v-if="k.repo">
        <p v-if="k.repo.stale" class="muted small warn">The repository's pack was written for another version of the game.</p>
        <p v-if="!k.repo.files.length" class="muted small">Neither this device nor the repository has anything for this game yet.</p>
        <div v-else class="table-scroll">
          <table class="files">
            <thead>
              <tr><th scope="col">File</th><th scope="col">Here</th><th scope="col">Repository</th><th scope="col">State</th><th scope="col"><span class="visually-hidden">Actions</span></th></tr>
            </thead>
            <tbody>
              <tr v-for="f in k.repo.files" :key="f.path">
                <td class="mono">{{ f.path }}</td>
                <td>{{ fmtSize(f.local) }}</td>
                <td>{{ fmtSize(f.remote) }}</td>
                <td :class="{ muted: f.state === 'same' }">{{ STATE[f.state] }}</td>
                <td class="acts">
                  <Button
                    v-if="f.state === 'remote' || f.state === 'differs'"
                    label="Download"
                    size="small"
                    text
                    :aria-label="`Download ${f.path}`"
                    :disabled="working"
                    @click="download($event, f)"
                  />
                  <Button
                    v-if="k.repo.canUpload && (f.state === 'local' || f.state === 'differs')"
                    label="Upload"
                    size="small"
                    text
                    :aria-label="`Upload ${f.path}`"
                    :disabled="working"
                    @click="upload(f)"
                  />
                </td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="row">
          <Button
            v-if="remoteFiles.some((f) => f.state === 'remote')"
            label="Download what is missing"
            size="small"
            :disabled="working"
            @click="downloadMissing"
          />
          <Button
            v-if="remoteFiles.some((f) => f.state === 'differs')"
            label="Download all, replacing mine"
            size="small"
            outlined
            severity="secondary"
            :disabled="working"
            @click="download($event)"
          />
          <Button
            v-if="k.repo.canUpload && localFiles.length"
            label="Upload changes…"
            size="small"
            outlined
            :disabled="working"
            @click="upload()"
          />
        </div>
      </template>

      <div v-if="k.transfers" class="muted small" role="status">
        <span v-for="t in k.transfers" :key="t.path" class="result">
          {{ t.path }}: {{ t.result === 'kept' ? 'kept yours (it differs)' : t.result }}{{ t.error ? ` (${t.error})` : '' }}
        </span>
      </div>
      <p v-if="k.uploaded" class="small" role="status">
        Pull request opened with {{ k.uploaded.files.length }} {{ k.uploaded.files.length === 1 ? 'file' : 'files' }}:
        <a :href="k.uploaded.url" target="_blank" rel="noopener noreferrer">{{ k.uploaded.url }}</a>
        <template v-for="s in k.uploaded.skipped" :key="s.path"><br />Skipped {{ s.path }}: {{ s.reason }}</template>
      </p>

      <details v-if="k.selected" :key="k.selected" class="games" @toggle="($event.target as HTMLDetailsElement).open && !k.games && run('games', k.listGames)">
        <summary>Games in the repository{{ k.games ? ` (${k.games.length})` : '' }}</summary>
        <p v-if="!k.games" class="muted small">Loading…</p>
        <ul v-else class="game-list">
          <li v-for="g in k.games" :key="g.game">
            {{ g.game }} <span class="muted">{{ g.files }} {{ g.files === 1 ? 'file' : 'files' }}</span>
          </li>
        </ul>
      </details>
    </template>
  </section>
</template>

<style scoped>
.kb {
  display: flex;
  flex-direction: column;
  gap: 0.6rem;
}
.field {
  display: flex;
  flex-direction: column;
  gap: 0.25rem;
}
.field :deep(textarea) {
  width: 100%;
  resize: vertical;
}
.row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 0.5rem;
}
.push {
  flex: 1;
}
.sub {
  margin: 0.4rem 0 0;
  font-size: var(--text-label, 0.95rem);
}
.small {
  margin: 0;
  font-size: var(--text-meta);
}
.warn {
  color: var(--p-orange-500);
}
.files {
  width: 100%;
  border-collapse: collapse;
}
.files th,
.files td {
  text-align: left;
  padding: 0.2rem 0.4rem;
}
.acts {
  text-align: right;
  white-space: nowrap;
}
.result {
  display: block;
}
.game-list {
  margin: 0.3rem 0 0;
  padding-left: 1.2rem;
}
</style>
