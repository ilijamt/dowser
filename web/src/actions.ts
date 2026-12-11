// Actions that jump from one card to another ("View memory", "Find pointers", ...).
import { nextTick } from 'vue'
import type { MenuItem } from 'openvue/menuitem'
import { api, type TraceKind, type ValueType } from './api'
import { isText, watchSize } from './format'
import { useDaemonStore } from './stores/daemon'
import { useModulesStore } from './stores/modules'
import { usePointerStore } from './stores/pointers'
import { useSessionStore, type ErrorPlace } from './stores/session'
import { useStructStore } from './stores/structs'
import { useToolsStore, type Tool } from './stores/tools'
import { useTraceStore } from './stores/trace'
import { useViewerStore } from './stores/viewer'
import { useWatchStore } from './stores/watch'

/** The element ids of the tool cards actions open and scroll to. */
export const SECTIONS: Record<Tool, string> = {
  memory: 'memory-viewer',
  struct: 'structure',
  pointers: 'pointer-scan',
  trace: 'trace',
  speedhack: 'speedhack',
  unity: 'unity-classes',
  assets: 'game-assets',
  unrandom: 'unrandomizer',
  knowledge: 'knowledge',
}

/**
 * What the daemon offers, the one place components ask (cards, buttons, actions); a feature
 * that is off has its card and buttons hidden.
 */
export const can = {
  get viewMemory() {
    return useDaemonStore().has('memory')
  },
  /** The structure dissector (part of the memory feature). */
  get struct() {
    return useDaemonStore().has('memory')
  },
  get pointers() {
    return useDaemonStore().has('pointers')
  },
  get trace() {
    return useDaemonStore().has('trace')
  },
  get unity() {
    return useDaemonStore().has('unity')
  },
  get catch() {
    const d = useDaemonStore()
    return d.has('catchers') && d.has('trace')
  },
  get catchers() {
    return useDaemonStore().has('catchers')
  },
  /** Auto Assembler scripts: written, checked, enabled and disabled. */
  get scripts() {
    return useDaemonStore().has('scripts')
  },
  /** The game's clocks at another speed. */
  get speedhack() {
    return useDaemonStore().has('speedhack')
  },
  /** Random number functions made to return a chosen value. */
  get unrandomizer() {
    return useDaemonStore().has('unrandomizer')
  },
  /** Saved lists on the Deck (the files feature, with a data folder), and the game's notes. */
  get files() {
    return useDaemonStore().has('files')
  },
  /** The shared knowledge repository (`--repo`). */
  get repo() {
    return useDaemonStore().has('repo')
  },
  /** The Unity cards: the feature, and a game whose engine they read (IL2CPP). */
  get unityTools() {
    return useDaemonStore().has('unity') && !!useModulesStore().engine?.tools
  },
}

/**
 * Why the game's code cannot be patched now (enabling or disabling a script, installing or
 * removing a catcher), or null: the daemon refuses while a job runs (find what writes holds
 * ptrace) or the game is paused. One wording for every control it disables.
 */
export function patchBlocked(): string | null {
  const d = useDaemonStore()
  if (d.current) return 'Not while a job runs: wait for it or stop it.'
  if (d.status?.paused) return 'Not while the game is paused: resume it first.'
  return null
}

/** Opens a tool card and scrolls to it once `ready` (its content) is in, so the page is tall enough. */
export async function reveal(tool: Tool, ready?: Promise<unknown>) {
  useToolsStore().open[tool] = true
  await ready
  await nextTick()
  document.getElementById(SECTIONS[tool])?.scrollIntoView({ behavior: 'smooth' })
}

/** Closes a tool card (it keeps its state) and returns focus to its opener. */
export function closeTool(tool: Tool) {
  useToolsStore().open[tool] = false
  document.getElementById(`open-${SECTIONS[tool]}`)?.focus()
}

/** Opens the memory viewer at an address, as bytes (or the numbers mode it was in). */
export function viewMemory(address: string) {
  if (!can.viewMemory) return
  void reveal('memory', useViewerStore().show(address, 'hex'))
}

/** Opens the structure dissector at an address (`0x...`, `module+offset`, `$var`). */
export function dissect(address: string) {
  if (!can.viewMemory) return
  void reveal('struct', useStructStore().go(address))
}

/** Opens the memory viewer's disassembly at a code address. */
export function viewCode(address: string) {
  if (!can.viewMemory) return
  void reveal('memory', useViewerStore().show(address, 'code'))
}

