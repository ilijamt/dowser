import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, type TraceKind, type TraceView, type ValueType } from '../api'
import { useScanStore } from './scan'
import { useSessionStore } from './session'

/** Bytes a watchpoint covers for a value type; null for types it cannot watch whole. */
export function watchSize(t: ValueType): number | null {
  if (t === 'int8' || t === 'uint8') return 1
  if (t === 'int16' || t === 'uint16') return 2
  if (t === 'int32' || t === 'uint32' || t === 'float32') return 4
  if (t === 'int64' || t === 'uint64' || t === 'float64') return 8
  return null
}

// Find what writes / accesses: one watch at a time, results kept on the daemon until cleared.
export const useTraceStore = defineStore('trace', () => {
  const session = useSessionStore()
  const scan = useScanStore()
  const view = ref<TraceView | null>(null)
  const seconds = ref(10)
  const running = computed(() => scan.status?.job === 'trace')
  /** Seconds left while running. */
  const left = computed(() =>
    running.value && view.value ? Math.ceil(view.value.seconds * (1 - (scan.status?.progress ?? 0))) : 0,
  )

  async function load() {
    try {
      view.value = await api.trace()
    } catch (e) {
      session.report(e)
    }
  }

  let timer: ReturnType<typeof setInterval> | undefined
  // Hits show up while it runs; one last load when it ends.
  watch(
    running,
    (on) => {
      clearInterval(timer)
      if (on) timer = setInterval(() => void load(), 500)
      void load()
    },
    { immediate: true },
  )
  watch(
    () => scan.status?.process?.pid,
    () => void load(),
  )

  const start = (address: string, size: number, kind: TraceKind) =>
    scan.act(async () => {
      await api.startTrace(address, size, kind, seconds.value)
      await load()
      document.getElementById('trace')?.scrollIntoView({ behavior: 'smooth' })
    })
  const stop = () => scan.act(() => api.stop())
  const clear = () =>
    scan.act(async () => {
      await api.clearTrace()
      view.value = null
    })

  return { view, seconds, running, left, load, start, stop, clear }
})
