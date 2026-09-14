// Typed client for the dowserd HTTP API. Addresses are "0x..." strings, values are strings.
import { sentence } from './format'

export type ValueType =
  | 'int8' | 'uint8' | 'int16' | 'uint16' | 'int32' | 'uint32' | 'int64' | 'uint64' | 'float32' | 'float64'
  | 'bytes' | 'utf8' | 'utf16' | 'all'

export type Op =
  | 'eq' | 'ne' | 'gt' | 'lt' | 'range' | 'any'
  | 'changed' | 'unchanged' | 'increased' | 'decreased' | 'increased_by' | 'decreased_by'

export interface ProcessInfo {
  pid: number
  name: string
  alive?: boolean
}

/** Optional daemon features, as `GET /api/status` lists the enabled ones. */
export type Feature = 'memory' | 'pointers' | 'files' | 'trace' | 'catchers'
export const FEATURES: Feature[] = ['memory', 'pointers', 'files', 'trace', 'catchers']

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
  error: string | null
  durationMs: number
  /** The running job, if any; one runs at a time. */
  job: 'scan' | 'pointers' | 'trace' | null
  /** A running pointer scan's step: reading memory into the map, or walking paths. */
  phase: 'map' | 'paths' | 'rescan' | null
  /** The pointer tab the pointer job runs in; absent without the pointers feature. */
  pointerTab?: number | null
  /** Every pointer tab; absent without the pointers feature. */
  pointers?: PointerStatus[]
  /** Enabled features; an older daemon does not send it and has all of them. */
  features?: Feature[]
}

export interface PointerStatus {
  id: number
  /** The user's label; empty for the default. */
  name: string
  /** Where the paths lead; null before a scan, or for a loaded list without one. */
  address: string | null
  count: number
  rescans: number
  /** Pointers in the map the scan used. */
  entries: number
  truncated: boolean
  stopped: boolean
  error: string | null
  durationMs: number
  /** The saved list the paths came from or were last saved to. */
  file: string | null
}

export interface PointerTargets {
  total: number
  resolved: number
  unresolved: number
  /** Most paths first. */
  targets: { address: string; count: number }[]
}

export interface SavedFile {
  name: string
  size: number
  /** Seconds since 1970. */
  modified: number
}

export interface PointerOptions {
  maxDepth: number
  maxOffset: number
  maxResults: number
  module?: string
  negative: boolean
  aligned: boolean
}

export interface PathItem {
  base: string
  offsets: string[]
  address: string | null
  value: string | null
}

export interface TabInfo {
  id: number
  /** The user's label; empty for the default. */
  name: string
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
  /** module+offset when the address is in a module's image (same after a restart). */
  static?: string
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
  /** The resolved address; null while a module or pointer on the way is missing. */
  address: string | null
  /** "0x7f12..." or "Game.dll+0x1a2b"; offsets are followed as pointers, in order. */
  base: string
  offsets: string[]
  type: ValueType
  length: number
  label: string
  /** The group (folder) it is shown in; empty for none. */
  group: string
  frozen: boolean
  value: string | null
}

export interface NewWatch {
  base: string
  offsets?: string[]
  type: ValueType
  label: string
  length?: number
  group?: string
}

