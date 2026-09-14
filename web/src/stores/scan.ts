import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, errorText, type ResultItem, type ScanRequest, type ValueType } from '../api'
import { reconcile } from '../poll'
import { IDLE_MS, useDaemonStore } from './daemon'
import { useSessionStore } from './session'

export const PAGE = 100

// Holds the active search tab's results; other tabs live on the daemon and are fetched when selected.
export const useScanStore = defineStore('scan', () => {
  const session = useSessionStore()
  const daemon = useDaemonStore()
  const items = ref<ResultItem[]>([])
  const total = ref(0)
  const offset = ref(0)
  const hex = ref(false)
  // The tab and scan number the page is for; a new scan or another tab starts at the first page.
  let shown = ''
  // When the page was last fetched; while another job polls status every 200 ms, the
  // page is refreshed at the idle pace instead (each refresh re-renders up to 100 rows).
  let fetched = 0

  const tab = computed({
    get: () => daemon.tab,
    set: (id) => (daemon.tab = id),
  })
  // This tab's own scan, as opposed to one running in another tab.
  const busy = computed(() => daemon.status?.scanningTab === daemon.status?.tab && daemon.scanning)
  const type = computed<ValueType | null>(() => daemon.status?.type ?? null)

  async function loadResults() {
    const s = daemon.status
    if (!s || s.count === 0) {
      items.value = []
      total.value = s?.count ?? 0
      return
    }
    try {
      const r = await api.results(tab.value, offset.value, PAGE)
      fetched = Date.now()
      total.value = r.total
      items.value = reconcile(items.value, r.items, (it) => `${it.type}:${it.address}`)
      // The page vanished after a narrower scan.
      if (!r.items.length && offset.value > 0) {
        offset.value = 0
        await loadResults()
      }
    } catch (e) {
      session.report(e)
    }
  }

  daemon.onStatus(async (s) => {
    if (!s) {
      items.value = []
      total.value = 0
      offset.value = 0
      shown = ''
      return
    }
    const key = `${s.tab}:${s.scans}`
    const fresh = key !== shown
    if (fresh) {
      shown = key
      offset.value = 0
    }
    if (busy.value || (daemon.running && !fresh && Date.now() - fetched < IDLE_MS)) return
    await loadResults()
  })

  // An action here (a write, undo) shows its effect on the page at once.
  const act = (fn: () => Promise<unknown>) =>
    daemon.act(async () => {
      await fn()
      fetched = 0
    }, 'scan')

  async function select(id: number) {
    if (id === tab.value) return
    tab.value = id
    items.value = []
    await daemon.act(async () => {})
  }

  const addTab = () =>
    act(async () => {
      tab.value = (await api.tabs.add()).id
      items.value = []
    })
  const renameTab = (id: number, name: string) => act(() => api.tabs.rename(id, name))
  const closeTab = (id: number) =>
    act(async () => {
      await api.tabs.close(id)
      if (id === tab.value) tab.value = undefined
    })

  const startScan = (req: ScanRequest) => act(() => api.scan(tab.value, req))
  const stopScan = () => act(() => api.stop())
  const reset = () => act(() => api.reset(tab.value))
  const undo = () => act(() => api.undo(tab.value))
  const saveScan = (name: string) => act(() => api.saveScan(tab.value, name))
  const deleteSaved = (name: string) => act(() => api.deleteSaved(tab.value, name))
  /** Writes one value; false when it failed (the error is shown at the scan card). */
  async function write(address: string, t: ValueType, v: string) {
    let ok = false
    await act(async () => {
      await api.write(address, t, v)
      ok = true
    })
    return ok
  }

  /** Writes to many results, a few requests at a time; a failure does not stop the rest. */
  async function writeMany(list: { address: string; type: ValueType; value: string }[]) {
    let written = 0
    const errors: string[] = []
    await act(async () => {
      for (let i = 0; i < list.length; i += 8)
        await Promise.all(
          list.slice(i, i + 8).map((w) =>
            api.write(w.address, w.type, w.value).then(
              () => written++,
              (e) => errors.push(errorText(e)),
            ),
          ),
        )
    })
    return { written, failed: errors.length, error: errors[0] }
  }

  async function goto(first: number) {
    offset.value = Math.max(0, first)
    await loadResults()
  }

  return {
    tab, items, total, offset, hex, busy, type,
    select, addTab, renameTab, closeTab, startScan, stopScan, reset, undo, saveScan, deleteSaved, write, writeMany, goto,
  }
})
