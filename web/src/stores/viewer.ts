import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, errorText, type Disassembly, type MemoryView, type ValueType } from '../api'
import { toHex } from '../format'
import { usePoll } from '../poll'
import { useDaemonStore } from './daemon'
import { useToolsStore } from './tools'

/** Bytes shown at once: 32 rows of 16. */
export const VIEW_BYTES = 512
/** Instructions shown at once. */
export const CODE_ROWS = 32

/** How the viewer shows memory: hex, each row as aligned numbers of one type, or as code. */
export type ViewMode = 'hex' | 'int32' | 'float32' | 'int64' | 'code'

export const useViewerStore = defineStore('viewer', () => {
  const daemon = useDaemonStore()
  const tools = useToolsStore()
  /** What the viewer follows: `0x...` or `module+offset`, resolved on every refresh. */
  const expr = ref('')
  const view = ref<MemoryView | null>(null)
  /** The disassembly, in code mode (instead of `view`). */
  const code = ref<Disassembly | null>(null)
  const error = ref('')
  /** Why the last write failed. */
  const writeError = ref('')
  /** Byte indexes that changed in the last refresh. */
  const changed = ref(new Set<number>())
  const selected = ref(0)
  /** The selected instruction's row, in code mode. */
  const line = ref(0)
  const history = ref<string[]>([])
  const mode = ref<ViewMode>('hex')

  const start = computed(() => (view.value ? BigInt(view.value.address) : null))
  const loaded = computed(() => (mode.value === 'code' ? code.value !== null : view.value !== null))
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
    // A reply for another address or mode (the user moved on meanwhile) is dropped.
    const e = expr.value
    const asCode = mode.value === 'code'
    try {
      if (asCode) {
        const d = await api.disasm(e, CODE_ROWS)
        if (e !== expr.value || mode.value !== 'code') return
        code.value = d
        error.value = ''
        return
      }
      const v = await api.memory(e, VIEW_BYTES)
      if (e !== expr.value || mode.value === 'code') return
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
    } catch (err) {
      if (e === expr.value) error.value = errorText(err)
    }
  }

  /** Follows `target`; resolves once its bytes are loaded. */
  async function go(target: string, remember = true) {
    const t = target.trim()
    if (!t) return
    if (remember && loaded.value && t !== expr.value) history.value = [...history.value.slice(-49), expr.value]
    expr.value = t
    view.value = null
    code.value = null
    changed.value = new Set()
    selected.value = 0
    line.value = 0
    await load()
  }

  /** Opens `target` as hex or as code (actions from other cards). */
  function show(target: string, as: 'hex' | 'code') {
    if ((as === 'code') !== (mode.value === 'code')) mode.value = as
    return go(target)
  }

  /** Switches how memory is shown; hex and code start at the selected byte or instruction. */
  function setMode(m: ViewMode) {
    const old = mode.value
    mode.value = m
    if (m === 'code' && old !== 'code' && start.value !== null) {
      void go(toHex(start.value + BigInt(selected.value)), false)
    } else if (old === 'code' && m !== 'code') {
      const row = code.value?.items[line.value]
      if (row) void go(row.address, false)
      else void load()
    }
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

  /**
   * Moves the disassembly by `rows` instructions, keeping the selected row's place.
   * Up, the daemon decodes back to the instructions that lead to the top one.
   */
  async function scrollCode(rows: number) {
    const d = code.value
    if (!d) return
    const e = expr.value
    try {
      // Replaced in place (not through go), so the rows and their focus stay.
      const next =
        rows > 0
          ? await api.disasm(d.items[rows]?.address ?? d.next, CODE_ROWS)
          : await api.disasm(expr.value, CODE_ROWS, -rows)
      if (expr.value !== e || mode.value !== 'code') return
      expr.value = next.address
      code.value = next
      error.value = ''
    } catch (e) {
      error.value = errorText(e)
    }
  }

  /** Writes at the byte `index` of the view; true when it went through. A failure stays in
   * `writeError` until the next write (a refresh clears only `error`). */
  async function write(index: number, type: ValueType, value: string) {
    if (start.value === null) return false
    writeError.value = ''
    let ok = true
    try {
      await api.write(toHex(start.value + BigInt(index)), type, value)
    } catch (e) {
      writeError.value = errorText(e)
      ok = false
    }
    await load()
    return ok
  }
  const writeByte = (index: number, value: number) => write(index, 'bytes', value.toString(16).padStart(2, '0'))
  const writeValue = write

  // Code rarely changes (a catcher's patch), so the disassembly is refreshed every 5 s.
  const poll = usePoll(load, () => (mode.value === 'code' ? 5000 : 500), {
    visibleOnly: true,
    active: () => daemon.has('memory') && tools.open.memory,
  })
  // Switching modes loads at once; the next refresh comes at the new mode's pace.
  watch(mode, () => poll.delay())
  const startPolling = () => void poll.start()
  const stopPolling = () => poll.stop()

  return {
    expr, view, code, error, writeError, changed, selected, line, history, mode, start, loaded, bytes,
    load, go, show, setMode, back, scroll, scrollCode, writeByte, writeValue, startPolling, stopPolling,
  }
})
