import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, errorText, type MemoryView, type ValueType } from '../api'
import { toHex } from '../format'
import { usePoll } from '../poll'
import { useDaemonStore } from './daemon'
import { useToolsStore } from './tools'

/** Bytes shown at once: 32 rows of 16. */
export const VIEW_BYTES = 512

/** How the grid shows bytes: hex, or each row as aligned numbers of one type. */
export type ViewMode = 'hex' | 'int32' | 'float32' | 'int64'

export const useViewerStore = defineStore('viewer', () => {
  const daemon = useDaemonStore()
  const tools = useToolsStore()
  /** What the viewer follows: `0x...` or `module+offset`, resolved on every refresh. */
  const expr = ref('')
  const view = ref<MemoryView | null>(null)
  const error = ref('')
  /** Byte indexes that changed in the last refresh. */
  const changed = ref(new Set<number>())
  const selected = ref(0)
  const history = ref<string[]>([])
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
    if (!expr.value || !daemon.proc || !daemon.has('memory')) return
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
      error.value = errorText(e)
    }
  }

  /** Follows `target`; resolves once its bytes are loaded. */
  async function go(target: string, remember = true) {
    const t = target.trim()
    if (!t) return
    if (remember && view.value && t !== expr.value) history.value = [...history.value.slice(-49), expr.value]
    expr.value = t
    view.value = null
    changed.value = new Set()
    selected.value = 0
    await load()
  }

  function back() {
    const h = [...history.value]
    const prev = h.pop()
    history.value = h
    if (prev) void go(prev, false)
  }

  /** Moves the view by `delta` bytes, keeping the selected byte's place on screen. */
  function scroll(delta: number) {
    if (start.value === null) return
    const next = start.value + BigInt(delta)
    if (next < 0n) return
    const sel = selected.value
    void go(toHex(next), false)
    selected.value = sel
  }

  async function writeByte(index: number, value: number) {
    if (start.value === null) return
    try {
      await api.write(toHex(start.value + BigInt(index)), 'bytes', value.toString(16).padStart(2, '0'))
    } catch (e) {
      error.value = errorText(e)
    }
    await load()
  }

  async function writeValue(index: number, type: ValueType, value: string) {
    if (start.value === null) return
    try {
      await api.write(toHex(start.value + BigInt(index)), type, value)
      error.value = ''
    } catch (e) {
      error.value = errorText(e)
    }
    await load()
  }

  const poll = usePoll(load, 500, { visibleOnly: true, enabled: () => daemon.has('memory') && tools.open.memory })
  const startPolling = () => void poll.start()
  const stopPolling = () => poll.stop()

  return {
    expr, view, error, changed, selected, history, mode, start, bytes,
    load, go, back, scroll, writeByte, writeValue, startPolling, stopPolling,
  }
})
