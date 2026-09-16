// Typed client for the dowserd HTTP API. Addresses are "0x..." strings, values are strings.
import { sentence } from './format'

export type ValueType =
  | 'int8' | 'uint8' | 'int16' | 'uint16' | 'int32' | 'uint32' | 'int64' | 'uint64' | 'float32' | 'float64'
  | 'fixed' | 'bytes' | 'utf8' | 'utf16' | 'all'

export type Op =
  | 'eq' | 'ne' | 'gt' | 'lt' | 'range' | 'any'
  | 'changed' | 'unchanged' | 'increased' | 'decreased' | 'increased_by' | 'decreased_by'

export interface ProcessInfo {
  pid: number
  name: string
  alive?: boolean
}

/** Optional daemon features, as `GET /api/status` lists the enabled ones. */
export type Feature = 'memory' | 'pointers' | 'files' | 'trace' | 'catchers' | 'unity' | 'quantum'
export const FEATURES: Feature[] = ['memory', 'pointers', 'files', 'trace', 'catchers', 'unity', 'quantum']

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
  job: 'scan' | 'pointers' | 'trace' | 'preset' | null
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

/** What importing or exporting a Cheat Engine table did. */
export interface CtReport {
  imported?: number
  exported?: number
  /** Auto Assembler scripts kept as text (never run) or written back. */
  scripts: number
  skipped: { name: string; reason: string }[]
  /** Entries whose base is a symbol from a table's script, not a module: they never resolve. */
  unresolved: string[]
  notes: string[]
}

