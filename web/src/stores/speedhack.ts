import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, type SpeedView } from '../api'
import { usePoll } from '../poll'
import { useDaemonStore } from './daemon'
import { useSessionStore } from './session'
import { useToolsStore } from './tools'

// The speedhack: the game's time functions, hooked or not, and their calls per second
// (worked out from the call counters between two loads), polled while the card is open.
export const useSpeedhackStore = defineStore('speedhack', () => {
  const session = useSessionStore()
  const daemon = useDaemonStore()
  const tools = useToolsStore()
  const view = ref<SpeedView | null>(null)
  /** Calls per second by hook address; absent until two loads were seen. */
  const rates = ref<Record<string, number>>({})
  let last: { at: number; calls: Record<string, number> } | null = null

  function take(v: SpeedView) {
    const now = performance.now()
    const calls = Object.fromEntries(v.hooks.filter((h) => h.installed).map((h) => [h.address, h.calls]))
    const next: Record<string, number> = {}
    if (last && now > last.at) {
      for (const [a, n] of Object.entries(calls)) {
        const before = last.calls[a]
        if (before != null && n >= before) next[a] = ((n - before) * 1000) / (now - last.at)
      }
    }
    rates.value = next
    last = { at: now, calls }
    view.value = v
  }

  async function load() {
    if (!daemon.proc || !daemon.has('speedhack')) {
      view.value = null
      return
    }
    try {
      take(await api.speedhack())
    } catch (e) {
      session.report(e)
    }
  }

  const poll = usePoll(load, 1000, { visibleOnly: true, active: () => tools.open.speedhack && !!daemon.proc })
  void poll.start()
  watch(
    () => daemon.proc?.pid,
    () => {
      last = null
      rates.value = {}
      view.value = null
      if (tools.open.speedhack) void load()
    },
  )
  // The top bar's Normal speed changes it too.
  watch(
    () => daemon.status?.speedhack?.speed,
    () => {
      if (tools.open.speedhack) void load()
    },
  )

  const setSpeed = (speed: number) =>
    daemon.act(async () => take(await api.setSpeed(speed)), 'speedhack')
  const remove = () =>
    daemon.act(async () => {
      try {
        await api.removeSpeedhack()
      } finally {
        await load()
      }
    }, 'speedhack')
  const installed = computed(() => !!view.value?.installed)

  return { view, rates, installed, load, setSpeed, remove }
})
