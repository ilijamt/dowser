import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import { api, errorText, saveBlob, type CatchWhen, type CtReport, type CtScript, type NewWatch, type Preset, type ValueType, type VarItem, type WatchItem, type WatchPatch } from '../api'
import { useSavedFiles } from '../composables/savedFiles'
import { isText, pointerExpr } from '../format'
import { onVisible, reconcile, usePoll } from '../poll'
import { IDLE_MS, useDaemonStore } from './daemon'
import { useSessionStore } from './session'
import { useStructStore } from './structs'

export const useWatchStore = defineStore('watch', () => {
  const session = useSessionStore()
  const daemon = useDaemonStore()
  const items = ref<WatchItem[]>([])
  const vars = ref<VarItem[]>([])

  // With no variables, only this page's own changes (which reload) or another browser tab's
  // add one, so the list is asked for at the idle status pace instead of every refresh.
  let varsAt = 0
  async function load(all = true) {
    const withVars = all || vars.value.length > 0 || Date.now() - varsAt >= IDLE_MS
    try {
      const [i, v] = await Promise.all([api.watch(), withVars ? api.vars() : null])
      items.value = reconcile(items.value, i, (it) => it.id)
      if (v) {
        varsAt = Date.now()
        vars.value = reconcile(vars.value, v, (it) => it.name)
      }
    } catch (e) {
      session.report(e)
    }
  }

  // Poll only while the tab is visible.
  const poll = usePoll(() => load(false), 500, { visibleOnly: true })
  function start() {
    stop()
    void poll.start()
    void loadPresets()
    void loadScripts()
  }
  function stop() {
    poll.stop()
    items.value = []
    vars.value = []
    varsAt = 0
    presets.value = []
    scripts.value = []
    ctReport.value = null
    recording.value = null
  }

  // Edit presets (Unity browser writes applied together) live with the list: attach clears
  // them, a saved list keeps them. Not polled: only these calls and loading a list change them.
  const presets = ref<Preset[]>([])
  /** The preset the browser's writes are added to, while one is being recorded. */
  const recording = ref<string | null>(null)
  async function loadPresets() {
    if (!daemon.has('unity') || !daemon.proc) {
      presets.value = []
      return
    }
    try {
      presets.value = await api.presets()
      if (recording.value && !presets.value.some((p) => p.name === recording.value)) recording.value = null
    } catch (e) {
      session.report(e)
    }
  }
  watch(
    () => daemon.proc?.pid,
    () => {
      recording.value = null
      void loadPresets()
    },
  )
  // Changed in another browser tab meanwhile, perhaps; one request, and none without Unity.
  onVisible(() => void loadPresets())
  const presetCall = (fn: () => Promise<unknown>) =>
    session.withReload(loadPresets)(fn, 'presets')
  const setPreset = (p: Preset) => presetCall(() => api.setPreset(p.name, p.edits))
  const deletePreset = (name: string) => presetCall(() => api.deletePreset(name))
  /** Adds a browser write to the preset being recorded (a later write to the same path
   * replaces it); throws when the daemon refuses it. */
  async function record(path: string, value: string) {
    const p = presets.value.find((x) => x.name === recording.value)
    if (!p) return
    const edits = p.edits.filter((e) => e.path !== path)
    const at = p.edits.findIndex((e) => e.path === path)
    edits.splice(at < 0 ? edits.length : at, 0, { path, value })
    try {
      await api.setPreset(p.name, edits)
    } finally {
      await loadPresets()
    }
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
  /** Writes `value` to every entry, each as its own type; one that fails does not stop the rest. */
  const setAll = (entries: WatchItem[], value: string) =>
    mutate(async () => {
      const failed: string[] = []
      for (const it of entries) {
        try {
          await api.patchWatch(it.id, { value })
        } catch (e) {
          failed.push(`${it.label || pointerExpr(it.base, it.offsets)}: ${errorText(e)}`)
        }
      }
      if (failed.length) throw new Error(`${failed.length} of ${entries.length} not written. ${failed.join('; ')}`)
    })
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
      if (v.catch) await api.setCatch(v.name, v.catch.code, v.catch.register, v.catch.when)
      else await api.setVar(v.name, v.base, v.offsets)
    })
  const setCatch = (name: string, code: string, register: string, when?: CatchWhen | null) =>
    mutate(() => api.setCatch(name, code, register, when))
  const installCatch = (name: string) => mutate(() => api.installCatch(name))
  const uninstallCatch = (name: string) => mutate(() => api.uninstallCatch(name))
  const saved = useSavedFiles('watch', {
    at: 'watch',
    enabled: () => daemon.has('files'),
    run: mutate,
    save: (name) => mutate(() => api.saveWatch(name.trim())),
    load: (name) =>
      mutate(async () => {
        await api.loadWatch(name)
        await Promise.all([loadPresets(), loadScripts(), useStructStore().loadDefs()])
      }),
  })
  // Cheat Engine tables: their scripts are kept as text with the list (never run); the last
  // import's or export's report shows in the card until closed.
  const scripts = ref<CtScript[]>([])
  const ctReport = ref<CtReport | null>(null)
  async function loadScripts() {
    if (!daemon.has('files') || !daemon.proc) {
      scripts.value = []
      return
    }
    try {
      scripts.value = await api.ctScripts()
    } catch (e) {
      session.report(e, 'watch')
    }
  }
  watch(
    () => daemon.proc?.pid,
    () => {
      ctReport.value = null
      void loadScripts()
    },
  )
  const importCt = (file: Blob, append: boolean) =>
    mutate(async () => {
      ctReport.value = null
      try {
        ctReport.value = await api.importCt(file, append)
      } finally {
        await loadScripts()
      }
    })
  const exportCt = () =>
    mutate(async () => {
      ctReport.value = null
      const x = await api.exportCt()
      saveBlob(new Blob([x.content], { type: 'application/xml' }), x.name)
      ctReport.value = x.report
    })
  const clearScripts = () =>
    mutate(async () => {
      await api.clearCtScripts()
      await loadScripts()
    })

  return { scripts, ctReport, importCt, exportCt, clearScripts, items, vars, presets, recording, loadPresets, setPreset, deletePreset, record, added, addedNote, addMany, setVar, deleteVar, restoreVar, setCatch, installCatch, uninstallCatch, saved, start, stop, load, add, put, patch, setAll, remove, restore, arrange }
})
