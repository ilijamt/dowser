import { defineStore } from 'pinia'
import { ref } from 'vue'
import { api, errorText, type UnrandomTarget } from '../api'
import { reconcile, useLatest } from '../poll'
import { useToolPoll } from '../composables/toolPoll'
import { useDaemonStore } from './daemon'

// The unrandomizer: the game's random number functions, each hooked or not, the one value
// they return, and their calls per second, polled while the card is open.
export const useUnrandomStore = defineStore('unrandom', () => {
  const daemon = useDaemonStore()
  const targets = ref<UnrandomTarget[]>([])
  const unityError = ref<string | null>(null)
  const loadError = ref('')
  const loaded = ref(false)
  // The value as shown: a percentage of each range, and Count up.
  const percent = ref(0)
  const counting = ref(false)
  // Set from a value change until it is sent and answered, so a poll does not put the old one back.
  let editing = 0
  let sendTimer: ReturnType<typeof setTimeout> | undefined
  // A reply from another process, or one asked before a value change, is dropped.
  const loads = useLatest()

  async function load() {
    if (!daemon.proc) return
    const latest = loads.begin()
    try {
      const v = await api.unrandomizer()
      if (!latest()) return
      take(Object.fromEntries(v.targets.map((t) => [t.id, t.calls])))
      targets.value = reconcile(targets.value, v.targets, (t) => t.id)
      unityError.value = v.unityError
      if (!editing) {
        percent.value = Math.round(v.fraction * 10000) / 100
        counting.value = v.mode === 'count'
      }
      loadError.value = ''
      loaded.value = true
    } catch (e) {
      if (latest()) loadError.value = errorText(e)
    }
  }

  /** Calls per second by target id. */
  const { rates, take } = useToolPoll('unrandom', load, () => {
    loads.bump()
    targets.value = []
    loaded.value = false
  })

  /** Sends the value shown, 250 ms after the last change. */
  function sendValue() {
    if (sendTimer === undefined) editing++
    clearTimeout(sendTimer)
    sendTimer = setTimeout(async () => {
      sendTimer = undefined
      const fraction = Math.min(100, Math.max(0, percent.value ?? 0)) / 100
      try {
        await daemon.act(() => api.setUnrandom(counting.value ? 'count' : 'fraction', fraction), 'unrandom')
      } finally {
        loads.bump()
        editing--
      }
    }, 250)
  }

  async function toggle(id: string, on: boolean) {
    await daemon.act(() => (on ? api.installUnrandom(id) : api.uninstallUnrandom(id)), 'unrandom')
    await load()
  }

  return { targets, unityError, loadError, loaded, percent, counting, rates, load, sendValue, toggle }
})
