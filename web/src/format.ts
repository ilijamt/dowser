import type { CodeRow, Op, ValueType } from './api'

/** Disassembly rows as text: address (module+offset inside an image), bytes and instruction in aligned columns. */
export function codeLines(code: CodeRow[]): string {
  const at = (l: CodeRow) => l.static ?? l.address
  const a = Math.max(...code.map((l) => at(l).length))
  const b = Math.max(...code.map((l) => l.bytes.length))
  return code.map((l) => `${at(l).padEnd(a)}  ${l.bytes.padEnd(b)}  ${l.text}`).join('\n')
}

/** Bytes of each number type, in the order the memory viewer's inspector lists them. */
export const TYPE_SIZE: Partial<Record<ValueType, number>> = {
  int8: 1, uint8: 1, int16: 2, uint16: 2, int32: 4, uint32: 4, int64: 8, uint64: 8, float32: 4, float64: 8,
  fixed: 8,
}
export const NUMBER_TYPES = Object.keys(TYPE_SIZE) as ValueType[]

/** Typed as decimals: Float, Double and fixed-point (Q48.16, as Photon Quantum's FP). */
export const isFloat = (t: ValueType | null | undefined) => t === 'float32' || t === 'float64' || t === 'fixed'
export const isInt = (t: ValueType | null | undefined): boolean => !!t && t in TYPE_SIZE && !isFloat(t)

/** `n` and its noun: `1 result`, `2,048 results`. */
export const count = (n: number, one: string, many = one + 's') => `${n.toLocaleString()} ${n === 1 ? one : many}`

/** Bytes a watchpoint covers for a value type; null for types it cannot watch whole. */
export const watchSize = (t: ValueType): number | null => TYPE_SIZE[t] ?? null

export const OPS: { id: Op; label: string; first: boolean }[] = [
  { id: 'eq', label: 'Exact value', first: true },
  { id: 'ne', label: 'Not equal', first: true },
  { id: 'gt', label: 'Bigger than', first: true },
  { id: 'lt', label: 'Smaller than', first: true },
  { id: 'range', label: 'Value between', first: true },
  { id: 'any', label: 'Unknown initial value', first: true },
  { id: 'changed', label: 'Changed value', first: false },
  { id: 'unchanged', label: 'Unchanged value', first: false },
  { id: 'increased', label: 'Increased value', first: false },
  { id: 'decreased', label: 'Decreased value', first: false },
  { id: 'increased_by', label: 'Increased value by', first: false },
  { id: 'decreased_by', label: 'Decreased value by', first: false },
]

export const isText = (t: ValueType | null | undefined) => t === 'bytes' || t === 'utf8' || t === 'utf16'
const TEXT_OPS: Op[] = ['eq', 'ne', 'changed', 'unchanged']

// Ops usable on a first scan: everything with `first`. After a scan: everything except `any`.
// Byte arrays and strings support only exact, not equal, changed and unchanged.
export const opsFor = (firstScan: boolean, type?: ValueType) =>
  OPS.filter(
    (o) =>
      (firstScan ? o.first : o.id !== 'any') &&
      (!isText(type) || TEXT_OPS.includes(o.id)) &&
      // "All" holds six snapshots' worth of an unknown-value scan: not offered.
      !(type === 'all' && o.id === 'any'),
  )

export const needsValue = (op: Op) => !['any', 'changed', 'unchanged', 'increased', 'decreased'].includes(op)

// Integers show as two's complement hex of the type width.
export function showValue(v: string | null, type: ValueType | null | undefined, hex: boolean): string {
  if (v === null || v === undefined) return '—'
  // The daemon spells floats out in full (a denormal is 40 zeros and digits); show very small and
  // very large ones with an exponent, as the memory inspector does. The daemon reads both back.
  if (isFloat(type)) {
    const n = Number(v)
    return Number.isFinite(n) && n !== 0 && (Math.abs(n) < 1e-6 || Math.abs(n) >= 1e21) ? String(n) : v
  }
  if (!hex || !type || !isInt(type)) return v
  try {
    let n = BigInt(v)
    if (n < 0n) n += 1n << BigInt(TYPE_SIZE[type]! * 8)
    return '0x' + n.toString(16).toUpperCase()
  } catch {
    return v
  }
}

// Value sent to the API; hex input gets a 0x prefix.
export function wireValue(v: string, type: ValueType | null | undefined, hex: boolean): string {
  const t = v.trim()
  if (!hex || !isInt(type) || /^[-+]?0x/i.test(t)) return t
  return '0x' + t
}

