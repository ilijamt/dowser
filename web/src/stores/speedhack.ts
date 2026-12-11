import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, type SpeedView } from '../api'
import { useToolPoll } from '../composables/toolPoll'
import { useDaemonStore } from './daemon'
import { useSessionStore } from './session'

// The speedhack: the game's time functions, hooked or not, and their calls per second
// (worked out from the call counters between two loads), polled while the card is open.
export const useSpeedhackStore = defineStore('speedhack', () => {
  const session = useSessionStore()
  const daemon = useDaemonStore()
  const view = ref<SpeedView | null>(null)

  function take(v: SpeedView) {
    takeCalls(Object.fromEntries(v.hooks.filter((h) => h.installed).map((h) => [h.address, h.calls])))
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

  /** Calls per second by hook address. */
  const { rates, take: takeCalls, active } = useToolPoll('speedhack', load, () => (view.value = null))
  // The top bar's Normal speed changes it too.
  watch(
    () => daemon.status?.speedhack?.speed,
    () => {
      if (active()) void load()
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