/** An Auto Assembler script from an imported table: text only, never run. */
export interface CtScript {
  name: string
  script: string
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

/** A structure dissector field's type: a value type (not `all`) or a pointer. */
export type FieldType = Exclude<ValueType, 'all'> | 'pointer'

/** A field of a user structure. */
export interface StructField {
  offset: string
  name?: string
  type: FieldType
  /** Bytes and strings: their size. */
  length?: number
  /** The structure a pointer leads to. */
  struct?: string
}

export interface StructDef {
  name: string
  fields: StructField[]
}

/** Where a pointer field leads. */
export interface PointerTarget {
  address: string
  kind: 'code' | 'data'
  static?: string
  /** The IL2CPP class of the object there. */
  object?: string
  /** The IL2CPP class it is. */
  class?: string
  /** A System.String's text. */
  string?: string
}

export interface DissectField {
  offset: string
  size: number
  type: FieldType
  name?: string
  /** Fixed by the structure, not guessed. */
  defined: boolean
  struct?: string
  /** The bytes differ between the addresses compared. */
  differs: boolean
  /** Other readings of the first address's bytes. */
  candidates: { type: FieldType; text: string }[]
  /** One per address; text null where unreadable. */
  cells: { text: string | null; target?: PointerTarget }[]
}

export interface Dissection {
  pointerSize: number
  length: number
  columns: { address: string | null; error?: string }[]
  fields: DissectField[]
}

/** One instruction of the memory viewer's disassembly. */
export interface CodeRow {
  address: string
  /** `module+offset` inside a module's image. */
  static?: string
  /** Hex, space-separated; "??" for bytes that could not be read. */
  bytes: string
  /** Intel syntax; "??" for unreadable bytes, "(bad)" for a byte that starts no instruction. */
  text: string
  len: number
  /** Where a branch or call goes (also through a fixed pointer slot). */
  target?: string
  targetStatic?: string
  /** A memory operand's fixed address (RIP-relative or absolute), and its size in bytes. */
  operand?: string
  operandStatic?: string
  operandSize?: number
  /** The register a catcher here most likely keeps: the memory operand's base, else a register operand. */
  register?: string
}

export interface Disassembly {
  /** The first row's address. */
  address: string
  /** The address right after the last row. */
  next: string
  items: CodeRow[]
}

/** A named set of Unity browser writes, applied together (a loadout, say). */
export interface Preset {
  name: string
  edits: PresetEdit[]
  /** The `{name}` placeholders its edits use, in first-use order (from the daemon). */
  inputs?: string[]
}
export interface PresetEdit {
  path: string
  value: string
}
/** What applying a preset did, edit by edit. */
export interface PresetRun {
  name: string
  running: boolean
  /** Stopped before every edit was done; those done stay written. */
  stopped: boolean
  total: number
  items: { path: string; changed?: number; previous?: string; error?: string }[]
}

export interface VarItem {
  name: string
  base: string
  offsets: string[]
  /** Where it points now; null when it does not resolve. */
  address: string | null
  /** A pointer catcher: the register caught when the code at `code` runs. */
  catch?: { code: string; register: string; when?: CatchWhen; installed: boolean; hook?: HookCode }
}

/** A catcher's condition: `what` (a register, or `[rsp+0x28]`) holds `value` (a number or module+offset). */
export interface CatchWhen {
  what: string
  value: string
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

/** A Unity IL2CPP game: its metadata version and how many classes it has set up. */
export interface UnityInfo {
  version: number
  classes: number
  loaded: number
  /** `windows`: GameAssembly.dll under Proton; `linux`: GameAssembly.so, a native build. */
  platform: 'windows' | 'linux'
  /** The register holding a method's first argument (`this`) as it starts: rcx or rdi. */
  firstArg: string
}

export interface UnityClassItem {
  index: number
  namespace: string
  name: string
  /** The Il2CppClass; null while the game has not used the class. */
  address: string | null
}

export interface UnityField {
  name: string
  type: string
  /** dowser's type for an address list entry, when the field maps onto one. */
  valueType: ValueType | null
  /** Hex: from the object's start, or within the static storage. */
  offset: string
  static: boolean
  /** A const: no storage. */
  literal: boolean
  /** A static field's address. */
  address: string | null
}

export interface UnityMethod {
  name: string
  address: string | null
  /** `module+offset` of the code. */
  code: string | null
  static: boolean
  returns: string
  params: number
}

export interface UnityClass {
  index: number
  namespace: string
  name: string
  address: string
  parent: UnityClassItem | null
  staticFields: string | null
  fields: UnityField[]
  methods: UnityMethod[]
}

/** One number of a dictionary's key or value; `choices` names an enum's values. */
export interface DictPart {
  name: string
  type: ValueType
  choices: { name: string; value: string }[]
}

/** A key or value type; no parts when it is not made of numbers (shown only). */
export interface DictShape {
  name: string
  parts: DictPart[]
}

export interface DictEntry {
  index: number
  /** Each part as a number. */
  key: string[]
  text: string
  /** The asset a key that is an asset id names (its title, else its name). */
  asset?: string
  value: string | null
  valueText: string
  /** From the dictionary's field to this entry's value, for an address list entry. */
  offsets: string[]
}

export interface DictView {
  address: string
  name: string
  count: number
  capacity: number
  /** Removed entries still in it; adding and removing need 0. */
  free: number
  key: DictShape
  value: DictShape
  /** Entries matching the filter. */
  total: number
  /** One page of them. */
  entries: DictEntry[]
  /** The key enum's names no entry has (other key parts 0), matching the filter. */
  missing: { name: string; value: string }[]
}

export type DictAction = 'set' | 'add' | 'remove'

/** A field of the object or struct a named path leads to. */
export interface BrowseField {
  /** As a path step takes it. */
  name: string
  type: string
  valueType: ValueType | null
  offset: string
  address: string
  value: string | null
  /** An enum's named values. */
  choices: DictChoice[]
  /** A reference: the class of what it points at, or "null". */
  points: string | null
  /** A reference to a game asset, named by an asset engine (Photon Quantum). */
  asset: AssetRef | null
  /** An engine's fixed-point number: `value` is the decimal; writes go to `steps`, the value times 2^bits. */
  fixed: { steps: string; bits: number } | null
  /** An engine's boolean (a struct around an integer): `value` is false or true; writes go to `steps`, 0 or 1. */
  boolean: string | null
  /** Holds an object or a struct, so the path can go on into it. */
  open: boolean
}

export interface DictChoice {
  name: string
  value: string
}

export interface AssetRef {
  /** The asset class the field takes; empty for any. */
  kind: string
  /** The path steps from the field to the number holding the id. */
  steps: string
  id: string | null
  name: string | null
  /** Its name in the game's own text (Unity's Localization package), when found. */
  title?: string | null
  /** The asset's class, when loaded: a field taking any asset offers this kind first. */
  class?: string | null
}

export interface GameAsset {
  id: string
  name: string
  path: string
  class: string
  /** Name and description in the game's own text, when found. */
  title?: string
  text?: string
}

export interface BrowseElement {
  index: number
  address: string
  text: string
  open: boolean
}

/** What a named path (`Class::field.field[0]`) leads to. */
export interface BrowseView {
  path: string
  address: string
  type: string
  valueType: ValueType | null
  kind: 'value' | 'null' | 'object' | 'struct' | 'array' | 'list' | 'dictionary'
  value: string | null
  choices: DictChoice[]
  object: string | null
  class: string | null
  fields: BrowseField[]
  length: number | null
  /** A list's room before the game would have to grow it. */
  capacity: number | null
  elements: BrowseElement[]
  /** The asset engine that names this game's assets, when one recognised it. */
  engine: string | null
}

export type ListAction = 'add' | 'remove' | 'move'

/** Something holding a pointer to an object: a static field, an object's field, an array element. */
export interface UnityOwner {
  kind: 'static' | 'field' | 'element'
  class: string
  object: string | null
  /** The path step from the holder to the object. */
  step: string
  /** A static field's path (`Class::field`). */
  path: string | null
}

/** An object found by `GET /api/unity/instances`. */
export interface UnityInstance {
  address: string
  /** Its own class (`Namespace.Name`): the one asked for or one deriving from it. */
  class: string
  /** The engine asset whose object this is. */
  asset: { id: string; name: string; title: string | null } | null
  /** Each asked field it has, as the browser shows it. */
  values: Record<string, string>
}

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
  /** `at`: where the return address sat on the stack (`[rsp+0x28]`), for a catcher's condition. */
  stacks: { count: number; frames: { address: string; static?: string; at: string }[] }[]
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

export type SavedKind = 'watch' | 'pointers' | 'scans'

/** Saves a saved list from the Deck to the browser's downloads. */
async function downloadSaved(kind: SavedKind, name: string) {
  const res = await send('GET', `/api/files/${kind}/${encodeURIComponent(name)}/content`, undefined, undefined, 0)
  const file = /filename="([^"]+)"/.exec(res.headers.get('Content-Disposition') ?? '')?.[1] ?? name
  saveBlob(await res.blob(), file)
}

