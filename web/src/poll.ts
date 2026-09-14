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

  async function tick(id: number) {
    const visible = !opts.visibleOnly || document.visibilityState === 'visible'
    if (visible && (opts.enabled?.() ?? true)) await fn()
    if (id === run) timer = setTimeout(() => void tick(id), typeof ms === 'function' ? ms() : ms)
  }

  /** Calls `fn` now (resolves when it is done) and keeps polling. */
  function start() {
    stop()
    return tick(run)
  }

  function stop() {
    run++
    clearTimeout(timer)
  }

  return { start, stop }
}
