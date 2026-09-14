import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, type TraceKind, type TraceView } from '../api'
import { usePoll } from '../poll'
import { useDaemonStore } from './daemon'
import { useSessionStore } from './session'

// Find what writes / accesses: one watch at a time, results kept on the daemon until cleared.
export const useTraceStore = defineStore('trace', () => {
  const session = useSessionStore()
  const daemon = useDaemonStore()
  const view = ref<TraceView | null>(null)
  const seconds = ref(10)
  const running = computed(() => daemon.job === 'trace')
  /** Seconds left while running. */
  const left = computed(() =>
    running.value && view.value ? Math.ceil(view.value.seconds * (1 - daemon.progress)) : 0,
  )

  async function load() {
    if (!daemon.has('trace')) {
      view.value = null
      return
    }
    try {
      view.value = await api.trace()
    } catch (e) {
      session.report(e)
    }
  }

  // Hits show up while it runs; one last load when it ends.
  const poll = usePoll(load, 500, { visibleOnly: true })
  watch(
    running,
    (on) => {
      if (on) return void poll.start()
      poll.stop()
      void load()
    },
    { immediate: true },
  )
  watch(
    () => daemon.proc?.pid,
    () => void load(),
  )

  const start = (address: string, size: number, kind: TraceKind) =>
    daemon.act(async () => {
      await api.startTrace(address, size, kind, seconds.value)
      await load()
    }, 'trace')
  const stop = () => daemon.stopJob()
  const clear = () =>
    daemon.act(async () => {
      await api.clearTrace()
      view.value = null
    }, 'trace')

  return { view, seconds, running, left, load, start, stop, clear }
})
