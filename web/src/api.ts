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
export type Feature =
  | 'memory' | 'pointers' | 'files' | 'repo' | 'trace' | 'catchers' | 'scripts' | 'speedhack' | 'unrandomizer' | 'unity' | 'quantum'
  | 'mcp' | 'mcp-inject'
// What an older daemon without `features` offers; the MCP ones are opt-in, so not among them.
export const FEATURES: Feature[] = [
  'memory', 'pointers', 'files', 'repo', 'trace', 'catchers', 'scripts', 'speedhack', 'unrandomizer', 'unity', 'quantum',
]

export type JobKind = 'scan' | 'pointers' | 'trace' | 'preset'

/** The job that runs; one runs at a time. */
export interface Job {
  /** Numbers jobs, so Stop names the one it means. */
  id: number
  kind: JobKind
  /** The search tab (scan) or pointer tab (pointers) it works on. */
  tab?: number
  /** A pointer job's step: reading memory into the map, walking paths, or a rescan. */
  phase?: 'map' | 'paths' | 'rescan'
  /** A scan job that saves or loads a results file instead of scanning. */
  file?: 'save' | 'load'
  /** The preset being applied. */
  preset?: string
  /** 0 to 1. */
  progress: number
}

export interface Status {
  process: ProcessInfo | null
  paused: boolean
  job: Job | null
  /** Every search tab. */
  tabs: TabInfo[]
  /** Every pointer tab; absent without the pointers feature. */
  pointers?: PointerStatus[]
  /** The game's speed while the speedhack's hooks are in (speedhack feature). */
  speedhack?: { speed: number }
  /** Enabled features; an older daemon does not send it and has all of them. */
  features?: Feature[]
}

/** `GET /api/notes`: a game's notes and the version they were written for. */
export interface Notes {
  game: string
  text: string
  /** The running game's version. */
  fingerprint: string | null
  /** The version the notes were written for. */
  written: string | null
  /** Written for another version. */
  stale: boolean
  /** The platform tags that apply here (`linux`, `proton`). */
  platform: string[]
  /** The platform the notes were written on, as `linux proton`. */
  writtenOn: string | null
  /** Seconds since 1970; 0 without notes. */
  updated: number
}

/** A file of a game's pack, here and in the shared repository. */
export interface RepoFile {
  path: string
  local?: number
  remote?: number
  state: 'same' | 'differs' | 'local' | 'remote'
}

/** `GET /api/repos`: the shared repositories, the default first. */
export interface RepoInfo {
  repo: string
  url: string
  branch: string
  canUpload: boolean
}

/** `GET /api/repo`. */
export interface RepoStatus {
  repo: string
  url: string
  branch: string
  canUpload: boolean
  game: string
  commit: string
  files: RepoFile[]
  written?: string
  fingerprint?: string
  stale: boolean
}

export interface RepoTransfer {
  path: string
  result: 'downloaded' | 'same' | 'kept' | 'failed'
  error?: string
}

export interface RepoUploaded {
  url: string
  branch: string
  files: string[]
  skipped: { path: string; reason: string }[]
}

/** A time function of the game the speedhack hooks (or would). */
export interface SpeedHook {
  function: string
  module: string
  address: string
  static?: string
  clock: string
  /** Every `module!name` that leads to this code. */
  exports: string[]
  installed: boolean
  /** Calls since it was hooked. */
  calls: number
  /** Why it cannot be hooked. */
  error?: string
}

/** `GET /api/speedhack`. */
export interface SpeedView {
  speed: number
  installed: boolean
  /** Taking the hooks out now would turn a clock of the game back. */
  ahead: boolean
  hooks: SpeedHook[]
  /** Functions left alone because they call a hooked one. */
  covered: { function: string; module: string; via: string }[]
  /** `module!name` of time functions the game does not map. */
  missing: string[]
  /** Why this game cannot have the speedhack, if so. */
  unsupported: string | null
}