export interface WatchPatch {
  value?: string
  frozen?: boolean
  label?: string
  base?: string
  offsets?: string[]
  group?: string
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

export interface MemoryView {
  /** The first byte's address. */
  address: string
  /** Two hex digits per byte; "??" for a byte that could not be read. */
  data: string
  regions: { start: string; end: string; perms: string; path: string }[]
  pointerSize: number
}

export interface VarItem {
  name: string
  base: string
  offsets: string[]
  /** Where it points now; null when it does not resolve. */
  address: string | null
  /** A pointer catcher: the register caught when the code at `code` runs. */
  catch?: { code: string; register: string; installed: boolean; hook?: HookCode }
}

export interface CodeLine {
  address: string
  /** Hex, space-separated. */
  bytes: string
  /** Intel syntax. */
  text: string
}

/** What an installed catcher changed: the game's instructions, their replacement, the stub. */
export interface HookCode {
  /** Where the caught register is kept. */
  slot: string
  original: CodeLine[]
  patch: CodeLine[]
  stub: CodeLine[]
}

export type TraceKind = 'write' | 'access'

export interface Reg {
  name: string
  value: string
}

export interface TraceItem {
  /** The instruction's address (rip after it when it did not decode). */
  address: string
  static?: string
  count: number
  instruction: string | null
  bytes: string | null
  access: 'read' | 'write' | 'read-write' | null
  /** The memory operand's address, from the registers after the instruction. */
  effective: string | null
  first: Reg[]
  latest: Reg[]
  /** Call stacks at the hits: return addresses found on the stack, innermost first. */
  stacks: { count: number; frames: { address: string; static?: string }[] }[]
}

export interface TraceView {
  address: string
  size: number
  kind: TraceKind
  seconds: number
  running: boolean
  hits: number
  /** Stopped at the hit limit. */
  limited: boolean
  error: string | null
  items: TraceItem[]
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

/** The message to show for a failed call, as a sentence. */
export const errorText = (e: unknown) => sentence(e instanceof Error ? e.message : String(e))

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

/** How long a call may take before it counts as unanswered; a Deck that went to sleep never answers. */
const TIMEOUT_MS = 60_000
/** Status is polled; a short limit notices a lost Deck quickly. */
const STATUS_TIMEOUT_MS = 5_000

// Sends a request with the password; throws ApiError for transport and HTTP errors.
// `timeout` 0 waits as long as it takes (file transfers).
async function send(method: string, path: string, body?: BodyInit, type?: string, timeout = TIMEOUT_MS): Promise<Response> {
  const headers: Record<string, string> = { Authorization: `Bearer ${password}` }
  if (type) headers['Content-Type'] = type
  let res: Response
  try {
    res = await fetch(base + path, { method, headers, body, signal: timeout ? AbortSignal.timeout(timeout) : undefined })
  } catch (e) {
    if (e instanceof DOMException && e.name === 'TimeoutError') throw new ApiError('The Deck did not answer in time.', 0)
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
  return res
}

async function request<T>(method: string, path: string, body?: unknown, timeout?: number): Promise<T> {
  const res = await send(
    method,
    path,
    body === undefined ? undefined : JSON.stringify(body),
    body === undefined ? undefined : 'application/json',
    timeout,
  )
  const text = res.status === 204 ? '' : await res.text()
  return (text ? JSON.parse(text) : undefined) as T
}

export type SavedKind = 'watch' | 'pointers'

/** Saves a saved list from the Deck to the browser's downloads. */
async function downloadSaved(kind: SavedKind, name: string) {
  const res = await send('GET', `/api/files/${kind}/${encodeURIComponent(name)}/content`, undefined, undefined, 0)
  const file = /filename="([^"]+)"/.exec(res.headers.get('Content-Disposition') ?? '')?.[1] ?? name
  const url = URL.createObjectURL(await res.blob())
  const a = document.createElement('a')
  a.href = url
  a.download = file
  a.click()
  setTimeout(() => URL.revokeObjectURL(url), 10_000)
}

// Per-search routes take the tab; without one the daemon uses the first tab.
const t = (tab?: number, sep = '?') => (tab === undefined ? '' : `${sep}tab=${tab}`)

// Search tabs and pointer tabs share their routes' shape.
const tabRoutes = (base: string) => ({
  add: () => request<{ id: number }>('POST', base),
  close: (id: number) => request<void>('DELETE', `${base}/${id}`),
  rename: (id: number, name: string) => request<void>('PATCH', `${base}/${id}`, { name }),
})

export const api = {
  /** Whether the Deck wants a password; answers without one. */
  auth: () => request<{ password: boolean }>('GET', '/api/auth', undefined, STATUS_TIMEOUT_MS),
  status: (tab?: number) => request<Status>('GET', `/api/status${t(tab)}`, undefined, STATUS_TIMEOUT_MS),
  processes: () => request<Proc[]>('GET', '/api/processes'),
  modules: () => request<Module[]>('GET', '/api/modules'),
  attach: (pid: number) => request<ProcessInfo>('POST', '/api/attach', { pid }),
  scan: (tab: number | undefined, req: ScanRequest) => request<void>('POST', `/api/scan${t(tab)}`, req),
  stop: () => request<void>('POST', '/api/stop'),
  reset: (tab?: number) => request<void>('POST', `/api/reset${t(tab)}`),
  undo: (tab?: number) => request<void>('POST', `/api/undo${t(tab)}`),
  tabs: tabRoutes('/api/tabs'),
  detach: () => request<void>('POST', '/api/detach'),
  pause: (paused: boolean) => request<void>('POST', '/api/pause', { paused }),
  kill: () => request<void>('POST', '/api/kill'),
  saveScan: (tab: number | undefined, name: string) => request<void>('POST', `/api/saved${t(tab)}`, { name }),
  deleteSaved: (tab: number | undefined, name: string) =>
    request<void>('DELETE', `/api/saved/${encodeURIComponent(name)}${t(tab)}`),
  results: (tab: number | undefined, offset: number, limit: number) =>
    request<Results>('GET', `/api/results?offset=${offset}&limit=${limit}${t(tab, '&')}`),
  memory: (address: string, length: number) =>
    request<MemoryView>('GET', `/api/memory?address=${encodeURIComponent(address)}&length=${length}`),
  write: (address: string, type: ValueType, value: string) =>
    request<void>('POST', '/api/write', { address, type, value }),
  watch: () => request<WatchItem[]>('GET', '/api/watch'),
  addWatch: (w: NewWatch) =>
    request<{ id: number }>('POST', '/api/watch', w),
  patchWatch: (id: number, patch: WatchPatch) => request<void>('PATCH', `/api/watch/${id}`, patch),
  orderWatch: (ids: number[]) => request<void>('POST', '/api/watch/order', { ids }),
  pointerScan: (tab: number, address: string, o: PointerOptions) =>
    request<void>('POST', `/api/pointers?tab=${tab}`, { address, ...o }),
  pointers: (tab: number, offset: number, limit: number, type: ValueType) =>
    request<{ total: number; items: PathItem[] }>(
      'GET',
      `/api/pointers?tab=${tab}&offset=${offset}&limit=${limit}&type=${type}`,
    ),
  pointerTabs: tabRoutes('/api/pointer-tabs'),
  savePointers: (tab: number, name: string) => request<void>('POST', `/api/files/pointers?tab=${tab}`, { name }),
  loadPointers: (tab: number, name: string) => request<void>('POST', `/api/files/pointers/load?tab=${tab}`, { name }),
  pointerTargets: (tab: number, limit = 20) =>
    request<PointerTargets>('GET', `/api/pointers/targets?tab=${tab}&limit=${limit}`),
  comparePointers: (tab: number, name: string) =>
    request<{ kept: number }>('POST', `/api/pointers/compare?tab=${tab}`, { name }),
  rescanPointers: (tab: number, by: { address: string; seconds?: number } | { type: ValueType; value: string }) =>
    request<void>('POST', `/api/pointers/rescan?tab=${tab}`, by),
  clearPointers: (tab: number) => request<void>('DELETE', `/api/pointers?tab=${tab}`),
  saveWatch: (name: string) => request<void>('POST', '/api/files/watch', { name }),
  loadWatch: (name: string) => request<{ loaded: number }>('POST', '/api/files/watch/load', { name }),
  files: (kind: SavedKind) => request<SavedFile[]>('GET', `/api/files/${kind}`),
  deleteFile: (kind: SavedKind, name: string) =>
    request<void>('DELETE', `/api/files/${kind}/${encodeURIComponent(name)}`),
  downloadSaved,
  uploadSaved: (kind: SavedKind, name: string, file: Blob) =>
    send('PUT', `/api/files/${kind}/${encodeURIComponent(name)}/content`, file, 'application/octet-stream', 0),
  startTrace: (address: string, size: number, kind: TraceKind, seconds: number) =>
    request<void>('POST', '/api/trace', { address, size, kind, seconds }),
  trace: () => request<TraceView | null>('GET', '/api/trace'),
  clearTrace: () => request<void>('DELETE', '/api/trace'),
  vars: () => request<VarItem[]>('GET', '/api/vars'),
  setVar: (name: string, base: string, offsets: string[]) =>
    request<void>('PUT', `/api/vars/${encodeURIComponent(name)}`, { base, offsets }),
  setCatch: (name: string, code: string, register: string) =>
    request<void>('PUT', `/api/vars/${encodeURIComponent(name)}`, { catch: { code, register } }),
  installCatch: (name: string) => request<void>('POST', `/api/vars/${encodeURIComponent(name)}/install`),
  uninstallCatch: (name: string) => request<void>('POST', `/api/vars/${encodeURIComponent(name)}/uninstall`),
  deleteVar: (name: string) => request<void>('DELETE', `/api/vars/${encodeURIComponent(name)}`),
  removeWatch: (id: number) => request<void>('DELETE', `/api/watch/${id}`),
}