/** Opens the Variables form to catch a register at a code address (installing stays a separate step). */
export function catchAt(code: string, register?: string) {
  if (!can.catchers) return
  useToolsStore().catchAt = { code, register }
}

/**
 * Opens the script editor (the address list's Scripts section) with a code-cave script at a
 * code address, to name and save. A refused address (code a hook cannot move, a 32-bit game)
 * shows at `at`.
 */
export async function newScriptAt(address: string, at: ErrorPlace) {
  if (!can.scripts) return
  const session = useSessionStore()
  session.error = ''
  try {
    useToolsStore().script = await api.scriptTemplate(address)
  } catch (e) {
    session.report(e, at)
  }
}

/** Fills the pointer scan form with an address. */
export function findPointers(address: string, type: ValueType) {
  if (!can.pointers) return
  usePointerStore().target(address, type)
  void reveal('pointers')
}

/** Watches an address for writes or accesses; `type` sets how many bytes. */
export async function findWhat(address: string, type: ValueType, kind: TraceKind) {
  const size = watchSize(type)
  if (!size || !can.trace) return
  await useTraceStore().start(address, size, kind)
  void reveal('trace')
}

/** Opens the Unity browser (in the Unity classes card) at a named path, such as `@<asset id>`. */
export function browseUnity(path: string) {
  if (!can.unity) return
  useToolsStore().browse = path
  void reveal('unity')
}

/** Adds an entry to the address list: an address, `module+offset` or `$var`, with pointer offsets. */
export function addToList(base: string, type: ValueType, offsets?: string[]) {
  return useWatchStore().add(base, type, '', offsets)
}

/** Adds several addresses (`module+offset` where known) to the address list, in this order. */
export function addAllToList(entries: { base: string; type: ValueType }[]) {
  return useWatchStore().addMany(entries.map((e) => ({ ...e, label: '' })))
}

export type AddressActionId = 'view' | 'dissect' | 'pointers' | 'writes' | 'accesses'

/** A cross-card action on one address, for a menu item or a button. */
export interface AddressAction {
  id: AddressActionId
  label: string
  /** A button's tooltip. */
  title: string
  disabled: boolean
  run: () => void
}

export interface AddressActionOptions {
  /** The actions wanted, in this order; all by default. */
  only?: AddressActionId[]
  /** What Dissect opens, when not the address: a location without offsets is followed as
   * written, so a `$var` moves with it. */
  dissectAt?: string
  /** False when a watchpoint makes no sense there (an unreadable byte). */
  watchable?: boolean
}

/**
 * View memory, Dissect structure, Find pointers and Find what writes / accesses on an address
 * (null: none now, so all disabled), each only when the daemon offers it, with one rule for
 * when it is disabled. Cards add their own actions around these.
 */
export function addressActions(address: string | null, type: ValueType, o: AddressActionOptions = {}): AddressAction[] {
  const none = !address
  const traceOff = none || !watchSize(type) || o.watchable === false || useDaemonStore().running
  const all: Record<AddressActionId, AddressAction & { offered: boolean }> = {
    view: {
      id: 'view',
      label: 'View memory',
      title: 'Show the bytes at this address in the memory viewer',
      offered: can.viewMemory,
      disabled: none,
      run: () => viewMemory(address!),
    },
    dissect: {
      id: 'dissect',
      label: 'Dissect structure',
      title: 'Open the memory from here as a structure: fields with guessed types',
      offered: can.struct,
      disabled: none,
      run: () => dissect(o.dissectAt ?? address!),
    },
    pointers: {
      id: 'pointers',
      label: 'Find pointers',
      title: 'Scan for pointer paths that lead to this address',
      offered: can.pointers,
      disabled: none || isText(type),
      run: () => findPointers(address!, type),
    },
    writes: {
      id: 'writes',
      label: 'Find what writes',
      title: 'Watch this address for a few seconds and list the instructions that write it',
      offered: can.trace,
      disabled: traceOff,
      run: () => void findWhat(address!, type, 'write'),
    },
    accesses: {
      id: 'accesses',
      label: 'Find what accesses',
      title: 'List the instructions that read or write this address',
      offered: can.trace,
      disabled: traceOff,
      run: () => void findWhat(address!, type, 'access'),
    },
  }
  const ids = o.only ?? (Object.keys(all) as AddressActionId[])
  return ids.map((id) => all[id]).filter((a) => a.offered)
}

/** Address actions as menu items. */
export const asMenu = (list: AddressAction[]): MenuItem[] =>
  list.map((a) => ({ label: a.label, disabled: a.disabled, command: a.run }))
