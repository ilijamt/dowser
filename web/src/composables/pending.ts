import { reactive } from 'vue'

/**
 * Requests in flight, by key (a button, a row): `run` ignores a second call for the same key
 * until the first is done, and `busy` disables its button meanwhile (no double submit).
 */
export function usePending() {
  const keys = reactive(new Set<unknown>())
  const busy = (key: unknown = '') => keys.has(key)
  async function run(key: unknown, fn: () => Promise<unknown>) {
    if (keys.has(key)) return
    keys.add(key)
    try {
      await fn()
    } finally {
      keys.delete(key)
    }
  }
  return { busy, run }
}
