import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, type Module } from '../api'
import { toHex } from '../format'
import { useLatest } from '../poll'
import { useDaemonStore } from './daemon'

export interface Engine {
  name: string
  runtime?: string
  /** dowser has tools for it (the Unity group). */
  tools: boolean
}

// The attached process's mapped modules, fetched once per process (refresh picks up a DLL loaded later).
export const useModulesStore = defineStore('modules', () => {
  const daemon = useDaemonStore()
  const list = ref<Module[]>([])
  let loaded: number | undefined
  let pending: Promise<void> | null = null
  // Bumped by each fetch and on attach, so only the latest fetch for this process lands.
  const gen = useLatest()

  /** Wine games: the .exe and .dll images. Native games: every mapped file. */
  const peModules = computed(() => {
    const pe = list.value.filter((m) => /\.(exe|dll)$/i.test(m.name))
    return pe.length ? pe : list.value
  })

  function refresh() {
    const pid = daemon.proc?.pid
    const latest = gen.begin()
    pending = (async () => {
      let l: Module[] = []
      try {
        l = await api.modules()
      } catch {
        // no modules shown
      }
      if (!latest()) return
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
      gen.bump()
      pending = null
      list.value = []
      loaded = undefined
      if (pid) void refresh()
    },
    { immediate: true },
  )

  /** The game's engine, told by the libraries it maps; `tools` when dowser has tools for it
   * (IL2CPP: `GameAssembly.dll` under Wine, `GameAssembly.so` native). Null when nothing is
   * recognised. */
  const engine = computed<Engine | null>(() => {
    const names = new Set(list.value.map((m) => m.name.toLowerCase()))
    const has = (...n: string[]) => n.some((x) => names.has(x))
    if (has('gameassembly.dll', 'gameassembly.so')) return { name: 'Unity', runtime: 'IL2CPP', tools: true }
    if (has('unityplayer.dll', 'unityplayer.so')) {
      const mono = has('mono-2.0-bdwgc.dll', 'mono.dll', 'libmonobdwgc-2.0.so', 'libmono.so')
      return { name: 'Unity', runtime: mono ? 'Mono' : undefined, tools: false }
    }
    // Unreal names its executable <Project>-Win64-Shipping.exe (or -Linux-Shipping).
    if ([...names].some((n) => /-(win64|linux)-shipping(\.exe)?$/.test(n))) return { name: 'Unreal Engine', tools: false }
    return null
  })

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

  return { list, peModules, engine, refresh, ensure, staticName, baseOf }
})
