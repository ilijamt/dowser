import { ref, watch } from 'vue'

/** A true/false setting kept in localStorage under `key` (a folded section). */
export function useStoredFlag(key: string) {
  const flag = ref(localStorage.getItem(key) === '1')
  watch(flag, (f) => localStorage.setItem(key, f ? '1' : '0'))
  return flag
}
