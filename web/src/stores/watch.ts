import { defineStore } from 'pinia'
import { ref } from 'vue'
import { api, type NewWatch, type ValueType, type VarItem, type WatchItem, type WatchPatch } from '../api'
import { useSavedFiles } from '../composables/savedFiles'
import { usePoll } from '../poll'
import { useDaemonStore } from './daemon'
import { useSessionStore } from './session'

export const useWatchStore = defineStore('watch', () => {
  const session = useSessionStore()
  const daemon = useDaemonStore()
  const items = ref<WatchItem[]>([])
  const vars = ref<VarItem[]>([])
  const { files, error: filesError, load: loadFiles } = useSavedFiles('watch', { enabled: () => daemon.has('files') })

  async function load() {
    try {
      ;[items.value, vars.value] = await Promise.all([api.watch(), api.vars()])
    } catch (e) {
      session.report(e)
    }
  }

  // Poll only while the tab is visible.
  const poll = usePoll(load, 500, { visibleOnly: true })
  function start() {
    stop()
    void poll.start()
  }
  function stop() {
    poll.stop()
    items.value = []
    vars.value = []
  }

  const mutate = session.withReload(load)

  const add = (base: string, type: ValueType, label: string, offsets?: string[], length?: number) =>
    mutate(() => api.addWatch({ base, offsets, type, label, length }))
  /** Adds an entry (id null) or changes one; throws, so a form can show the error itself. */
  async function put(id: number | null, e: NewWatch) {
    if (id === null) await api.addWatch(e)
    else await api.patchWatch(id, { base: e.base, offsets: e.offsets, label: e.label, group: e.group })
    await load()
  }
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
  const setVar = (name: string, base: string, offsets: string[]) =>
    mutate(() => api.setVar(name, base, offsets))
  const deleteVar = (name: string) => mutate(() => api.deleteVar(name))
  const setCatch = (name: string, code: string, register: string) =>
    mutate(() => api.setCatch(name, code, register))
  const installCatch = (name: string) => mutate(() => api.installCatch(name))
  const uninstallCatch = (name: string) => mutate(() => api.uninstallCatch(name))
  const save = (name: string) =>
    mutate(async () => {
      await api.saveWatch(name.trim())
      await loadFiles()
    })
  const loadFile = (name: string) => mutate(() => api.loadWatch(name))
  const deleteFile = (name: string) =>
    mutate(async () => {
      await api.deleteFile('watch', name)
      await loadFiles()
    })

  return { items, vars, setVar, deleteVar, setCatch, installCatch, uninstallCatch, files, filesError, start, stop, load, loadFiles, add, put, patch, remove, arrange, save, loadFile, deleteFile }
})
