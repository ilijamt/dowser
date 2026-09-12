import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import { api, ApiError, type SavedFile, type ValueType, type WatchItem, type WatchPatch } from '../api'
import { useScanStore } from './scan'
import { useSessionStore } from './session'

export const useWatchStore = defineStore('watch', () => {
  const session = useSessionStore()
  const items = ref<WatchItem[]>([])
  const scan = useScanStore()
  // Saved lists of the attached game; filesError says why saving is unavailable.
  const files = ref<SavedFile[]>([])
  const filesError = ref('')

  async function loadFiles() {
    try {
      files.value = await api.watchFiles()
      filesError.value = ''
    } catch (e) {
      files.value = []
      filesError.value = e instanceof ApiError ? e.message : String(e)
    }
  }
  watch(
    () => scan.status?.process?.name,
    (name) => (name ? void loadFiles() : (files.value = [])),
    { immediate: true },
  )

  async function load() {
    try {
      items.value = await api.watch()
    } catch (e) {
      session.report(e)
    }
  }

  // Poll only while the tab is visible.
  let timer: ReturnType<typeof setInterval> | undefined
  function start() {
    stop()
    void load()
    timer = setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, 500)
  }
  function stop() {
    clearInterval(timer)
    items.value = []
  }

  async function mutate(fn: () => Promise<unknown>) {
    try {
      await fn()
    } catch (e) {
      session.report(e)
    }
    await load()
  }

  const add = (base: string, type: ValueType, label: string, offsets?: string[], length?: number) =>
    mutate(() => api.addWatch({ base, offsets, type, label, length }))
  const patch = (id: number, p: WatchPatch) => mutate(() => api.patchWatch(id, p))
  const remove = (id: number) => mutate(() => api.removeWatch(id))
  /** Shows `next` at once, then stores its order and any group changes. */
  const arrange = (next: WatchItem[]) => {
    const before = new Map(items.value.map((it) => [it.id, it.group]))
    items.value = next
    return mutate(async () => {
      for (const it of next) {
        if (before.get(it.id) !== it.group) await api.patchWatch(it.id, { group: it.group })
      }
      await api.orderWatch(next.map((it) => it.id))
    })
  }
  const save = (name: string) =>
    mutate(async () => {
      await api.saveWatch(name.trim())
      await loadFiles()
    })
  const loadFile = (name: string) => mutate(() => api.loadWatch(name))
  const deleteFile = (name: string) =>
    mutate(async () => {
      await api.deleteWatchFile(name)
      await loadFiles()
    })

  return { items, files, filesError, start, stop, load, loadFiles, add, patch, remove, arrange, save, loadFile, deleteFile }
})
