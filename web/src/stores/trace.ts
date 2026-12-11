import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, type TraceKind, type TraceView } from '../api'
import { usePoll } from '../poll'
import { useDaemonStore } from './daemon'
import { useSessionStore } from './session'
import { useToolsStore } from './tools'

const SECONDS_KEY = 'dowser.traceSeconds'
const clampSeconds = (n: unknown) =>
  typeof n === 'number' && Number.isFinite(n) ? Math.min(60, Math.max(1, Math.round(n))) : 10

// Find what writes / accesses: one watch at a time, results kept on the daemon until cleared.
export const useTraceStore = defineStore('trace', () => {
  const session = useSessionStore()
  const daemon = useDaemonStore()
  const tools = useToolsStore()
  const view = ref<TraceView | null>(null)
  /** How long new watches run; remembered, since a game often needs more than the default. */
  const seconds = ref<number | null>(clampSeconds(Number(localStorage.getItem(SECONDS_KEY) ?? 10)))
  watch(seconds, (n) => {
    if (n != null) localStorage.setItem(SECONDS_KEY, String(clampSeconds(n)))
  })
  const running = computed(() => daemon.runs('trace'))
  /** Seconds left while running. */
  const left = computed(() =>
    running.value && view.value ? Math.ceil(view.value.seconds * (1 - daemon.progress)) : 0,
  )

  async function load() {
    if (!daemon.status || !daemon.has('trace')) {
      view.value = null
      return
    }
    try {
      view.value = await api.trace()
    } catch (e) {
      session.report(e)
    }
  }

  // Hits show up while it runs and the card is open on the scan screen; one last load when it ends.
  const poll = usePoll(load, 500, { visibleOnly: true, active: () => running.value && tools.screen && tools.open.trace })
  void poll.start()
  watch(
    running,
    (on) => {
      if (!on) void load()
    },
    { immediate: true },
  )
  watch(
    () => daemon.proc?.pid,
    () => void load(),
  )

  const start = (address: string, size: number, kind: TraceKind) =>
    daemon.act(async () => {
      await api.startTrace(address, size, kind, clampSeconds(seconds.value))
      await load()
    }, 'trace')
  /** The last watch again (same address and size), as writes or accesses. */
  async function again(kind: TraceKind) {
    if (view.value) await start(view.value.address, view.value.size, kind)
  }
  const clear = () =>
    daemon.act(async () => {
      await api.clearTrace()
      view.value = null
    }, 'trace')

  return { view, seconds, running, left, load, start, again, clear }
})
