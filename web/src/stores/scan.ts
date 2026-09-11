import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, ApiError, type ResultItem, type ScanRequest, type Status, type ValueType } from '../api'
import { useSessionStore } from './session'

export const PAGE = 100

export const useScanStore = defineStore('scan', () => {
  const session = useSessionStore()
  const status = ref<Status | null>(null)
  const items = ref<ResultItem[]>([])
  const total = ref(0)
  const offset = ref(0)
  const hex = ref(false)
  let timer: ReturnType<typeof setTimeout> | undefined
  let lastScans = -1
  let failures = 0

  const scanning = computed(() => !!status.value?.scanning)
  const type = computed<ValueType | null>(() => status.value?.type ?? null)

  async function loadResults() {
    if (!status.value || status.value.count === 0) {
      items.value = []
      total.value = status.value?.count ?? 0
      return
    }
    try {
      const r = await api.results(offset.value, PAGE)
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
      status.value = await api.status()
      failures = 0
      if (status.value.scans !== lastScans) {
        lastScans = status.value.scans
        offset.value = 0
      }
      if (!status.value.scanning) await loadResults()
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
    }, scanning.value ? 200 : 3000)
  }

  async function start() {
    stop()
    await refresh()
    schedule()
  }

  function stop() {
    clearTimeout(timer)
    status.value = null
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

  const startScan = (req: ScanRequest) => act(() => api.scan(req))
  const stopScan = () => act(() => api.stop())
  const reset = () => act(() => api.reset())
  const undo = () => act(() => api.undo())
  const detach = () => act(() => api.detach())
  const saveScan = (name: string) => act(() => api.saveScan(name))
  const deleteSaved = (name: string) => act(() => api.deleteSaved(name))
  const write = (address: string, t: ValueType, v: string) => act(() => api.write(address, t, v))
  const attach = (pid: number) => act(() => api.attach(pid))

  async function page(delta: number) {
    offset.value = Math.max(0, offset.value + delta * PAGE)
    await loadResults()
  }

  return { status, items, total, offset, hex, scanning, type, start, stop, refresh, startScan, stopScan, reset, undo, detach, saveScan, deleteSaved, write, attach, page }
})