/** Cheat Engine's names for the common types; the rest are grouped as variants. */
export const TYPE_LABELS: Record<ValueType, string> = {
  uint8: 'Byte',
  int16: '2 Bytes',
  int32: '4 Bytes',
  int64: '8 Bytes',
  float32: 'Float',
  float64: 'Double',
  fixed: 'Fixed (8 Bytes)',
  int8: 'Byte (signed)',
  uint16: '2 Bytes (unsigned)',
  uint32: '4 Bytes (unsigned)',
  uint64: '8 Bytes (unsigned)',
  bytes: 'Array of byte',
  utf8: 'String',
  utf16: 'String (UTF-16)',
  all: 'All',
}
export const MAIN_TYPES: ValueType[] = ['uint8', 'int16', 'int32', 'int64', 'float32', 'float64', 'all']
export const VARIANT_TYPES: ValueType[] = ['int8', 'uint16', 'uint32', 'uint64', 'fixed']
export const TEXT_TYPES: ValueType[] = ['bytes', 'utf8', 'utf16']

export interface TypeOption {
  value: ValueType
  label: string
}
export interface TypeGroup {
  label: string
  items: TypeOption[]
}

/** Type select options: common types and variants, plus "All" and byte arrays and text when asked. */
export function typeOptions(o: { all?: boolean; text?: boolean; grouped: true }): TypeGroup[]
export function typeOptions(o?: { all?: boolean; text?: boolean; grouped?: false }): TypeOption[]
export function typeOptions({ all = false, text = false, grouped = false } = {}): TypeGroup[] | TypeOption[] {
  const opts = (ts: ValueType[]) => ts.map((t) => ({ value: t, label: TYPE_LABELS[t] }))
  const groups = [
    { label: 'Common', items: opts(MAIN_TYPES.filter((t) => all || t !== 'all')) },
    { label: 'Other types', items: opts(VARIANT_TYPES) },
    ...(text ? [{ label: 'Byte arrays and text', items: opts(TEXT_TYPES) }] : []),
  ]
  return grouped ? groups : groups.flatMap((g) => g.items)
}

export const RELATIVE_OPS: Op[] = ['changed', 'unchanged', 'increased', 'decreased', 'increased_by', 'decreased_by']
export const isRelative = (op: Op) => RELATIVE_OPS.includes(op)

/** Cheat Engine's notation for a pointer path: `[[base]+0x18]+0x20`. */
export function pointerExpr(base: string, offsets: string[]): string {
  const add = (o: string) => (o.startsWith('-') ? o : `+${o}`)
  return offsets.reduce((e, o) => `[${e}]${add(o)}`, base)
}

/** A path's steps (`.field`, `[i]`) after its root, split outside brackets. */
const pathSteps = (p: string) => p.match(/\.[^.[]+|\[[^\]]*\]/g) ?? []

/**
 * A location short enough for a table cell: a chain of 3 or more offsets as its base and the
 * count, a long named path as its last two steps. The full form (`pointerExpr`) goes in the
 * tooltip.
 */
