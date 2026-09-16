import { computed } from 'vue'

/** Calls `fn` each time the browser tab is shown again. */
export function onVisible(fn: () => void) {
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') fn()
  })
}

export interface PollOptions {
  /** Skip ticks while the browser tab is hidden. */
  visibleOnly?: boolean
  /** Skip ticks while this is false (a disabled feature, nothing to watch). */
  enabled?: () => boolean
}

/**
 * Calls `fn` now and then every `ms` after the previous call finished, until stopped.
 * `ms` may be a function, read after each call (faster polling while a job runs).
 */
export function usePoll(fn: () => Promise<unknown> | void, ms: number | (() => number), opts: PollOptions = {}) {
  let timer: ReturnType<typeof setTimeout> | undefined
  // Bumped by start and stop, so a call still running from before does not schedule again.
  let run = 0
  let active = false
  let calling = false
  // The last tick was skipped because the tab was hidden.
  let skipped = false

  async function tick(id: number) {
    const visible = !opts.visibleOnly || document.visibilityState === 'visible'
    skipped = !visible
    if (visible && (opts.enabled?.() ?? true)) {
      calling = true
      try {
        await fn()
      } finally {
        calling = false
      }
    }
    if (id === run) timer = setTimeout(() => void tick(id), typeof ms === 'function' ? ms() : ms)
  }

  // Back in view: refresh at once instead of after the rest of the interval.
  if (opts.visibleOnly)
    onVisible(() => {
      if (!active || !skipped || calling) return
      clearTimeout(timer)
      void tick(run)
    })

  /** Calls `fn` now (resolves when it is done) and keeps polling. */
  function start() {
    stop()
    active = true
    return tick(run)
  }

  function stop() {
    run++
    active = false
    clearTimeout(timer)
  }

  return { start, stop }
}

const same = (a: unknown, b: unknown) =>
  a === b || (typeof a === 'object' && typeof b === 'object' && a !== null && b !== null && JSON.stringify(a) === JSON.stringify(b))

/**
 * A computed that keeps its previous value while a new one has the same content, so a
 * poll that rebuilds an object does not re-render every component that reads it.
 */
export function steady<T>(get: () => T) {
  return computed<T>((old) => {
    const v = get()
    return old !== undefined && same(old, v) ? old : v
  })
}

/**
 * Merges a freshly polled list into the one shown: an entry with the same key keeps its
 * object and only fields that differ are written, so only what changed re-renders. Returns
 * `old` itself when no entry was added, removed or moved.
 */
export function reconcile<T extends object>(old: T[], next: T[], key: (t: T) => unknown): T[] {
  const byKey = new Map(old.map((o) => [key(o), o]))
  let kept = old.length === next.length
  const out = next.map((n, i) => {
    const o = byKey.get(key(n))
    if (!o) {
      kept = false
      return n
    }
    if (old[i] !== o) kept = false
    const src = n as Record<string, unknown>
    const dst = o as Record<string, unknown>
    for (const k in src) if (!same(dst[k], src[k])) dst[k] = src[k]
    for (const k in dst) if (!(k in src)) delete dst[k]
    return o
  })
  return kept ? old : out
}
