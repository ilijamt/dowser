import { reactive, ref, watch } from 'vue'
import { api, errorText, type SavedFile, type SavedKind } from '../api'
import { useDaemonStore } from '../stores/daemon'
import { useSessionStore, type ErrorPlace } from '../stores/session'

/** What a kind of saved list does differently: the store's own requests. */
export interface SavedOps {
  /** Where failures show. */
  at: ErrorPlace
  /** False while the feature is off: no lists. */
  enabled?: () => boolean
  /** Runs an action through the store, which shows a failure at its card and refreshes. */
  run: (fn: () => Promise<unknown>) => Promise<unknown>
  /** Saves what is shown under `name` (shows its own failure). */
  save: (name: string) => Promise<unknown>
  /** Replaces what is shown with list `name` (shows its own failure). */
  load: (name: string) => Promise<unknown>
  /** The list what is shown came from, when the store knows it (a pointer tab's file). */
  suggest?: () => string | null | undefined
}

/** "Game.exe run 1.json" (a download) is uploaded as "run 1". */
function listName(file: string, game: string) {
  let n = file.replace(/\.(json|txt|scan)$/i, '')
  const prefix = `${game} `
  if (n.startsWith(prefix)) n = n.slice(prefix.length)
  return n.replace(/[^A-Za-z0-9 _.-]/g, '_').replace(/^\.+/, '').slice(0, 64) || 'uploaded'
}

/**
 * The attached game's saved lists of one kind, reloaded when another game is attached, with
 * every action on them; `SavedLists` shows it. `error` says why saving is unavailable (no
 * data folder), if it is; `current` is the list last loaded or saved, for "Save to".
 */
export function useSavedFiles(kind: SavedKind, ops: SavedOps) {
  const daemon = useDaemonStore()
  const session = useSessionStore()
  const files = ref<SavedFile[]>([])
  const error = ref('')
  const current = ref('')
  const on = () => ops.enabled?.() ?? true

  async function reload() {
    if (!on()) {
      files.value = []
      return
    }
    try {
      files.value = await api.files(kind)
      error.value = ''
    } catch (e) {
      files.value = []
      error.value = errorText(e)
    }
  }

  // Saved lists are per game. Separate sources, so a poll's fresh `proc` object with the
  // same name does not count as a change.
  watch(
    [() => daemon.proc?.name, on],
    ([name], old) => {
      if (name !== old?.[0]) current.value = ''
      if (name) void reload()
      else files.value = []
    },
    { immediate: true },
  )
  if (ops.suggest)
    watch(
      ops.suggest,
      (s) => {
        if (s) current.value = s
      },
      { immediate: true },
    )

  async function save(name: string) {
    current.value = name
    await ops.save(name)
    await reload()
  }
  async function load(name: string) {
    current.value = name
    await ops.load(name)
  }
  async function remove(name: string) {
    await ops.run(() => api.deleteFile(kind, name))
    await reload()
  }
  /** Copies a file from this device to the Deck; returns the list's name, null when it failed. */
  async function upload(file: File) {
    const name = listName(file.name, daemon.proc?.name ?? '')
    try {
      await api.uploadSaved(kind, name, file)
    } catch (e) {
      session.report(e, ops.at)
      return null
    }
    await reload()
    return name
  }
  async function download(name: string) {
    try {
      await api.downloadSaved(kind, name)
    } catch (e) {
      session.report(e, ops.at)
    }
  }

  return reactive({ kind, files, error, current, reload, save, load, remove, upload, download })
}

export type SavedLists = ReturnType<typeof useSavedFiles>
