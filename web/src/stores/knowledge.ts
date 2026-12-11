import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import { api, type Notes, type RepoInfo, type RepoStatus, type RepoTransfer, type RepoUploaded } from '../api'
import { useDaemonStore } from './daemon'
import { usePointerStore } from './pointers'
import { useSessionStore } from './session'
import { useToolsStore } from './tools'
import { useWatchStore } from './watch'

// The knowledge base: the attached game's notes, and its pack in the shared repository
// (asked for on demand only: each look is a request to GitHub).
export const useKnowledgeStore = defineStore('knowledge', () => {
  const daemon = useDaemonStore()
  const session = useSessionStore()
  const tools = useToolsStore()
  const notes = ref<Notes | null>(null)
  const repos = ref<RepoInfo[] | null>(null)
  /** The repository the card works with (`owner/name`); the first by default. */
  const selected = ref('')
  const repo = ref<RepoStatus | null>(null)
  const games = ref<{ game: string; files: number }[] | null>(null)
  const transfers = ref<RepoTransfer[] | null>(null)
  const uploaded = ref<RepoUploaded | null>(null)

  async function loadNotes() {
    if (!daemon.proc || !daemon.has('files')) {
      notes.value = null
      return
    }
    try {
      notes.value = await api.notes()
    } catch (e) {
      session.report(e, 'knowledge')
    }
  }

  // Another game: nothing shown belongs to it.
  watch(
    () => daemon.proc?.pid,
    () => {
      notes.value = null
      repo.value = null
      transfers.value = null
      uploaded.value = null
      if (tools.open.knowledge) void loadNotes()
    },
  )
  watch(
    () => tools.open.knowledge,
    (open) => {
      if (open && !notes.value) void loadNotes()
      if (open && !repos.value && daemon.has('repo')) void loadRepos()
    },
  )

  async function loadRepos() {
    try {
      repos.value = await api.repos()
      if (!repos.value.some((r) => r.repo === selected.value)) selected.value = repos.value[0]?.repo ?? ''
    } catch (e) {
      session.report(e, 'knowledge')
    }
  }

  /** Another repository: what was shown came from the one before. */
  function pick(r: string) {
    selected.value = r
    repo.value = null
    games.value = null
    transfers.value = null
    uploaded.value = null
  }

  const saveNotes = (text: string) =>
    daemon.act(async () => {
      notes.value = await api.setNotes(text)
    }, 'knowledge')

  const check = () =>
    daemon.act(async () => {
      repo.value = await api.repo(selected.value)
    }, 'knowledge')

  const listGames = () =>
    daemon.act(async () => {
      games.value = await api.repoGames(selected.value)
    }, 'knowledge')

  const download = (files?: string[], overwrite = false) =>
    daemon.act(async () => {
      uploaded.value = null
      transfers.value = (await api.repoDownload(selected.value, files, overwrite)).items
      await Promise.all([
        loadNotes(),
        useWatchStore().saved.reload(),
        daemon.has('pointers') ? usePointerStore().saved.reload() : null,
      ])
      repo.value = await api.repo(selected.value)
    }, 'knowledge')

  const upload = (files?: string[], message?: string) =>
    daemon.act(async () => {
      transfers.value = null
      uploaded.value = await api.repoUpload(selected.value, files, message)
    }, 'knowledge')

  return { notes, repos, selected, pick, repo, games, transfers, uploaded, loadNotes, saveNotes, check, listGames, download, upload }
})
