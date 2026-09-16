import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { api, errorText, type DissectField, type Dissection, type FieldType, type StructDef, type StructField } from '../api'
import { TYPE_SIZE, parseHex, toHex } from '../format'
import { onVisible, usePoll } from '../poll'
import { useDaemonStore } from './daemon'
import { useModulesStore } from './modules'
import { useSessionStore } from './session'
import { useToolsStore } from './tools'

/** Most addresses compared side by side, and pointer levels opened inline. */
export const MAX_COLUMNS = 8
export const MAX_DEPTH = 3
export const LENGTHS = [128, 256, 512, 1024, 2048, 4096]

/** A structure shown: the root (no offsets) or one a pointer field leads to. */
export interface StructNode {
  /** The pointer offsets followed from each address (`[[address+o1]+o2]`). */
  offsets: string[]
  /** The structure it is read as; null for guesses only. */
  struct: string | null
  data: Dissection | null
  error: string
}

export const nodeKey = (offsets: string[]) => offsets.join('/')

/** `expr` moved on by `off` bytes, kept in its own form where that can be written. */
export function exprPlus(expr: string, off: bigint, resolved: bigint | null, baseOf: (a: bigint) => string): string {
  const e = expr.trim()
  if (off === 0n) return e
  const v = /^\$(\w+)(?:\s*\+\s*(0x[0-9a-f]+))?$/i.exec(e)
  if (v) return `$${v[1]}+${toHex(BigInt(v[2] ?? 0) + off)}`
  if (/^0x[0-9a-f]+$/i.test(e)) return toHex(BigInt(e) + off)
  const m = /^([^:@[\]$]+)\+(0x[0-9a-f]+)$/i.exec(e)
  if (m) return `${m[1]}+${toHex(BigInt(m[2]) + off)}`
  // A named path cannot take an offset: the address it leads to now.
  return resolved === null ? e : baseOf(resolved + off)
}

/** Bytes a field of `type` covers (`length` for bytes and strings). */
export function fieldSize(type: FieldType, ptrSize: number, length?: number): number {
  if (type === 'pointer') return ptrSize
  return TYPE_SIZE[type] ?? length ?? 1
}