/** Puts `blob` in the browser's downloads as `file`. */
export function saveBlob(blob: Blob, file: string) {
  const url = URL.createObjectURL(blob)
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
  /** `count` instructions at `address`, the first up to `before` of them the ones leading to it. */
  /** The memory at each address as fields, guessed around structure `struct`; `offsets` are pointers followed first. */
  dissect: (addresses: string[], o: { length?: number; struct?: string | null; offsets?: string[] }) =>
    request<Dissection>('POST', '/api/memory/struct', {
      addresses,
      length: o.length,
      struct: o.struct ?? undefined,
      offsets: o.offsets ?? [],
    }),
  structs: () => request<StructDef[]>('GET', '/api/structs'),
  setStruct: (name: string, fields: StructField[]) =>
    request<void>('PUT', `/api/structs/${encodeURIComponent(name)}`, { fields }),
  deleteStruct: (name: string) => request<void>('DELETE', `/api/structs/${encodeURIComponent(name)}`),
  disasm: (address: string, count: number, before = 0) =>
    request<Disassembly>(
      'GET',
      `/api/memory/disasm?address=${encodeURIComponent(address)}&count=${count}&before=${before}`,
    ),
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
  // Saved results can be gigabytes: no time limit.
  saveScanFile: (tab: number | undefined, name: string) =>
    request<void>('POST', `/api/files/scans${t(tab)}`, { name }, 0),
  loadScanFile: (tab: number | undefined, name: string) =>
    request<{ kept: number; dropped: number }>('POST', `/api/files/scans/load${t(tab)}`, { name }, 0),
  saveWatch: (name: string) => request<void>('POST', '/api/files/watch', { name }),
  loadWatch: (name: string) => request<{ loaded: number }>('POST', '/api/files/watch/load', { name }),
  files: (kind: SavedKind) => request<SavedFile[]>('GET', `/api/files/${kind}`),
  deleteFile: (kind: SavedKind, name: string) =>
    request<void>('DELETE', `/api/files/${kind}/${encodeURIComponent(name)}`),
  downloadSaved,
  importCt: (file: Blob, append: boolean) =>
    send('POST', `/api/ct/import?mode=${append ? 'append' : 'replace'}`, file, 'application/xml', 0).then(
      (r) => r.json() as Promise<CtReport>,
    ),
  exportCt: () => request<{ name: string; content: string; report: CtReport }>('GET', '/api/ct/export'),
  ctScripts: () => request<CtScript[]>('GET', '/api/ct/scripts'),
  clearCtScripts: () => request<void>('DELETE', '/api/ct/scripts'),
  uploadSaved: (kind: SavedKind, name: string, file: Blob) =>
    send('PUT', `/api/files/${kind}/${encodeURIComponent(name)}/content`, file, 'application/octet-stream', 0),
  unity: () => request<UnityInfo>('GET', '/api/unity'),
  unityClasses: (q: string, all: boolean, offset: number, limit: number) =>
    request<{ total: number; items: UnityClassItem[] }>(
      'GET',
      `/api/unity/classes?q=${encodeURIComponent(q)}&all=${all}&offset=${offset}&limit=${limit}`,
    ),
  unityClass: (index: number) => request<UnityClass>('GET', `/api/unity/classes/${index}`),
  unityDict: (at: string, offset: number, limit: number, q: string) =>
    request<DictView>('GET', `/api/unity/dict?at=${encodeURIComponent(at)}&offset=${offset}&limit=${limit}&q=${encodeURIComponent(q)}`),
  editUnityDict: (at: string, action: DictAction, key: string[], value: string | null, copies: boolean) =>
    request<{ changed: number }>('POST', '/api/unity/dict', { at, action, key, value, copies }),
  unityBrowse: (path: string) => request<BrowseView>('GET', `/api/unity/browse?path=${encodeURIComponent(path)}`),
  /** `previous`: what the value replaced, as typed, for Undo. */
  setUnityPath: (path: string, value: string, copies: boolean) =>
    request<{ changed: number; previous?: string }>('POST', '/api/unity/browse', { path, value, copies }),
  editUnityList: (path: string, action: ListAction, index: number, to: number, copies: boolean) =>
    request<{ changed: number }>('POST', '/api/unity/list', { path, action, index, to, copies }),
  unityCopies: (path: string) =>
    request<{ count: number }>('GET', `/api/unity/copies?path=${encodeURIComponent(path)}`),
  unityAssetKinds: () =>
    request<{ engine: string; total: number; labeled: boolean; kinds: { name: string; count: number }[] }>(
      'GET',
      '/api/unity/assets/kinds',
    ),
  unityAssets: (kind: string, q: string, limit = 200) =>
    request<{ engine: string; total: number; items: GameAsset[] }>(
      'GET',
      `/api/unity/assets?kind=${encodeURIComponent(kind)}&q=${encodeURIComponent(q)}&limit=${limit}`,
    ),
  presets: () => request<Preset[]>('GET', '/api/unity/presets'),
  setPreset: (name: string, edits: PresetEdit[]) =>
    request<void>('PUT', `/api/unity/presets/${encodeURIComponent(name)}`, { edits }),
  deletePreset: (name: string) => request<void>('DELETE', `/api/unity/presets/${encodeURIComponent(name)}`),
  /** Starts applying a preset as a background job (status `job: "preset"`). */
  applyPreset: (name: string, copies: boolean, inputs: Record<string, string> = {}) =>
    request<void>('POST', `/api/unity/presets/${encodeURIComponent(name)}/apply`, { copies, inputs }),
  /** The last apply of preset `name`, so far; null when the last one was another preset. */
  presetRun: (name: string) =>
    request<PresetRun | null>('GET', `/api/unity/presets/${encodeURIComponent(name)}/apply`),
  unityInstances: (index: number, fields: string[], sub: boolean) =>
    request<{ total: number; items: UnityInstance[]; columns: string[] }>(
      'GET',
      `/api/unity/instances?class=${index}&fields=${encodeURIComponent(fields.join(','))}&sub=${sub}`,
    ),
  unityOwners: (address: string) =>
    request<UnityOwner[]>('GET', `/api/unity/owners?address=${encodeURIComponent(address)}`),
  startTrace: (address: string, size: number, kind: TraceKind, seconds: number) =>
    request<void>('POST', '/api/trace', { address, size, kind, seconds }),
  trace: () => request<TraceView | null>('GET', '/api/trace'),
  clearTrace: () => request<void>('DELETE', '/api/trace'),
  vars: () => request<VarItem[]>('GET', '/api/vars'),
  setVar: (name: string, base: string, offsets: string[]) =>
    request<void>('PUT', `/api/vars/${encodeURIComponent(name)}`, { base, offsets }),
  setCatch: (name: string, code: string, register: string, when?: CatchWhen | null) =>
    request<void>('PUT', `/api/vars/${encodeURIComponent(name)}`, {
      catch: when ? { code, register, when } : { code, register },
    }),
  installCatch: (name: string) => request<void>('POST', `/api/vars/${encodeURIComponent(name)}/install`),
  uninstallCatch: (name: string) => request<void>('POST', `/api/vars/${encodeURIComponent(name)}/uninstall`),
  deleteVar: (name: string) => request<void>('DELETE', `/api/vars/${encodeURIComponent(name)}`),
  removeWatch: (id: number) => request<void>('DELETE', `/api/watch/${id}`),
}
