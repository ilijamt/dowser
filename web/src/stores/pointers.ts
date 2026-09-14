import { defineStore } from 'pinia'
import { computed, reactive, ref, watch } from 'vue'
import { api, type PathItem, type PointerOptions, type PointerTargets, type ValueType } from '../api'
import { useSavedFiles } from '../composables/savedFiles'
import { steady } from '../poll'
import { useDaemonStore } from './daemon'
import { useSessionStore } from './session'

export const PATH_PAGE = 100

// Pointer tabs live on the daemon (status lists them); this holds the active tab's page
// of paths and each tab's address and value type.
export const usePointerStore = defineStore('pointers', () => {
  const session = useSessionStore()
  const daemon = useDaemonStore()
  const tab = ref(1)
  const forms = reactive<Record<number, { address: string; type: ValueType }>>({})
  const items = ref<PathItem[]>([])
  const offset = ref(0)
  /** Seconds of the stability check last started, 0 for a plain rescan. */
  const checking = ref(0)
  /** Where the paths lead now; on demand only, since it resolves every path. */
  const targets = ref<PointerTargets | null>(null)
  const targetsBusy = ref(false)
  /** The rescan form, kept here so it survives the form being hidden (an empty tab). */
  const rescanForm = reactive({ by: 'value' as 'value' | 'address', input: '', keepChecking: false, seconds: 60 })
  const { files, error: filesError, load: loadFiles } = useSavedFiles('pointers', {
    enabled: () => daemon.has('files') && daemon.has('pointers'),
  })

  const tabs = steady(() => daemon.status?.pointers ?? [])
  const info = computed(() => tabs.value.find((t) => t.id === tab.value) ?? null)
  /** The active tab, unless it is empty (an empty tab reports zeros). */
  const result = computed(() => {
    const i = info.value
    return i && (i.count || i.address || i.error || i.file || i.durationMs) ? i : null
  })
  const running = computed(() => daemon.job === 'pointers' && daemon.status?.pointerTab === tab.value)
  const form = (id: number) => (forms[id] ??= { address: '', type: 'int32' })
  const address = computed({
    get: () => form(tab.value).address,
    set: (v) => (form(tab.value).address = v),
  })
  const type = computed({
    get: () => form(tab.value).type,
    set: (v) => (form(tab.value).type = v),
  })

  // A closed tab (or tabs reset by a restarted daemon): fall back to the first.
  watch(tabs, (list) => {
    if (list.length && !list.some((t) => t.id === tab.value)) tab.value = list[0].id
  })

  async function load() {
    if (!daemon.has('pointers') || !info.value?.count || running.value) {
      items.value = []
      return
    }
    try {
      items.value = (await api.pointers(tab.value, offset.value, PATH_PAGE, type.value)).items
    } catch (e) {
      session.report(e)
    }
  }

  // A finished scan, rescan, load or clear reloads from the first page.
  watch(
    // One getter per value: a single getter returning a new array would fire on every status poll.
    [() => tab.value, () => info.value?.durationMs, () => info.value?.count, () => info.value?.file, () => running.value],
    () => {
      offset.value = 0
      void load()
    },
    // Also at once: the store may start after status already lists paths (kept across a reload).
    { immediate: true },
  )
  watch(type, () => void load())
  watch(
    [() => tab.value, () => result.value?.count, () => result.value?.durationMs, () => result.value?.rescans, () => running.value],
    () => (targets.value = null),
  )

  const act = (fn: () => Promise<unknown>) => daemon.act(fn, 'pointers')

  async function loadTargets() {
    const id = tab.value
    targetsBusy.value = true
    await act(async () => {
      const t = await api.pointerTargets(id)
      if (id === tab.value) targets.value = t
    })
    targetsBusy.value = false
  }

  /** Fills the active tab's form from a watch entry ("Find pointers"). */
  function target(addr: string, t: ValueType) {
    address.value = addr
    type.value = t
  }

  const start = (o: PointerOptions) => act(() => api.pointerScan(tab.value, address.value.trim(), o))
  const stop = () => daemon.stopJob()
  function rescan(by: { address: string; seconds?: number } | { value: string }) {
    checking.value = 'address' in by ? (by.seconds ?? 0) : 0
    return act(() =>
      api.rescanPointers(
        tab.value,
        'address' in by
          ? { address: by.address.trim(), seconds: by.seconds }
          : { type: type.value, value: by.value.trim() },
      ),
    )
  }
  const clear = () => act(() => api.clearPointers(tab.value))
  const addTab = () =>
    act(async () => {
      tab.value = (await api.pointerTabs.add()).id
    })
  const closeTab = () => act(() => api.pointerTabs.close(tab.value))
  const renameTab = (name: string) => act(() => api.pointerTabs.rename(tab.value, name))
  const save = (name: string) =>
    act(async () => {
      await api.savePointers(tab.value, name.trim())
      await loadFiles()
    })
  const loadFile = (name: string) => act(() => api.loadPointers(tab.value, name))
  const compare = (name: string) => act(() => api.comparePointers(tab.value, name))
  const deleteFile = (name: string) =>
    act(async () => {
      await api.deleteFile('pointers', name)
      await loadFiles()
    })

  async function goto(first: number) {
    offset.value = Math.max(0, first)
    await load()
  }

  return {
    tab, tabs, address, type, rescanForm, items, offset, info, result, running, checking, targets, targetsBusy, files, filesError,
    load, loadFiles, loadTargets, target, start, stop, rescan, compare, clear, addTab, renameTab, closeTab, save, loadFile, deleteFile, goto,
  }
})