/** How a save or load of a tab's results file ended. */
export interface FileOutcome {
  op: 'save' | 'load'
  name: string
  error: string | null
  stopped: boolean
  durationMs: number
  /** After a load: results kept, and those dropped as no longer in the game's memory. */
  kept: number
  dropped: number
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

/** A page of a list: `items` from place `offset` of `total`, as every paged route answers. */
export interface Page<T> {
  total: number
  offset: number
  items: T[]
}

/** Where a tab's paths lead: the addresses (most paths first), and the paths counted. */
export interface PointerTargets extends Page<{ address: string; count: number }> {
  paths: number
  resolved: number
  unresolved: number
}

/** What importing or exporting a Cheat Engine table did. */
export interface CtReport {
  imported?: number
  exported?: number
  /** Auto Assembler scripts imported (never enabled on import) or written back. */
  scripts: number
  skipped: { name: string; reason: string }[]
  /** Entries whose base is a symbol no script of the list registers: they never resolve. */
  unresolved: string[]
  /** Entries on a symbol a script registers: they resolve while that script is enabled. */
  symbols: { entry: string; symbol: string; script: string }[]
  /** Scripts whose description was not a valid script name. */
  renamed: { from: string; to: string }[]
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

/** A search tab: its results and how its last scan ended. */
export interface TabInfo {
  id: number
  /** The user's label; empty for the default. */
  name: string
  type: ValueType | null
  count: number
  aligned: boolean
  scans: number
  canUndo: boolean
  canCompareFirst: boolean
  /** Names of the saved scans. */
  saved: string[]
  error: string | null
  /** The last scan was stopped (Stop or Esc). */
  stopped: boolean
  durationMs: number
  /** The last save or load of a results file, until the tab's next scan. */
  file: FileOutcome | null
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
  previous: string
}

export type Results = Page<ResultItem>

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
export interface VarItem {
  name: string
  base: string
  offsets: string[]
  /** Where it points now; null when it does not resolve. */
  address: string | null
  /** A pointer catcher: the register caught when the code at `code` runs. */
  catch?: { code: string; register: string; when?: CatchWhen; installed: boolean }
}

/** A catcher's condition: `what` (a register, or `[rsp+0x28]`) holds `value` (a number or module+offset). */
export interface CatchWhen {
  what: string
  value: string
}

/** What an installed catcher changed: the game's instructions, their replacement, the stub. */
export interface HookCode {
  /** Where the caught register is kept. */
  slot: string
  original: CodeRow[]
  patch: CodeRow[]
  stub: CodeRow[]
}

/** How the unrandomizer picks its value: a position in each call's range, or counting up. */
export type UnrandomMode = 'fraction' | 'count'

/** A random number function the unrandomizer can hook (`unrandomizer` feature). */
export interface UnrandomTarget {
  /** Stable: `Class::method(parameter types)`, or `module!export` for the C runtime. */
  id: string
  /** Where it comes from: Unity's and .NET's classes, Photon Quantum, the C runtime. */
  kind: 'unity' | 'quantum' | 'crt'
  name: string
  /** What the function returns, as "an int in [min, max)". */
  range: string
  address: string | null
  static?: string
  installed: boolean
  /** Calls since the hook went in. */
  calls: number
  /** Why it cannot be hooked now (its class not loaded yet). */
  error?: string
}

export interface UnrandomView {
  mode: UnrandomMode
  /** 0 (lowest) to 1 (highest). */
  fraction: number
  targets: UnrandomTarget[]
  /** Why no Unity or Quantum target is listed (not an IL2CPP game, the unity feature off). */
  unityError: string | null
}

/** An Auto Assembler script (`scripts` feature); its text comes from `scriptText`. */
export interface ScriptItem {
  name: string
  enabled: boolean
  /** The last failed check, enable or disable (`line N: ...`), while the text is unchanged. */
  error: string | null
  /** What the enabled script wrote. */
  writes: { address: string; length: number }[]
  /** `registersymbol` names, `$name` while it is enabled. */
  symbols: string[]
}

/** What enabling a script would do, writing nothing; allocation addresses are planned. */
export interface ScriptCheck {
  allocs: { name: string; address: string; size: number }[]
  writes: {
    address: string
    static?: string
    /** Hex bytes, space-separated; empty inside the script's own allocations. */
    original: string
    new: string
    before: CodeRow[]
    after: CodeRow[]
  }[]
  symbols: string[]
  note: string
}

/** A new script's text and a free name for it (`New script here`). */
export interface ScriptTemplate {
  name: string
  script: string
}

/** One write of an enabled script, disassembled. */
export interface ScriptWrite {
  address: string
  static?: string
  /** Empty inside the script's own allocations. */
  original: CodeRow[]
  new: CodeRow[]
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
  /** Code a catcher's hook moved into its stub: the catcher and the instruction's place in the game. */
  moved?: { var: string; address: string; static?: string }
  count: number
  instruction: string | null
  bytes: string | null
  /** The register a catcher here most likely keeps, as the disassembly suggests it. */
  register?: string
  access: 'read' | 'write' | 'read-write' | null
  /** The memory operand's address, from the registers after the instruction. */
  effective: string | null
  first: Reg[]
  latest: Reg[]
  /**
   * Call stacks at the hits: return addresses found on the stack, innermost first. `at`: where
   * the return address sat on the stack (`[rsp+0x28]`), for a catcher's condition.
   */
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

/**
 * The daemon's kind of error, stable where its messages are not: `bad_request`, `not_found`,
 * `conflict`, `busy` (a job runs), `not_attached`, `process_changed`, `failed` (I/O on the Deck),
 * `unauthorized`, `locked_out`, `forbidden`; '' when the Deck did not answer.
 */
export type ErrorCode =
  | '' | 'bad_request' | 'not_found' | 'conflict' | 'busy' | 'not_attached' | 'process_changed' | 'failed'
  | 'unauthorized' | 'locked_out' | 'forbidden'

/** `GET /api/settings`: the Deck's settings, without the password and the upload token. */
export interface Settings {
  /** Whether the Decky plugin starts dowserd (changed only in the panel). */
  enabled: boolean
  port: number
  /** `all`, `localhost` or one of `ips`. */
  listen: string
  passwordSet: boolean
  requirePassword: boolean
  allUsers: boolean
  /** Scan threads; null: one per CPU. */
  workers: number | null
  debugger: boolean
  mcp: boolean
  mcpInject: boolean
  repos: string[]
  repoTokenSet: boolean
  hidden: string[]
  hiddenCustom: boolean
  ips: string[]
  cpus: number
}

/** A change to the settings: only what changes. */
export interface SettingsPatch {
  port?: number
  listen?: string
  password?: string
  requirePassword?: boolean
  allUsers?: boolean
  workers?: number | null
  debugger?: boolean
  mcp?: boolean
  mcpInject?: boolean
  repos?: string[]
  /** Empty removes it. */
  repoToken?: string
  /** null: the built-in list. */
  hidden?: string[] | null
}

/** What saving settings did. */
export interface SettingsSaved {
  settings: Settings
  /** dowserd restarts to apply it, about a second after the answer. */
  restart: boolean
  /** Where it answers then; host null: the address in use. */
  reconnect: { host: string | null; port: number } | null
  /** The restarted daemon asks for a password. */
  auth: boolean
  /** ... and another one than the one in use. */
  passwordChanged: boolean
  /** A generated password, sent this once. */
  password?: string
}

export interface AuthInfo {
  password: boolean
  /** When the daemon started (ms since 1970); changes when it restarts. */
  started: number
}

export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly code: ErrorCode = '',
  ) {
    super(message)
  }
}

/** The message to show for a failed call, as a sentence. */
export const errorText = (e: unknown) => sentence(e instanceof Error ? e.message : String(e))

let base = ''
let password = ''
let onUnauthorized: (() => void) | null = null

/** `host:port` as a URL writes it (IPv6 in brackets). */
export function authority(host: string, port: number) {
  const h = host.includes(':') && !host.startsWith('[') ? `[${host}]` : host
  return `${h}:${port}`
}

export function configure(host: string, port: number, pass: string) {
  // Same-origin when the daemon serves this page; otherwise a cross-origin call (CORS is allowed).
  base = authority(host, port) === location.host ? '' : `http://${authority(host, port)}`
  password = pass
}

/** `GET /api/auth` at an address, without the password; any page may read it. Throws when
 * nothing answers there within 2 s. */
export async function authAt(host: string, port: number): Promise<AuthInfo> {
  const a = authority(host, port)
  const url = `${a === location.host ? '' : `http://${a}`}/api/auth`
  const res = await fetch(url, { signal: AbortSignal.timeout(2000), cache: 'no-store' })
  if (!res.ok) throw new ApiError(res.statusText, res.status)
  return res.json()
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
    let code: ErrorCode = ''
    try {
      const b = await res.json()
      msg = b.error ?? msg
      code = b.code ?? ''
    } catch {
      // non-JSON error body
    }
    if (code === 'unauthorized') onUnauthorized?.()
    throw new ApiError(msg, res.status, code)
  }
  return res
}

