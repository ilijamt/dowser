import type { Op, ValueType } from './api'

const BITS: Partial<Record<ValueType, number>> = {
  int8: 8, uint8: 8, int16: 16, uint16: 16, int32: 32, uint32: 32, int64: 64, uint64: 64,
}

export const isInt = (t: ValueType | null | undefined): boolean => !!t && t in BITS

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
  if (!hex || !type || !isInt(type)) return v
  try {
    let n = BigInt(v)
    if (n < 0n) n += 1n << BigInt(BITS[type]!)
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
export const VARIANT_TYPES: ValueType[] = ['int8', 'uint16', 'uint32', 'uint64']
export const TEXT_TYPES: ValueType[] = ['bytes', 'utf8', 'utf16']

export const RELATIVE_OPS: Op[] = ['changed', 'unchanged', 'increased', 'decreased', 'increased_by', 'decreased_by']
export const isRelative = (op: Op) => RELATIVE_OPS.includes(op)
export const isFloat = (t: ValueType | null | undefined) => t === 'float32' || t === 'float64'

/** Cheat Engine's notation for a pointer path: `[[base]+0x18]+0x20`. */
export function pointerExpr(base: string, offsets: string[]): string {
  const add = (o: string) => (o.startsWith('-') ? o : `+${o}`)
  return offsets.reduce((e, o) => `[${e}]${add(o)}`, base)
}
