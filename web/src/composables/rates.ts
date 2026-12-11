import { ref, watch } from 'vue'

// A load right after another (a poll just after a toggle's own load) says little about the rate.
const MIN_MS = 300

/**
 * Calls per second by key, worked out from call counters between two loads: absent until
 * two were seen, and for a counter that went down (a hook put in again). With `active` (the
 * poll's), it starts over when that turns false, so a gap in polling is not averaged in.
 */
export function useRates(active?: () => boolean) {
  const rates = ref<Record<string, number>>({})
  let last: { at: number; calls: Record<string, number> } | null = null

  /** Takes the counters of a load. */
  function take(calls: Record<string, number>) {
    const now = performance.now()
    if (last && now - last.at < MIN_MS) return
    const next: Record<string, number> = {}
    if (last) {
      for (const [k, n] of Object.entries(calls)) {
        const before = last.calls[k]
        if (before != null && n >= before) next[k] = ((n - before) * 1000) / (now - last.at)
      }
    }
    rates.value = next
    last = { at: now, calls }
  }

  function reset() {
    last = null
    rates.value = {}
  }

  if (active)
    watch(active, (a) => {
      if (!a) reset()
    })

  return { rates, take, reset }
}
