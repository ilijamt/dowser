import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, type Module } from '../api'
import { toHex } from '../format'
import { useDaemonStore } from './daemon'

// The attached process's mapped modules, fetched once per process (refresh picks up a DLL loaded later).
export const useModulesStore = defineStore('modules', () => {
  const daemon = useDaemonStore()
  const list = ref<Module[]>([])
  let loaded: number | undefined
  let pending: Promise<void> | null = null
  // Bumped by each fetch and on attach, so only the latest fetch for this process lands.
  let gen = 0

  /** Wine games: the .exe and .dll images. Native games: every mapped file. */
  const peModules = computed(() => {
    const pe = list.value.filter((m) => /\.(exe|dll)$/i.test(m.name))
    return pe.length ? pe : list.value
  })

  function refresh() {
    const pid = daemon.proc?.pid
    const id = ++gen
    pending = (async () => {
      let l: Module[] = []
      try {
        l = await api.modules()
      } catch {
        // no modules shown
      }
      if (id !== gen) return
      list.value = l
      loaded = pid
      pending = null
    })()
    return pending
  }

  /** Loads the list unless it is already there (or on its way) for this process. */
  const ensure = () => (loaded === daemon.proc?.pid ? Promise.resolve() : (pending ?? refresh()))

  watch(
    () => daemon.proc?.pid,
    (pid) => {
      gen++
      pending = null
      list.value = []
      loaded = undefined
      if (pid) void refresh()
    },
    { immediate: true },
  )

  /** `module+offset` for an address inside a mapped module, else null. */
  function staticName(a: bigint): string | null {
    for (const m of list.value) {
      const s = BigInt(m.start)
      if (a >= s && a < BigInt(m.end)) return `${m.name}+${toHex(a - s)}`
    }
    return null
  }

  /** Where the address list should point: module+offset survives a restart. */
  const baseOf = (a: bigint) => staticName(a) ?? toHex(a)

  return { list, peModules, refresh, ensure, staticName, baseOf }
})
