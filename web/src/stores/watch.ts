import { defineStore } from 'pinia'
import { ref } from 'vue'
import { api, type NewWatch, type ValueType, type VarItem, type WatchItem, type WatchPatch } from '../api'
import { useSavedFiles } from '../composables/savedFiles'
import { isText, pointerExpr } from '../format'
import { reconcile, usePoll } from '../poll'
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
      const [i, v] = await Promise.all([api.watch(), api.vars()])
      items.value = reconcile(items.value, i, (it) => it.id)
      vars.value = reconcile(vars.value, v, (it) => it.name)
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

  const reload = session.withReload(load)
  const mutate = (fn: () => Promise<unknown>) => reload(fn, 'watch')

  /** Entries added a moment ago, which the list highlights, and a line saying so for screen readers. */
  const added = ref(new Set<number>())
  const addedNote = ref('')
  let fade: ReturnType<typeof setTimeout> | undefined
  async function noteAdded(fn: () => Promise<unknown>) {
    const before = new Set(items.value.map((it) => it.id))
    await mutate(fn)
    const fresh = items.value.filter((it) => !before.has(it.id))
    if (!fresh.length) return
    added.value = new Set(fresh.map((it) => it.id))
    addedNote.value =
      fresh.length === 1
        ? `Added ${pointerExpr(fresh[0].base, fresh[0].offsets)} to the address list.`
        : `Added ${fresh.length} entries to the address list.`
    clearTimeout(fade)
    fade = setTimeout(() => (added.value = new Set()), 2000)
  }

  const add = (base: string, type: ValueType, label: string, offsets?: string[], length?: number) =>
    noteAdded(() => api.addWatch({ base, offsets, type, label, length }))
  /** Adds several entries with one reload at the end; stops at the first that fails. */
  const addMany = (entries: NewWatch[]) =>
    noteAdded(async () => {
      for (const e of entries) await api.addWatch(e)
    })
  /** Adds an entry (id null) or changes one; throws, so a form can show the error itself. */
  async function put(id: number | null, e: NewWatch) {
    if (id === null) await api.addWatch(e)
    else await api.patchWatch(id, { base: e.base, offsets: e.offsets, label: e.label, group: e.group })
    await load()
  }
  const patch = (id: number, p: WatchPatch) => mutate(() => api.patchWatch(id, p))
  const remove = (id: number) => mutate(() => api.removeWatch(id))
  /** Adds a removed entry back where it was (Undo), unless another process is attached by now. */
  const restore = (it: WatchItem, at: number, pid: number | undefined) =>
    mutate(async () => {
      if (daemon.proc?.pid !== pid) return
      const { id } = await api.addWatch({
        base: it.base,
        offsets: it.offsets,
        type: it.type,
        label: it.label,
        group: it.group,
        length: isText(it.type) ? it.length : undefined,
      })
      if (it.frozen && it.value !== null) await api.patchWatch(id, { frozen: true, value: it.value })
      const ids = (await api.watch()).map((x) => x.id).filter((x) => x !== id)
      ids.splice(Math.min(at, ids.length), 0, id)
      await api.orderWatch(ids)
    })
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
  /** Defines a removed variable again (Undo); a catcher comes back uninstalled. */
  const restoreVar = (v: VarItem, pid: number | undefined) =>
    mutate(async () => {
      if (daemon.proc?.pid !== pid) return
      if (v.catch) await api.setCatch(v.name, v.catch.code, v.catch.register)
      else await api.setVar(v.name, v.base, v.offsets)
    })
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

  return { items, vars, added, addedNote, addMany, setVar, deleteVar, restoreVar, setCatch, installCatch, uninstallCatch, files, filesError, start, stop, load, loadFiles, add, put, patch, remove, restore, arrange, save, loadFile, deleteFile }
})
