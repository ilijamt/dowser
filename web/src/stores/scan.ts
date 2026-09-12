import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, ApiError, type ResultItem, type ScanRequest, type Status, type ValueType } from '../api'
import { useSessionStore } from './session'

export const PAGE = 100

// Holds the active search tab; other tabs live on the daemon and are fetched when selected.
export const useScanStore = defineStore('scan', () => {
  const session = useSessionStore()
  const status = ref<Status | null>(null)
  const tab = ref<number | undefined>()
  const items = ref<ResultItem[]>([])
  const total = ref(0)
  const offset = ref(0)
  const hex = ref(false)
  let timer: ReturnType<typeof setTimeout> | undefined
  let lastScans = -1
  let failures = 0

  const scanning = computed(() => !!status.value?.scanning)
  // Any job, a scan in any tab or a pointer scan: they run one at a time.
  const running = computed(() => !!status.value?.job)
  // This tab's own scan, as opposed to one running in another tab.
  const busy = computed(() => status.value?.scanningTab === status.value?.tab && scanning.value)
  const type = computed<ValueType | null>(() => status.value?.type ?? null)

  async function loadResults() {
    if (!status.value || status.value.count === 0) {
      items.value = []
      total.value = status.value?.count ?? 0
      return
    }
    try {
      const r = await api.results(tab.value, offset.value, PAGE)
      total.value = r.total
      items.value = r.items
      // The page vanished after a narrower scan.
      if (!r.items.length && offset.value > 0) {
        offset.value = 0
        await loadResults()
      }
    } catch (e) {
      session.report(e)
    }
  }

  async function refresh() {
    try {
      let s: Status
      try {
        s = await api.status(tab.value)
      } catch (e) {
        // The tab is gone (attach or detach resets tabs): fall back to the first one.
        if (!(e instanceof ApiError && e.status === 404)) throw e
        tab.value = undefined
        lastScans = -1
        s = await api.status()
      }
      status.value = s
      tab.value = s.tab
      failures = 0
      if (s.scans !== lastScans) {
        lastScans = s.scans
        offset.value = 0
      }
      if (!busy.value) await loadResults()
    } catch (e) {
      // The daemon stopped answering (Deck asleep, daemon off): back to the connect form.
      if (e instanceof ApiError && e.status === 0 && ++failures >= 3) {
        session.disconnect('Disconnected, check the Deck: dowserd is not answering.')
      } else session.report(e)
    }
  }

  function schedule() {
    clearTimeout(timer)
    if (!session.connected) return
    timer = setTimeout(async () => {
      await refresh()
      schedule()
    }, running.value ? 200 : 3000)
  }

  async function start() {
    stop()
    await refresh()
    schedule()
  }

  function stop() {
    clearTimeout(timer)
    status.value = null
    tab.value = undefined
    items.value = []
    total.value = 0
    offset.value = 0
    lastScans = -1
    failures = 0
  }

  async function act(fn: () => Promise<unknown>) {
    session.error = ''
    try {
      await fn()
    } catch (e) {
      session.report(e)
    }
    await refresh()
    schedule()
  }

  async function select(id: number) {
    if (id === tab.value) return
    tab.value = id
    items.value = []
    lastScans = -1
    await act(async () => {})
  }

  const addTab = () =>
    act(async () => {
      tab.value = (await api.addTab()).id
      items.value = []
      lastScans = -1
    })
  const renameTab = (id: number, name: string) => act(() => api.renameTab(id, name))
  const closeTab = (id: number) =>
    act(async () => {
      await api.closeTab(id)
      if (id === tab.value) {
        tab.value = undefined
        lastScans = -1
      }
    })

  const startScan = (req: ScanRequest) => act(() => api.scan(tab.value, req))
  const stopScan = () => act(() => api.stop())
  const reset = () => act(() => api.reset(tab.value))
  const undo = () => act(() => api.undo(tab.value))
  const detach = () => act(() => api.detach())
  const setPaused = (paused: boolean) => act(() => api.pause(paused))
  const saveScan = (name: string) => act(() => api.saveScan(tab.value, name))
  const deleteSaved = (name: string) => act(() => api.deleteSaved(tab.value, name))
  const write = (address: string, t: ValueType, v: string) => act(() => api.write(address, t, v))
  const attach = (pid: number) => act(() => api.attach(pid))

  async function goto(first: number) {
    offset.value = Math.max(0, first)
    await loadResults()
  }

  return {
    status, tab, items, total, offset, hex, scanning, running, busy, type,
    start, act, stop, refresh, select, addTab, renameTab, closeTab, startScan, stopScan, reset, undo, detach, setPaused,
    saveScan, deleteSaved, write, attach, goto,
  }
})
