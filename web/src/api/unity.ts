// The Unity routes (`/api/unity/*`, feature `unity`): types and calls.
import { request, type Page, type ValueType } from '../api'

/** What every Unity edit returns: objects written, and what the edit replaced (for Undo). */
export interface Edited<P = string> {
  changed: number
  previous?: P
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
  /** The value's parts, each as a number; none when it is not made of numbers. */
  value: string[]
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
  offset: number
  /** One page of them. */
  items: DictEntry[]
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

const q = encodeURIComponent

export const unityApi = {
  info: () => request<UnityInfo>('GET', '/api/unity'),
  classes: (query: string, all: boolean, offset: number, limit: number) =>
    request<Page<UnityClassItem>>('GET', `/api/unity/classes?q=${q(query)}&all=${all}&offset=${offset}&limit=${limit}`),
  /** A class by table index or `Namespace.Name`; 409 while the game has not used it. */
  class: (cls: number | string) => request<UnityClass>('GET', `/api/unity/classes/${q(String(cls))}`),
  dict: (path: string, offset: number, limit: number, filter: string) =>
    request<DictView>('GET', `/api/unity/dict?path=${q(path)}&offset=${offset}&limit=${limit}&q=${q(filter)}`),
  /** `value`: the value's parts; `previous` comes back as parts too. */
  editDict: (path: string, action: DictAction, key: string[], value: string[] | null, copies: boolean) =>
    request<Edited<string[]>>('POST', '/api/unity/dict', { path, action, key, value, copies }),
  browse: (path: string) => request<BrowseView>('GET', `/api/unity/browse?path=${q(path)}`),
  /** `previous`: what the value replaced, as typed, for Undo. */
  write: (path: string, value: string, copies: boolean) =>
    request<Edited>('POST', '/api/unity/browse', { path, value, copies }),
  editList: (path: string, action: ListAction, index: number, to: number, copies: boolean) =>
    request<Edited>('POST', '/api/unity/list', { path, action, index, to, copies }),
  copies: (path: string) => request<{ count: number }>('GET', `/api/unity/copies?path=${q(path)}`),
  assetKinds: () => request<AssetKinds>('GET', '/api/unity/assets/kinds'),
  assets: (kind: string, filter: string, offset = 0, limit = 200) =>
    request<Page<GameAsset> & { engine: string }>(
      'GET',
      `/api/unity/assets?kind=${q(kind)}&q=${q(filter)}&offset=${offset}&limit=${limit}`,
    ),
  instances: (cls: number | string, fields: string[], sub: boolean) =>
    request<Page<UnityInstance> & { columns: string[] }>(
      'GET',
      `/api/unity/instances?class=${q(String(cls))}&fields=${q(fields.join(','))}&sub=${sub}`,
    ),
  /** What holds a pointer to the object a path (or an address) leads to. */
  owners: (path: string) => request<Page<UnityOwner>>('GET', `/api/unity/owners?path=${q(path)}`),
  /** Starts applying a preset as a background job (status `job: "preset"`). */
  applyPreset: (name: string, copies: boolean, inputs: Record<string, string> = {}) =>
    request<void>('POST', `/api/unity/presets/${q(name)}/apply`, { copies, inputs }),
  /** The last apply of preset `name`, so far; null when the last one was another preset. */
  presetRun: (name: string) => request<PresetRun | null>('GET', `/api/unity/presets/${q(name)}/run`),
}

export interface AssetKinds {
  engine: string
  total: number
  labeled: boolean
  kinds: { name: string; count: number }[]
}
