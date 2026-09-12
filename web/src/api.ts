// Typed client for the dowserd HTTP API. Addresses are "0x..." strings, values are strings.

export type ValueType =
  | 'int8' | 'uint8' | 'int16' | 'uint16' | 'int32' | 'uint32' | 'int64' | 'uint64' | 'float32' | 'float64'
  | 'bytes' | 'utf8' | 'utf16' | 'all'

export const VALUE_TYPES: ValueType[] = [
  'int8', 'uint8', 'int16', 'uint16', 'int32', 'uint32', 'int64', 'uint64', 'float32', 'float64',
  'bytes', 'utf8', 'utf16',
]

export type Op =
  | 'eq' | 'ne' | 'gt' | 'lt' | 'range' | 'any'
  | 'changed' | 'unchanged' | 'increased' | 'decreased' | 'increased_by' | 'decreased_by'

export interface ProcessInfo {
  pid: number
  name: string
  alive?: boolean
}

export interface Status {
  process: ProcessInfo | null
  paused: boolean
  tab: number
  tabs: TabInfo[]
  scanning: boolean
  scanningTab: number | null
  progress: number
  count: number
  type: ValueType | null
  aligned: boolean
  scans: number
  canUndo: boolean
  canCompareFirst: boolean
  saved: string[]
  error: string
  durationMs: number
}

export interface TabInfo {
  id: number
  type: ValueType | null
  count: number
}

export interface Proc {
  pid: number
  name: string
  cmdline: string
}

export interface ResultItem {
  address: string
  type: ValueType
  value: string | null
  previous: string | null
}

export interface Results {
  total: number
  items: ResultItem[]
}

export interface WatchItem {
  id: number
  address: string
  type: ValueType
  length: number
  label: string
  frozen: boolean
  value: string | null
}

export type Tri = 'yes' | 'no' | 'any'
export type Rounding = 'rounded' | 'extreme' | 'truncated'

export interface Regions {
  writable: Tri
  executable: Tri
  copyOnWrite: Tri
}

export interface Module {
  name: string
  path: string
  start: string
  end: string
}

export interface ScanRequest {
  type: ValueType
  op: Op
  value: string
  value2: string
  aligned: boolean
  not?: boolean
  start?: string
  end?: string
  compareFirst?: boolean
  compareTo?: string
  caseSensitive?: boolean
  regions?: Regions
  rounding?: Rounding
  alignment?: string
  lastDigits?: string
  pause: boolean
}

export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
  ) {
    super(message)
  }
}

let base = ''
let password = ''
let onUnauthorized: (() => void) | null = null

export function configure(host: string, port: number, pass: string) {
  const h = host.includes(':') && !host.startsWith('[') ? `[${host}]` : host
  // Same-origin when the daemon serves this page; otherwise a cross-origin call (CORS is allowed).
  base = `${h}:${port}` === location.host ? '' : `http://${h}:${port}`
  password = pass
}

export function clearCredentials() {
  password = ''
}

export function setUnauthorizedHandler(fn: (() => void) | null) {
  onUnauthorized = fn
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { Authorization: `Bearer ${password}` }
  if (body !== undefined) headers['Content-Type'] = 'application/json'
  let res: Response
  try {
    res = await fetch(base + path, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    })
  } catch {
    throw new ApiError('Cannot reach the Deck. Check the address, port and that dowserd is running.', 0)
  }
  if (!res.ok) {
    let msg = res.statusText || `HTTP ${res.status}`
    try {
      msg = (await res.json()).error ?? msg
    } catch {
      // non-JSON error body
    }
    if (res.status === 401) onUnauthorized?.()
    throw new ApiError(msg, res.status)
  }
  const text = res.status === 204 ? '' : await res.text()
  return (text ? JSON.parse(text) : undefined) as T
}

// Per-search routes take the tab; without one the daemon uses the first tab.
const t = (tab?: number, sep = '?') => (tab === undefined ? '' : `${sep}tab=${tab}`)

export const api = {
  status: (tab?: number) => request<Status>('GET', `/api/status${t(tab)}`),
  processes: () => request<Proc[]>('GET', '/api/processes'),
  modules: () => request<Module[]>('GET', '/api/modules'),
  attach: (pid: number) => request<ProcessInfo>('POST', '/api/attach', { pid }),
  scan: (tab: number | undefined, req: ScanRequest) => request<void>('POST', `/api/scan${t(tab)}`, req),
  stop: () => request<void>('POST', '/api/stop'),
  reset: (tab?: number) => request<void>('POST', `/api/reset${t(tab)}`),
  undo: (tab?: number) => request<void>('POST', `/api/undo${t(tab)}`),
  addTab: () => request<{ id: number }>('POST', '/api/tabs'),
  closeTab: (id: number) => request<void>('DELETE', `/api/tabs/${id}`),
  detach: () => request<void>('POST', '/api/detach'),
  pause: (paused: boolean) => request<void>('POST', '/api/pause', { paused }),
  saveScan: (tab: number | undefined, name: string) => request<void>('POST', `/api/saved${t(tab)}`, { name }),
  deleteSaved: (tab: number | undefined, name: string) =>
    request<void>('DELETE', `/api/saved/${encodeURIComponent(name)}${t(tab)}`),
  results: (tab: number | undefined, offset: number, limit: number) =>
    request<Results>('GET', `/api/results?offset=${offset}&limit=${limit}${t(tab, '&')}`),
  write: (address: string, type: ValueType, value: string) =>
    request<void>('POST', '/api/write', { address, type, value }),
  watch: () => request<WatchItem[]>('GET', '/api/watch'),
  addWatch: (address: string, type: ValueType, label: string) =>
    request<WatchItem>('POST', '/api/watch', { address, type, label }),
  patchWatch: (id: number, patch: { value?: string; frozen?: boolean; label?: string }) =>
    request<WatchItem>('PATCH', `/api/watch/${id}`, patch),
  removeWatch: (id: number) => request<void>('DELETE', `/api/watch/${id}`),
}
