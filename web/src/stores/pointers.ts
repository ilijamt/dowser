import { defineStore } from 'pinia'
import { computed, reactive, ref, watch } from 'vue'
import { api, ApiError, type PathItem, type PointerOptions, type SavedFile, type ValueType } from '../api'
import { useScanStore } from './scan'
import { useSessionStore } from './session'

export const PATH_PAGE = 100

// Pointer tabs live on the daemon (status lists them); this holds the active tab's page
// of paths and each tab's address and value type.
export const usePointerStore = defineStore('pointers', () => {
  const session = useSessionStore()
  const scan = useScanStore()
  const tab = ref(1)
  const forms = reactive<Record<number, { address: string; type: ValueType }>>({})
  const items = ref<PathItem[]>([])
  const offset = ref(0)
  const files = ref<SavedFile[]>([])
  /** Why saved lists are unavailable (no data folder), if they are. */
  const filesError = ref('')

  const tabs = computed(() => scan.status?.pointers ?? [])
  const info = computed(() => tabs.value.find((t) => t.id === tab.value) ?? null)
  const running = computed(() => scan.status?.job === 'pointers' && scan.status?.pointerTab === tab.value)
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
    if (!info.value?.count || running.value) {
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
  )
  watch(type, () => void load())

  async function loadFiles() {
    try {
      files.value = await api.pointerFiles()
      filesError.value = ''
    } catch (e) {
      files.value = []
      filesError.value = e instanceof ApiError ? e.message : String(e)
    }
  }
  // Saved lists are per game.
  watch(
    () => scan.status?.process?.name,
    (name) => (name ? void loadFiles() : (files.value = [])),
    { immediate: true },
  )

  /** Fills the active tab's form from a watch entry ("Find pointers"). */
  function target(addr: string, t: ValueType) {
    address.value = addr
    type.value = t
  }

  const start = (o: PointerOptions) => scan.act(() => api.pointerScan(tab.value, address.value.trim(), o))
  const stop = () => scan.act(() => api.stop())
  const rescan = (by: { address: string; seconds?: number } | { value: string }) =>
    scan.act(() =>
      api.rescanPointers(
        tab.value,
        'address' in by
          ? { address: by.address.trim(), seconds: by.seconds }
          : { type: type.value, value: by.value.trim() },
      ),
    )
  const clear = () => scan.act(() => api.clearPointers(tab.value))
  const addTab = () =>
    scan.act(async () => {
      tab.value = (await api.addPointerTab()).id
    })
  const closeTab = () => scan.act(() => api.closePointerTab(tab.value))
  const renameTab = (name: string) => scan.act(() => api.renamePointerTab(tab.value, name))
  const save = (name: string) =>
    scan.act(async () => {
      await api.savePointers(tab.value, name.trim())
      await loadFiles()
    })
  const loadFile = (name: string) => scan.act(() => api.loadPointers(tab.value, name))
  const compare = (name: string) => scan.act(() => api.comparePointers(tab.value, name))
  const deleteFile = (name: string) =>
    scan.act(async () => {
      await api.deletePointerFile(name)
      await loadFiles()
    })

  async function goto(first: number) {
    offset.value = Math.max(0, first)
    await load()
  }

  return {
    tab, tabs, address, type, items, offset, info, running, files, filesError,
    load, loadFiles, target, start, stop, rescan, compare, clear, addTab, renameTab, closeTab, save, loadFile, deleteFile, goto,
  }
})
