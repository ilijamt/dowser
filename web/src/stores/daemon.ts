import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, ApiError, FEATURES, type Feature, type Status } from '../api'
import { usePoll } from '../poll'
import { useSessionStore } from './session'

type StatusListener = (s: Status | null) => Promise<void> | void

// The daemon's status (polled), the attached process and the one job that runs at a time.
export const useDaemonStore = defineStore('daemon', () => {
  const session = useSessionStore()
  const status = ref<Status | null>(null)
  /** The search tab status reports on; undefined for the first. */
  const tab = ref<number | undefined>()
  const listeners: StatusListener[] = []
  let failures = 0
  /** Numbers each refresh, so a slow reply for a tab left meanwhile cannot switch back. */
  let latest = 0

  const proc = computed(() => status.value?.process ?? null)
  /** The running job, if any: a scan in any tab, a pointer job or a trace. */
  const job = computed(() => status.value?.job ?? null)
  const running = computed(() => !!job.value)
  const scanning = computed(() => !!status.value?.scanning)
  const progress = computed(() => status.value?.progress ?? 0)
  const features = computed<Feature[]>(() => status.value?.features ?? FEATURES)
  const has = (f: Feature) => features.value.includes(f)

  /** Runs after every status refresh (awaited), and with null when polling stops. */
  function onStatus(fn: StatusListener) {
    listeners.push(fn)
  }

  async function refresh() {
    const seq = ++latest
    try {
      let s: Status
      try {
        s = await api.status(tab.value)
      } catch (e) {
        // The tab is gone (attach or detach resets tabs): fall back to the first one.
        if (!(e instanceof ApiError && e.status === 404)) throw e
        tab.value = undefined
        s = await api.status()
      }
      if (seq !== latest) return
      status.value = s
      tab.value = s.tab
      failures = 0
      for (const fn of listeners) await fn(s)
    } catch (e) {
      if (seq !== latest) return
      // The daemon stopped answering (Deck asleep, daemon off): back to the connect form.
      if (e instanceof ApiError && e.status === 0 && ++failures >= 3) {
        session.disconnect('Disconnected, check the Deck: dowserd is not answering.')
      } else session.report(e)
    }
  }

  const poll = usePoll(refresh, () => (running.value ? 200 : 3000), { enabled: () => session.connected })

  function stop() {
    poll.stop()
    latest++
    status.value = null
    tab.value = undefined
    failures = 0
    for (const fn of listeners) void fn(null)
  }

  function start() {
    stop()
    return poll.start()
  }

  const reload = session.withReload(() => poll.start())
  /** Runs an action, then refreshes status at once. */
  function act(fn: () => Promise<unknown>) {
    session.error = ''
    return reload(fn)
  }

  const attach = (pid: number) => act(() => api.attach(pid))
  const detach = () => act(() => api.detach())
  const setPaused = (paused: boolean) => act(() => api.pause(paused))
  /** Stops the running job, whichever it is. */
  const stopJob = () => act(() => api.stop())

  return {
    status, tab, proc, job, running, scanning, progress, features,
    has, onStatus, refresh, start, stop, act, attach, detach, setPaused, stopJob,
  }
})
