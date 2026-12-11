import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, ApiError, FEATURES, type Feature, type JobKind, type Status } from '../api'
import { steady, useLatest, usePoll } from '../poll'
import { useSessionStore, type ErrorPlace } from './session'

/** Status poll interval while no job runs. */
export const IDLE_MS = 3000

type StatusListener = (s: Status | null) => Promise<void> | void

// The daemon's status (polled), the attached process and the one job that runs at a time.
export const useDaemonStore = defineStore('daemon', () => {
  const session = useSessionStore()
  const status = ref<Status | null>(null)
  const listeners: StatusListener[] = []
  let failures = 0
  /** Numbers each refresh, so a slow reply cannot overwrite a newer one. */
  const refreshes = useLatest()
  /** The listeners of the last refresh, which an action waits for. */
  let settled: Promise<unknown> = Promise.resolve()

  const proc = steady(() => status.value?.process ?? null)
  /** The running job, if any: a scan in any tab, a pointer job, a trace or a preset. */
  const current = computed(() => status.value?.job ?? null)
  /** What the running job is, if any. */
  const job = computed(() => current.value?.kind ?? null)
  const running = computed(() => !!current.value)
  const progress = computed(() => current.value?.progress ?? 0)
  /** Whether a job of `kind` runs, in tab `tab` when given. */
  const runs = (kind: JobKind, tab?: number) =>
    current.value?.kind === kind && (tab === undefined || current.value.tab === tab)
  const features = steady<Feature[]>(() => status.value?.features ?? FEATURES)
  const has = (f: Feature) => features.value.includes(f)

  /** Runs after every status refresh (not awaited by the poll: a slow listener must not
   * hold up status), and with null when polling stops. */
  function onStatus(fn: StatusListener) {
    listeners.push(fn)
  }

  async function refresh() {
    if (!session.connected) return
    const latest = refreshes.begin()
    try {
      const s = await api.status()
      if (!latest()) return
      status.value = s
      failures = 0
      settled = Promise.allSettled(listeners.map((fn) => fn(s)))
    } catch (e) {
      if (!latest()) return
      // The daemon stopped answering (Deck asleep, daemon off): back to the connect form.
      if (e instanceof ApiError && e.status === 0 && ++failures >= 3) {
        session.disconnect('Disconnected, check the Deck: dowserd is not answering.')
      } else session.report(e)
    }
  }

  const poll = usePoll(refresh, () => (running.value ? 200 : IDLE_MS), { visibleOnly: true })

  function stop() {
    poll.stop()
    refreshes.bump()
    status.value = null
    failures = 0
    for (const fn of listeners) void fn(null)
  }

  function start() {
    stop()
    return poll.start()
  }

  /** Refreshes status now (and what listens to it) and restarts polling, so a job just
   * started is polled at the job rate at once rather than after the rest of the idle interval. */
  async function pollNow() {
    await poll.start()
    await settled
  }
  const reload = session.withReload(pollNow)
  /** Runs an action, then refreshes status at once; a failure is shown at `at`. */
  function act(fn: () => Promise<unknown>, at: ErrorPlace = '') {
    session.error = ''
    return reload(fn, at)
  }

  const attach = (pid: number) => act(() => api.attach(pid), 'processes')
  const detach = () =>
    act(async () => {
      await api.detach()
      // Until status reloads, pollers (memory viewer) must not ask about the released process.
      if (status.value) status.value = { ...status.value, process: null }
    })
  const setPaused = (paused: boolean) => act(() => api.pause(paused))
  const kill = () => act(() => api.kill())
  /** Stops the job this page shows running, whichever it is (not one started since); a
   * failure is shown at `at`. */
  const stopJob = (at: ErrorPlace = '') => act(() => api.stop(current.value?.id), at)

  return {
    status, proc, current, job, running, progress, features,
    has, runs, onStatus, refresh, pollNow, start, stop, act, attach, detach, setPaused, kill, stopJob,
  }
})
