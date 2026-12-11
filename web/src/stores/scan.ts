import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, errorText, type ResultItem, type ScanRequest, type TabInfo, type ValueType } from '../api'
import { reconcile, steady, useLatest } from '../poll'
import { IDLE_MS, useDaemonStore } from './daemon'
import { useSessionStore } from './session'
import { useSavedFiles } from '../composables/savedFiles'
import { count } from '../format'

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

  /** Every search tab, as status lists them. */
  const tabs = steady<TabInfo[]>(() => daemon.status?.tabs ?? [])
  /** The tab shown. */
  const tab = ref(1)
  /** The shown tab's status. */
  const info = computed(() => tabs.value.find((t) => t.id === tab.value) ?? tabs.value[0] ?? null)
  const id = () => info.value?.id
  // A closed tab, or tabs reset by attach or detach: the first one.
  watch(tabs, (list) => {
    if (list.length && !list.some((t) => t.id === tab.value)) tab.value = list[0].id
  })
  // This tab's own scan, as opposed to one running in another tab.
  const busy = computed(() => !!info.value && daemon.runs('scan', info.value.id))
  /** A scan runs in another tab. */
  const otherBusy = computed(() => daemon.job === 'scan' && !busy.value)
  const type = computed<ValueType | null>(() => info.value?.type ?? null)

  // Numbers each fetch, so a slow reply for a page or tab left meanwhile is dropped.
  const asked = useLatest()
  async function loadResults() {
    const latest = asked.begin()
    const t = info.value
    if (!t || t.count === 0) {
      items.value = []
      total.value = t?.count ?? 0
      return
    }
    try {
      const r = await api.results(t.id, offset.value, PAGE)
      if (!latest()) return
      fetched = Date.now()
      total.value = r.total
      items.value = reconcile(items.value, r.items, (it) => `${it.type}:${it.address}`)
      // The page vanished after a narrower scan.
      if (!r.items.length && offset.value > 0) {
        offset.value = 0
        await loadResults()
      }
    } catch (e) {
      if (latest()) session.report(e)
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
    const t = info.value
    const key = `${t?.id}:${t?.scans}`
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

  async function select(to: number) {
    if (to === tab.value) return
    tab.value = to
    items.value = []
    await daemon.pollNow()
  }

  const addTab = () =>
    act(async () => {
      tab.value = (await api.tabs.add()).id
      items.value = []
    })
  const renameTab = (id: number, name: string) => act(() => api.tabs.rename(id, name))
  const closeTab = (id: number) => act(() => api.tabs.close(id))

  const startScan = (req: ScanRequest) => act(() => api.scan(id(), req))
  const reset = () => act(() => api.reset(id()))
  const undo = () => act(() => api.undo(id()))
  // Saved results files on the Deck (the files feature). Saving and loading run as the
  // tab's scan job, so the progress bar shows them; status `file` tells how the last one ended.
  const fileJob = computed(() => (busy.value ? (daemon.current?.file ?? null) : null))
  // The file each tab's results were last saved to or loaded from, for "Save to".
  const fileOf = ref<Record<number, string>>({})
  const file = computed(() => (info.value ? (fileOf.value[info.value.id] ?? null) : null))
  // What the last load into the shown tab kept; the daemon keeps it until that tab's next scan.
  const loadNote = computed(() => {
    const f = info.value?.file
    if (!f || f.op !== 'load' || f.error) return ''
    const kept = count(f.kept, 'result')
    const dropped = f.dropped ? `; ${f.dropped.toLocaleString()} dropped, no longer in the game's memory` : ''
    return `Loaded ${f.name}: ${kept}${dropped}.`
  })
  // The last file outcome acted on per tab, so one that just ended is acted on once.
  const seen: Record<number, string> = {}
  daemon.onStatus(async (s) => {
    if (!s) return
    for (const t of s.tabs) {
      // Starting a save or load clears the tab's outcome, so each new one shows up as a change.
      const f = t.file
      const key = f ? `${f.op}:${f.name}:${f.durationMs}:${f.error}` : ''
      const before = seen[t.id]
      seen[t.id] = key
      // One that ended before this page saw the tab is old news.
      if (!f || before === undefined || before === key) continue
      if (f.error) {
        session.report(f.error, 'scan')
        continue
      }
      fileOf.value[t.id] = f.name
      if (f.op === 'save') await saved.reload()
    }
  })

  const saved = useSavedFiles('scans', {
    at: 'scan',
    enabled: () => daemon.has('files'),
    run: act,
    save: (name) => act(() => api.saveScanFile(id(), name.trim())),
    load: (name) => act(() => api.loadScanFile(id(), name)),
    suggest: () => file.value,
  })

  const saveScan = (name: string) => act(() => api.saveScan(id(), name))
  const deleteSaved = (name: string) => act(() => api.deleteSaved(id(), name))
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
    tab, tabs, info, items, total, offset, hex, busy, otherBusy, type,
    select, addTab, renameTab, closeTab, startScan, reset, undo, saveScan, deleteSaved, write, writeMany, goto,
    saved, fileJob, loadNote,
  }
})
