// Actions that jump from one card to another ("View memory", "Find pointers", ...).
import type { TraceKind, ValueType } from './api'
import { watchSize } from './format'
import { useDaemonStore } from './stores/daemon'
import { usePointerStore } from './stores/pointers'
import { useTraceStore } from './stores/trace'
import { useViewerStore } from './stores/viewer'
import { useWatchStore } from './stores/watch'

/** The element ids of the cards actions scroll to. */
export const SECTIONS = {
  memory: 'memory-viewer',
  pointers: 'pointer-scan',
  trace: 'trace',
} as const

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
  get catch() {
    const d = useDaemonStore()
    return d.has('catchers') && d.has('trace')
  },
}

export function reveal(section: keyof typeof SECTIONS) {
  document.getElementById(SECTIONS[section])?.scrollIntoView({ behavior: 'smooth' })
}

/** Opens the memory viewer at an address. */
export function viewMemory(address: string) {
  if (!can.viewMemory) return
  useViewerStore().go(address)
  reveal('memory')
}

/** Fills the pointer scan form with an address. */
export function findPointers(address: string, type: ValueType) {
  if (!can.pointers) return
  usePointerStore().target(address, type)
  reveal('pointers')
}

/** Watches an address for writes or accesses; `type` sets how many bytes. */
export async function findWhat(address: string, type: ValueType, kind: TraceKind) {
  const size = watchSize(type)
  if (!size || !can.trace) return
  await useTraceStore().start(address, size, kind)
  reveal('trace')
}

/** Adds an entry to the address list: an address, `module+offset` or `$var`, with pointer offsets. */
export function addToList(base: string, type: ValueType, offsets?: string[]) {
  return useWatchStore().add(base, type, '', offsets)
}
