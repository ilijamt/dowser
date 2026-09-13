import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, ApiError, type MemoryView, type Module, type ValueType } from '../api'
import { useScanStore } from './scan'

/** Bytes shown at once: 32 rows of 16. */
export const VIEW_BYTES = 512

export const hex = (a: bigint) => '0x' + a.toString(16)

/** How the grid shows bytes: hex, or each row as aligned numbers of one type. */
export type ViewMode = 'hex' | 'int32' | 'float32' | 'int64'

export const useViewerStore = defineStore('viewer', () => {
  const scan = useScanStore()
  /** What the viewer follows: `0x...` or `module+offset`, resolved on every refresh. */
  const expr = ref('')
  const view = ref<MemoryView | null>(null)
  const error = ref('')
  /** Byte indexes that changed in the last refresh. */
  const changed = ref(new Set<number>())
  const selected = ref(0)
  const history = ref<string[]>([])
  const modules = ref<Module[]>([])
  const mode = ref<ViewMode>('hex')

  const start = computed(() => (view.value ? BigInt(view.value.address) : null))
  const bytes = computed<(number | null)[]>(() => {
    const d = view.value?.data ?? ''
    const out: (number | null)[] = []
    for (let i = 0; i < d.length; i += 2) {
      const h = d.slice(i, i + 2)
      out.push(h === '??' ? null : parseInt(h, 16))
    }
    return out
  })

  async function load() {
    if (!expr.value || !scan.status?.process) return
    try {
      const v = await api.memory(expr.value, VIEW_BYTES)
      const old = view.value
      const diff = new Set<number>()
      if (old && old.address === v.address) {
        for (let i = 0; i < v.data.length; i += 2) {
          if (old.data.slice(i, i + 2) !== v.data.slice(i, i + 2)) diff.add(i / 2)
        }
      }
      changed.value = diff
      view.value = v
      error.value = ''
    } catch (e) {
      error.value = e instanceof ApiError ? e.message : String(e)
    }
  }

  async function loadModules() {
    try {
      modules.value = await api.modules()
    } catch {
      modules.value = []
    }
  }
  watch(
    () => scan.status?.process?.pid,
    (pid) => {
      modules.value = []
      if (pid) void loadModules()
    },
    { immediate: true },
  )

  /** `module+offset` for an address inside a mapped module, else null. */
  function staticName(a: bigint): string | null {
    for (const m of modules.value) {
      const s = BigInt(m.start)
      if (a >= s && a < BigInt(m.end)) return `${m.name}+${hex(a - s)}`
    }
    return null
  }

  function go(target: string, remember = true) {
    const t = target.trim()
    if (!t) return
    if (remember && view.value && t !== expr.value) history.value = [...history.value.slice(-49), expr.value]
    expr.value = t
    view.value = null
    changed.value = new Set()
    selected.value = 0
    void load()
  }

  function back() {
    const h = [...history.value]
    const prev = h.pop()
    history.value = h
    if (prev) go(prev, false)
  }

  /** Moves the view by `delta` bytes, keeping the selected byte's place on screen. */
  function scroll(delta: number) {
    if (start.value === null) return
    const next = start.value + BigInt(delta)
    if (next < 0n) return
    const sel = selected.value
    go(hex(next), false)
    selected.value = sel
  }

  async function writeByte(index: number, value: number) {
    if (start.value === null) return
    try {
      await api.write(hex(start.value + BigInt(index)), 'bytes', value.toString(16).padStart(2, '0'))
    } catch (e) {
      error.value = e instanceof ApiError ? e.message : String(e)
    }
    await load()
  }

  async function writeValue(index: number, type: ValueType, value: string) {
    if (start.value === null) return
    try {
      await api.write(hex(start.value + BigInt(index)), type, value)
      error.value = ''
    } catch (e) {
      error.value = e instanceof ApiError ? e.message : String(e)
    }
    await load()
  }

  let timer: ReturnType<typeof setInterval> | undefined
  function startPolling() {
    stopPolling()
    timer = setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, 500)
  }
  function stopPolling() {
    clearInterval(timer)
  }

  return {
    expr, view, error, changed, selected, history, modules, mode, start, bytes,
    load, go, back, scroll, writeByte, writeValue, staticName, startPolling, stopPolling,
  }
})