// The structure dissector: one or more addresses (compare), read as fields with guessed
// types around a user structure's, with pointer fields opened inline.
export const useStructStore = defineStore('structs', () => {
  const daemon = useDaemonStore()
  const tools = useToolsStore()
  const session = useSessionStore()
  const modules = useModulesStore()

  /** The user's structures; kept with the address list (attach clears them). */
  const defs = ref<StructDef[]>([])
  /** The addresses compared, each as typed (`0x...`, `module+offset`, `$var`, a named path). */
  const columns = ref<string[]>([])
  /** The root's structure; null shows guesses only. */
  const struct = ref<string | null>(null)
  const length = ref(256)
  /** Shown structures by `nodeKey`: the root and each pointer field opened. */
  const nodes = ref<Record<string, StructNode>>({})
  /** Cells whose text changed in the last refresh: `node|offset|column`. */
  const changed = ref(new Set<string>())

  const root = computed(() => nodes.value[''] ?? null)
  const def = (name: string | null) => (name ? (defs.value.find((d) => d.name === name) ?? null) : null)

  async function loadDefs() {
    if (!daemon.has('memory') || !daemon.proc) {
      defs.value = []
      return
    }
    try {
      defs.value = await api.structs()
      if (struct.value && !def(struct.value)) struct.value = null
    } catch (e) {
      session.report(e)
    }
  }

  async function loadNode(key: string) {
    const n = nodes.value[key]
    const cols = columns.value
    if (!n || !cols.length) return
    try {
      const d = await api.dissect(cols, {
        length: key === '' ? length.value : undefined,
        struct: n.struct,
        offsets: n.offsets,
      })
      // Dropped when the user moved on meanwhile.
      if (nodes.value[key] !== n || columns.value !== cols) return
      const old = n.data
      if (old) {
        const before = new Map(old.fields.map((f) => [f.offset, f]))
        for (const f of d.fields) {
          const o = before.get(f.offset)
          f.cells.forEach((c, i) => {
            const id = `${key}|${f.offset}|${i}`
            if (o && o.type === f.type && o.cells[i] && o.cells[i].text !== c.text) changed.value.add(id)
            else changed.value.delete(id)
          })
        }
      }
      n.data = d
      n.error = ''
    } catch (e) {
      if (nodes.value[key] === n) n.error = errorText(e)
    }
  }

  async function load() {
    if (!columns.value.length || !daemon.proc) return
    await Promise.all(Object.keys(nodes.value).map(loadNode))
  }

  const poll = usePoll(load, 500, {
    visibleOnly: true,
    enabled: () => daemon.has('memory') && tools.open.struct && columns.value.length > 0,
  })
  const startPolling = () => void poll.start()
  const stopPolling = () => poll.stop()

  /** Shows the structure at `address` (closing any opened pointers and compared addresses). */
  async function go(address: string) {
    const a = address.trim()
    if (!a) return
    columns.value = [a]
    changed.value = new Set()
    nodes.value = { '': { offsets: [], struct: struct.value, data: null, error: '' } }
    await Promise.all([loadNode(''), defs.value.length ? null : loadDefs()])
  }

  function reloadAll() {
    changed.value = new Set()
    for (const n of Object.values(nodes.value)) n.data = null
    return load()
  }

  function compareWith(address: string) {
    const a = address.trim()
    if (!a || columns.value.length >= MAX_COLUMNS) return
    columns.value = [...columns.value, a]
    return reloadAll()
  }

  function removeColumn(i: number) {
    if (i === 0 && columns.value.length === 1) return
    columns.value = columns.value.filter((_, j) => j !== i)
    return reloadAll()
  }

  function setStruct(name: string | null) {
    struct.value = name
    const r = nodes.value['']
    if (r) {
      r.struct = name
      r.data = null
      void loadNode('')
    }
  }

  function setLength(n: number) {
    length.value = n
    void loadNode('')
  }

  /** Opens or closes the structure a pointer field of `parent` leads to. */
  function toggle(parent: StructNode, f: DissectField) {
    const offsets = [...parent.offsets, f.offset]
    const key = nodeKey(offsets)
    const next = { ...nodes.value }
    if (next[key]) {
      // Closing one closes everything opened inside it.
      for (const k of Object.keys(next)) if (k === key || k.startsWith(key + '/')) delete next[k]
      nodes.value = next
      return
    }
    if (offsets.length > MAX_DEPTH) return
    next[key] = { offsets, struct: f.struct ?? null, data: null, error: '' }
    nodes.value = next
    void loadNode(key)
  }

  /** The node a field belongs to, or the structure it can be edited in (null: none to edit). */
  const editable = (n: StructNode) => n.offsets.length === 0 || n.struct !== null

  /**
   * Changes field `f` of node `n` in its structure; the root without one first gets a
   * new structure, named by `name()`. Fields it would overlap are dropped.
   */
  async function editField(n: StructNode, f: DissectField, patch: Partial<StructField>, name: () => Promise<string | null>) {
    let s = n.struct
    if (!s) {
      if (n.offsets.length) return
      s = await name()
      if (!s) return
    }
    const ptr = n.data?.pointerSize ?? 8
    const d = def(s)
    const old = d?.fields.find((x) => parseHex(x.offset) === parseHex(f.offset))
    const field: StructField = {
      offset: f.offset,
      type: f.type,
      ...(f.type === 'bytes' || f.type === 'utf8' || f.type === 'utf16' ? { length: f.size } : {}),
      ...old,
      ...patch,
    }
    if (field.type !== 'pointer') delete field.struct
    if (!(field.type in TYPE_SIZE) && field.type !== 'pointer') field.length ??= f.size
    else delete field.length
    const start = parseHex(field.offset) ?? 0n
    const end = start + BigInt(fieldSize(field.type, ptr, field.length))
    const rest = (d?.fields ?? []).filter((x) => {
      const a = parseHex(x.offset) ?? 0n
      const b = a + BigInt(fieldSize(x.type, 8, x.length))
      return a !== start && (b <= start || a >= end)
    })
    try {
      await api.setStruct(s, [...rest, field])
    } catch (e) {
      session.report(e, 'struct')
      return
    }
    await loadDefs()
    if (!n.struct) {
      n.struct = s
      if (n.offsets.length === 0) struct.value = s
    }
    // A pointer's structure changed: an opened child follows it.
    const child = nodes.value[nodeKey([...n.offsets, f.offset])]
    if (child && 'struct' in patch) child.struct = field.struct ?? null
    await load()
  }

  async function deleteDef(name: string) {
    try {
      await api.deleteStruct(name)
    } catch (e) {
      session.report(e, 'struct')
    }
    for (const n of Object.values(nodes.value)) if (n.struct === name) n.struct = null
    if (struct.value === name) struct.value = null
    await loadDefs()
    await reloadAll()
  }

  /** Field `f`'s address in column `col`, when that column resolves. */
  function addressOf(n: StructNode, f: DissectField, col: number): bigint | null {
    const a = n.data?.columns[col]?.address
    return a ? BigInt(a) + BigInt(f.offset) : null
  }

  /** An address list location for field `f` of node `n` in column `col`: base and pointer offsets. */
  function locationOf(n: StructNode, f: DissectField, col: number): { base: string; offsets: string[] } | null {
    const expr = columns.value[col]
    const rootAddr = nodes.value['']?.data?.columns[col]?.address
    if (!expr || !rootAddr) return null
    const r = BigInt(rootAddr)
    const path = [...n.offsets, f.offset]
    const [first, ...rest] = path
    return { base: exprPlus(expr, BigInt(first), r, modules.baseOf), offsets: rest }
  }

  function clear() {
    columns.value = []
    nodes.value = {}
    defs.value = []
    struct.value = null
    changed.value = new Set()
  }

  // Attach drops the structures; the addresses meant something in the old process only.
  watch(
    () => daemon.proc?.pid,
    () => {
      clear()
      void loadDefs()
    },
  )
  onVisible(() => void loadDefs())

  return {
    defs, columns, struct, length, nodes, changed, root, def, loadDefs, load, go, compareWith, removeColumn,
    setStruct, setLength, toggle, editable, editField, deleteDef, addressOf, locationOf, startPolling, stopPolling,
  }
})
