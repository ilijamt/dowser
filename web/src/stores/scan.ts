import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, type ResultItem, type ScanRequest, type ValueType } from '../api'
import { useDaemonStore } from './daemon'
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

  daemon.onStatus(async (s) => {
    if (!s) {
      items.value = []
      total.value = 0
      offset.value = 0
      shown = ''
      return
    }
    const key = `${s.tab}:${s.scans}`
    if (key !== shown) {
      shown = key
      offset.value = 0
    }
    if (!busy.value) await loadResults()
  })

  async function select(id: number) {
    if (id === tab.value) return
    tab.value = id
    items.value = []
    await daemon.act(async () => {})
  }

  const addTab = () =>
    daemon.act(async () => {
      tab.value = (await api.tabs.add()).id
      items.value = []
    })
  const renameTab = (id: number, name: string) => daemon.act(() => api.tabs.rename(id, name))
  const closeTab = (id: number) =>
    daemon.act(async () => {
      await api.tabs.close(id)
      if (id === tab.value) tab.value = undefined
    })

  const startScan = (req: ScanRequest) => daemon.act(() => api.scan(tab.value, req))
  const stopScan = () => daemon.act(() => api.stop())
  const reset = () => daemon.act(() => api.reset(tab.value))
  const undo = () => daemon.act(() => api.undo(tab.value))
  const saveScan = (name: string) => daemon.act(() => api.saveScan(tab.value, name))
  const deleteSaved = (name: string) => daemon.act(() => api.deleteSaved(tab.value, name))
  const write = (address: string, t: ValueType, v: string) => daemon.act(() => api.write(address, t, v))

  async function goto(first: number) {
    offset.value = Math.max(0, first)
    await loadResults()
  }

  return {
    tab, items, total, offset, hex, busy, type,
    select, addTab, renameTab, closeTab, startScan, stopScan, reset, undo, saveScan, deleteSaved, write, goto,
  }
})
