import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import { errorText } from '../api'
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
  const back = (fn: () => Promise<unknown>, at: ErrorPlace) => async () => {
    await call(fn, at)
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

  /** Starts applying a preset (a job); true when it started. */
  async function applyPreset(name: string, copies: boolean, inputs: Record<string, string>) {
    const ok = await call(() => unityApi.applyPreset(name, copies, inputs), 'presets')
    if (ok === null) return false
    await daemon.pollNow()
    return true
  }

  return { info, infoError, loadInfo, call, say, write, editList, editDict, applyPreset }
})
