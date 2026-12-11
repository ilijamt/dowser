import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import { errorText } from '../api'
import { useGuard } from '../composables/guard'
import { count } from '../format'
import { unityApi, type DictAction, type ListAction, type UnityInfo } from '../api/unity'
import { useDaemonStore } from './daemon'
import { useSessionStore, type ErrorPlace } from './session'

/** An edit that went through: objects written, and how to take it back when it can be. */
export interface Done {
  changed: number
  /** What a value write replaced, as typed. */
  previous?: string
  /** Puts back what the edit replaced; its own failure is reported where the edit's was. */
  undo?: () => Promise<void>
}

// The Unity cards' calls: the game's IL2CPP info (once per process) and every write, each
// reporting its failure at the card's ErrorNote. A write returns `Done` so the card can
// offer Undo in its toast (a toast needs the component).
export const useUnityStore = defineStore('unity', () => {
  const daemon = useDaemonStore()
  const session = useSessionStore()

  const info = ref<UnityInfo | null>(null)
  const infoError = ref('')
  let infoPid: number | undefined

  /** The game's IL2CPP details; asked again with `force` (Refresh: more classes loaded). */
  async function loadInfo(force = false) {
    const pid = daemon.proc?.pid
    if (!force && pid === infoPid && (info.value || infoError.value)) return
    try {
      const i = await unityApi.info()
      if (pid !== daemon.proc?.pid) return
      info.value = i
      infoError.value = ''
    } catch (e) {
      if (pid !== daemon.proc?.pid) return
      info.value = null
      infoError.value = errorText(e)
    }
    infoPid = pid
  }
  watch(
    () => daemon.proc?.pid,
    () => {
      info.value = null
      infoError.value = ''
      infoPid = undefined
      presetResult.value = null
    },
  )

  /** Runs `fn`, reporting a failure at `at`; null when it failed. */
  async function call<T>(fn: () => Promise<T>, at: ErrorPlace): Promise<T | null> {
    try {
      const r = await fn()
      if (session.errorAt === at) session.error = ''
      return r
    } catch (e) {
      session.report(e, at)
      return null
    }
  }
  /** Shows a message of the card's own (a value it cannot write) at `at`. */
  const say = (msg: string, at: ErrorPlace) => session.report(msg, at)
  const OTHER_PROCESS = 'Not undone: another process is attached now.'
  /** An Undo for the process attached now; skipped, saying so, once another one is. */
  const back = (fn: () => Promise<unknown>, at: ErrorPlace) => {
    const pid = daemon.proc?.pid
    return async () => {
      if (daemon.proc?.pid !== pid) return say(OTHER_PROCESS, at)
      await call(fn, at)
    }
  }

  /** Writes a number, enum or asset id at a named path (and its copies). */
  async function write(path: string, value: string, copies: boolean, at: ErrorPlace = 'browse'): Promise<Done | null> {
    const r = await call(() => unityApi.write(path, value, copies), at)
    if (!r) return null
    const old = r.previous
    return {
      changed: r.changed,
      previous: old,
      undo: old !== undefined && old !== value ? back(() => unityApi.write(path, old, copies), at) : undefined,
    }
  }

  /** A list edit; a move goes back the other way and a duplicate (at the end, `length`) is
   * removed again. A removal has no undo: it is asked first. */
  async function editList(path: string, action: ListAction, index: number, to: number, length: number, copies: boolean): Promise<Done | null> {
    const r = await call(() => unityApi.editList(path, action, index, to, copies), 'browse')
    if (!r) return null
    const undo =
      action === 'move'
        ? back(() => unityApi.editList(path, 'move', to, index, copies), 'browse')
        : action === 'add'
          ? back(() => unityApi.editList(path, 'remove', length, 0, copies), 'browse')
          : undefined
    return { changed: r.changed, undo }
  }

  /** A dictionary edit: a set is undone with the value it replaced, an add by removing the key. */
  async function editDict(path: string, action: DictAction, key: string[], value: string[] | null, copies: boolean, at: ErrorPlace): Promise<Done | null> {
    const r = await call(() => unityApi.editDict(path, action, key, value, copies), at)
    if (!r) return null
    const old = r.previous
    const undo =
      action === 'set' && old
        ? back(() => unityApi.editDict(path, 'set', key, old, copies), at)
        : action === 'add'
          ? back(() => unityApi.editDict(path, 'remove', key, null, copies), at)
          : undefined
    return { changed: r.changed, undo }
  }

  // The preset being applied (a background job) and the last one's outcome, kept here so
  // they survive the card going away (Settings, the process picker) while it runs.
  const applying = ref<{ name: string; total: number; copies: boolean } | null>(null)
  const presetResult = ref<{ name: string; text: string; failed: { path: string; error: string }[] } | null>(null)
  const { undoable } = useGuard()

  /** Starts applying a preset of `total` edits (a job); true when it started. */
  async function applyPreset(name: string, total: number, copies: boolean, inputs: Record<string, string>) {
    presetResult.value = null
    const ok = await call(() => unityApi.applyPreset(name, copies, inputs), 'presets')
    if (ok === null) return false
    applying.value = { name, total, copies }
    await daemon.pollNow()
    // Short presets can end before status ever shows the job.
    if (daemon.job !== 'preset') await finishPreset()
    return true
  }
  watch(
    () => daemon.job,
    (j, was) => {
      if (was === 'preset' && j !== 'preset') void finishPreset()
    },
  )

  async function finishPreset() {
    const a = applying.value
    if (!a) return
    applying.value = null
    const pid = daemon.proc?.pid
    const r = await call(() => unityApi.presetRun(a.name), 'presets')
    if (!r) return
    const ok = r.items.filter((x) => x.changed !== undefined)
    const objects = ok.reduce((n, x) => n + (x.changed ?? 0), 0)
    // Undo writes back what each edit replaced, last first.
    const undo = ok.filter((x) => x.previous !== undefined).reverse()
    if (undo.length) {
      undoable(`Applied ${a.name}: ${count(undo.length, 'value')} written.`, async () => {
        if (daemon.proc?.pid !== pid) return say(OTHER_PROCESS, 'presets')
        const failed: { path: string; error: string }[] = []
        for (const x of undo) {
          try {
            await unityApi.write(x.path, x.previous!, a.copies)
          } catch (e) {
            failed.push({ path: x.path, error: errorText(e) })
          }
        }
        presetResult.value = { name: a.name, text: `${a.name}: put back ${undo.length - failed.length} of ${undo.length}.`, failed }
      })
    }
    const copiesNote = objects > ok.length ? ` (${objects} objects with copies)` : ''
    presetResult.value = {
      name: a.name,
      text: r.stopped
        ? `${a.name}: stopped after ${r.items.length} of ${r.total} edits, ${ok.length} written${copiesNote}. The edits already written stay written.`
        : `${a.name}: ${ok.length} of ${r.total} written${copiesNote}.`,
      failed: r.items.filter((x) => x.error).map((x) => ({ path: x.path, error: x.error! })),
    }
  }

  return { info, infoError, loadInfo, call, say, write, editList, editDict, applying, presetResult, applyPreset }
})
