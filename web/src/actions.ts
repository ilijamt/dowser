// Actions that jump from one card to another ("View memory", "Find pointers", ...).
import { nextTick } from 'vue'
import type { TraceKind, ValueType } from './api'
import { watchSize } from './format'
import { useDaemonStore } from './stores/daemon'
import { usePointerStore } from './stores/pointers'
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
  unity: 'unity-classes',
  assets: 'game-assets',
}

/** Which cross-card actions the daemon supports; buttons and actions check these. */
export const can = {
  get viewMemory() {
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