export async function request<T>(method: string, path: string, body?: unknown, timeout?: number): Promise<T> {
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
  auth: () => request<AuthInfo>('GET', '/api/auth', undefined, STATUS_TIMEOUT_MS),
  settings: () => request<Settings>('GET', '/api/settings'),
  saveSettings: (patch: SettingsPatch) => request<SettingsSaved>('PUT', '/api/settings', patch),
  generatePassword: () => request<SettingsSaved>('POST', '/api/settings/password'),
  status: () => request<Status>('GET', '/api/status', undefined, STATUS_TIMEOUT_MS),
  processes: () => request<Proc[]>('GET', '/api/processes'),
  modules: () => request<Module[]>('GET', '/api/modules'),
  attach: (pid: number) => request<ProcessInfo>('POST', '/api/attach', { pid }),
  scan: (tab: number | undefined, req: ScanRequest) => request<void>('POST', `/api/scan${t(tab)}`, req),
  /** Stops job `id` if it still runs (whatever runs without one). */
  stop: (id?: number) => request<void>('POST', '/api/stop', id === undefined ? undefined : { id }),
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
  /** `count` instructions at `address`, the first up to `before` of them the ones leading to it. */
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
    request<Page<PathItem>>('GET', `/api/pointers?tab=${tab}&offset=${offset}&limit=${limit}&type=${type}`),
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
  // Saving and loading results run as the tab's scan job (202); status `file` tells how it ended.
  saveScanFile: (tab: number | undefined, name: string) =>
    request<void>('POST', `/api/files/scans${t(tab)}`, { name }),
  loadScanFile: (tab: number | undefined, name: string) =>
    request<void>('POST', `/api/files/scans/load${t(tab)}`, { name }),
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
  presets: () => request<Preset[]>('GET', '/api/unity/presets'),
  setPreset: (name: string, edits: PresetEdit[]) =>
    request<void>('PUT', `/api/unity/presets/${encodeURIComponent(name)}`, { edits }),
  deletePreset: (name: string) => request<void>('DELETE', `/api/unity/presets/${encodeURIComponent(name)}`),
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
  catchHook: (name: string) => request<HookCode>('GET', `/api/vars/${encodeURIComponent(name)}/hook`),
  deleteVar: (name: string) => request<void>('DELETE', `/api/vars/${encodeURIComponent(name)}`),
  scripts: () => request<ScriptItem[]>('GET', '/api/scripts'),
  scriptText: (name: string) => send('GET', `/api/scripts/${encodeURIComponent(name)}`).then((r) => r.text()),
  putScript: (name: string, text: string) =>
    send('PUT', `/api/scripts/${encodeURIComponent(name)}`, text, 'text/plain; charset=utf-8').then(() => undefined),
  deleteScript: (name: string) => request<void>('DELETE', `/api/scripts/${encodeURIComponent(name)}`),
  checkScript: (name: string) => request<ScriptCheck>('POST', `/api/scripts/${encodeURIComponent(name)}/check`),
  enableScript: (name: string) => request<void>('POST', `/api/scripts/${encodeURIComponent(name)}/enable`),
  disableScript: (name: string) => request<void>('POST', `/api/scripts/${encodeURIComponent(name)}/disable`),
  /** The code-cave template at an instruction (`0x...`, `module+offset`, `$var`). */
  scriptTemplate: (address: string) =>
    request<ScriptTemplate>('GET', `/api/scripts/template?address=${encodeURIComponent(address)}`),
  scriptCode: (name: string) => request<ScriptWrite[]>('GET', `/api/scripts/${encodeURIComponent(name)}/code`),
  removeWatch: (id: number) => request<void>('DELETE', `/api/watch/${id}`),
  notes: () => request<Notes>('GET', '/api/notes'),
  setNotes: (text: string) => request<Notes>('PUT', '/api/notes', { text }),
  repos: () => request<RepoInfo[]>('GET', '/api/repos'),
  repo: (repo: string) => request<RepoStatus>('GET', `/api/repo?repo=${encodeURIComponent(repo)}`),
  repoGames: (repo: string) =>
    request<{ game: string; files: number }[]>('GET', `/api/repo/games?repo=${encodeURIComponent(repo)}`),
  repoDownload: (repo: string, files?: string[], overwrite = false) =>
    request<{ items: RepoTransfer[] }>('POST', `/api/repo/download?repo=${encodeURIComponent(repo)}`, {
      files,
      overwrite,
    }),
  repoUpload: (repo: string, files?: string[], message?: string) =>
    request<RepoUploaded>('POST', `/api/repo/upload?repo=${encodeURIComponent(repo)}`, { files, message }),
  speedhack: () => request<SpeedView>('GET', '/api/speedhack'),
  setSpeed: (speed: number) => request<SpeedView>('PUT', '/api/speedhack', { speed }),
  removeSpeedhack: () => request<void>('DELETE', '/api/speedhack'),
  unrandomizer: () => request<UnrandomView>('GET', '/api/unrandomizer'),
  setUnrandom: (mode: UnrandomMode, fraction: number) =>
    request<void>('PUT', '/api/unrandomizer', { mode, fraction }),
  installUnrandom: (id: string) => request<void>('POST', `/api/unrandomizer/${encodeURIComponent(id)}/install`),
  uninstallUnrandom: (id: string) =>
    request<void>('POST', `/api/unrandomizer/${encodeURIComponent(id)}/uninstall`),
}