export function shortExpr(base: string, offsets: string[], max = 32): string {
  const chain = offsets.length >= 3
  const full = chain ? `${base} › ${offsets.length} offsets` : pointerExpr(base, offsets)
  if (full.length <= max) return full
  // A named path keeps its last two steps, also as a chain's base.
  const root = /^(\$[A-Za-z_]\w*|[^:]*::[^.[]+)/.exec(base)?.[0]
  const steps = root ? pathSteps(base.slice(root.length)) : []
  const short = steps.length > 2 ? `…${steps.slice(-2).join('').replace(/^\./, '')}` : base
  return chain ? `${short} › ${offsets.length} offsets` : pointerExpr(short, offsets)
}

export const toHex = (a: bigint) => '0x' + a.toString(16)

/** A hex number with or without 0x; null when it is not one. */
export function parseHex(s: string): bigint | null {
  const t = s.trim()
  return /^(0x)?[0-9a-f]+$/i.test(t) ? BigInt('0x' + t.replace(/^0x/i, '')) : null
}

/** Address input as sent to the API: hex, with 0x added when missing; empty stays empty. */
export const hexInput = (v: string) => (v.trim() ? wireValue(v, 'uint64', true) : '')

// User-space addresses on x86-64 Linux; small numbers and kernel halves are not pointers.
export const isUserPointer = (v: bigint) => v >= 0x10000n && v < 0x8000_0000_0000n

export const percent = (p: number) => Math.round(p * 100)

// The daemon reports whole milliseconds, so 0 means it took less than one.
export const formatDuration = (ms: number) =>
  ms < 1 ? 'under 1 ms' : ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(2)} s`

/** Shortest text that reads back as the same float32. */
function f32(x: number): string {
  if (!Number.isFinite(x)) return String(x)
  for (let p = 1; p <= 9; p++) {
    const t = x.toPrecision(p)
    if (Math.fround(Number(t)) === x) return String(Number(t))
  }
  return String(x)
}

/** `n` bytes from index `i`; null when any of them is unreadable (null) or missing. */
function view(bytes: (number | null)[], i: number, n: number): DataView | null {
  const out = new Uint8Array(n)
  for (let k = 0; k < n; k++) {
    const b = bytes[i + k]
    if (b === null || b === undefined) return null
    out[k] = b
  }
  return new DataView(out.buffer)
}

/** The bytes from index `i` read as `t`, little-endian; null when any of them is unreadable. */
export function decodeLE(bytes: (number | null)[], i: number, t: ValueType): string | null {
  const size = TYPE_SIZE[t]
  const d = size ? view(bytes, i, size) : null
  if (!d) return null
  switch (t) {
    case 'int8': return String(d.getInt8(0))
    case 'uint8': return String(d.getUint8(0))
    case 'int16': return String(d.getInt16(0, true))
    case 'uint16': return String(d.getUint16(0, true))
    case 'int32': return String(d.getInt32(0, true))
    case 'uint32': return String(d.getUint32(0, true))
    case 'int64': return String(d.getBigInt64(0, true))
    case 'uint64': return String(d.getBigUint64(0, true))
    case 'float32': return f32(d.getFloat32(0, true))
    case 'float64': return String(d.getFloat64(0, true))
    case 'fixed': return fixedText(d.getBigInt64(0, true))
    default: return null
  }
}

/** A Q48.16 raw value as the daemon writes it: the shortest decimal that reads back to it. */
export function fixedText(raw: bigint): string {
  const a = raw < 0n ? -raw : raw
  for (let d = 0n; d <= 16n; d++) {
    const scale = 10n ** d
    const n = (a * scale + 32768n) >> 16n
    if (((n << 16n) + scale / 2n) / scale !== a) continue
    const s = d === 0n ? `${n}` : `${n / scale}.${(n % scale).toString().padStart(Number(d), '0')}`
    return raw < 0n ? `-${s}` : s
  }
  return String(raw)
}

/** A pointer of `size` bytes (4 or 8) at index `i`; null when unreadable. */
export function readPointer(bytes: (number | null)[], i: number, size: number): bigint | null {
  const d = view(bytes, i, size)
  if (!d) return null
  return size === 4 ? BigInt(d.getUint32(0, true)) : d.getBigUint64(0, true)
}

/**
 * A daemon message as a sentence ("a value is required" -> "A value is required."). One that
 * starts with a quoted value or a name keeps it as it is.
 */
export function sentence(msg: string): string {
  const m = msg.trim()
  if (!m) return m
  const s = /^[a-z]/.test(m) ? m[0].toUpperCase() + m.slice(1) : m
  return /[.!?…)]$/.test(s) ? s : s + '.'
}

// The daemon names integer types as Rust does: i8, u8, ... u64.
const RUST_INT = /\b([iu])(8|16|32|64)\b/

/**
 * A scan request's error with the way out, for the mistakes the form can explain: a missing
 * value, a decimal or a too-large number for an integer type, letters in a number. Anything
 * else comes back as a plain sentence.
 */
export function explainScanError(msg: string, hex: boolean, locked = false): string {
  const m = sentence(msg)
  if (/^a value is required/i.test(m)) return 'Type a value to search for.'
  if (/^a second value is required/i.test(m)) return 'Type both ends of the range: From and To.'
  const range = /^(-?\d+) is out of range for \w+ \((-?\d+)\.\.=(-?\d+)\)/.exec(m)
  const rust = RUST_INT.exec(m)
  if (range && rust) {
    const t = `${rust[1] === 'u' ? 'uint' : 'int'}${rust[2]}` as ValueType
    const [, v, min, max] = range
    const wider = rust[2] === '64' ? '' : locked ? ' Reset to pick a larger type.' : ' Pick a larger type for bigger numbers.'
    return `${v} does not fit in ${TYPE_LABELS[t]}, which holds ${min} to ${max}.${wider}`
  }
  const notInt = /^"(.*)" is not an integer/.exec(m)
  if (notInt) {
    const v = notInt[1]
    if (hex) return `${v} is not a hex number. Hex is on: type hex digits only (0-9, A-F), or turn Hex off.`
    if (/^[-+]?(\d+[.,]\d*|[.,]\d+|\d+(?=e))(e[-+]?\d+)?$/i.test(v))
      return locked
        ? `${v} is not a whole number. The type is fixed now: Reset, then pick Float or Double to search for decimals.`
        : `${v} is not a whole number. Pick Float or Double to search for decimals.`
    return `${v} is not a whole number. Type digits, or 0x and hex digits.`
  }
  if (/^".*" is not a number/.test(m)) return `${m} Type a number such as 1.5 or -20.`
  return m
}
