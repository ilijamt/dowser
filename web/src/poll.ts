import { computed, getCurrentScope, onScopeDispose, watch } from 'vue'

/**
 * Calls `fn` each time the browser tab is shown again, until the returned function is
 * called or the calling component or store is disposed.
 */
export function onVisible(fn: () => void) {
  const listener = () => {
    if (document.visibilityState === 'visible') fn()
  }
  document.addEventListener('visibilitychange', listener)
  const remove = () => document.removeEventListener('visibilitychange', listener)
  if (getCurrentScope()) onScopeDispose(remove)
  return remove
}

export interface PollOptions {
  /** Skip ticks while the browser tab is hidden. */
  visibleOnly?: boolean
  /**
   * Poll only while this is true (an open card, a running job). Watched: turning true
   * refreshes at once, turning false stops the timer.
   */
  active?: () => boolean
}

/**
 * Calls `fn` now and then every `ms` after the previous call finished, until stopped.
 * `ms` may be a function, read after each call (faster polling while a job runs).
 * Created in a component or store, it stops when that is disposed (a component unmounted).
 */
export function usePoll(fn: () => Promise<unknown> | void, ms: number | (() => number), opts: PollOptions = {}) {
  let timer: ReturnType<typeof setTimeout> | undefined
  // Bumped by every restart and stop, so a call still running from before does not schedule again.
  let run = 0
  let started = false
  let calling = false
  // The last tick was skipped because the tab was hidden.
  let skipped = false
  const on = () => opts.active?.() ?? true
  const interval = () => (typeof ms === 'function' ? ms() : ms)

  async function tick(id: number) {
    const visible = !opts.visibleOnly || document.visibilityState === 'visible'
    skipped = !visible
    if (visible) {
      calling = true
      try {
        await fn()
      } finally {
        calling = false
      }
    }
    if (id === run && started && on()) timer = setTimeout(() => void tick(id), interval())
  }

  function halt() {
    run++
    clearTimeout(timer)
  }

  // Back in view: refresh at once instead of after the rest of the interval.
  if (opts.visibleOnly)
    onVisible(() => {
      if (!started || !skipped || calling || !on()) return
      clearTimeout(timer)
      void tick(run)
    })

  if (opts.active)
    watch(opts.active, (a) => {
      if (!started) return
      halt()
      if (a) void tick(run)
    })

  /** Calls `fn` now (resolves when it is done) and keeps polling while active. */
  function start() {
    halt()
    started = true
    return on() ? tick(run) : Promise.resolve()
  }

  function stop() {
    halt()
    started = false
  }
  if (getCurrentScope()) onScopeDispose(stop)

  /** The next call comes a whole interval from now (`ms` changed, or `fn` was just called). */
  function delay() {
    if (!started || !on()) return
    halt()
    const id = run
    timer = setTimeout(() => void tick(id), interval())
  }

  return { start, stop, delay }
}

/**
 * Numbers requests, so a reply that a newer request (or a change made meanwhile) has
 * overtaken is dropped: `begin` starts one and returns whether it is still the latest,
 * `bump` makes every request in flight stale.
 */
export function useLatest() {
  let n = 0
  return {
    begin() {
      const id = ++n
      return () => id === n
    },
    bump() {
      n++
    },
  }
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
