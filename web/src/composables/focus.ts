import { nextTick, type Directive } from 'vue'

/**
 * Focuses and selects an in-place editor when it appears. `autofocus` is not enough: a
 * browser honours it once per page, so the second editor opened would not get the keys.
 */
export const vFocusSelect: Directive<HTMLElement> = {
  mounted(el) {
    const input = el instanceof HTMLInputElement ? el : el.querySelector('input')
    input?.focus()
    input?.select()
  },
}

/** After an in-place edit ends by Enter or Esc, gives the focus back to the cell it opened from. */
export function backTo(root: HTMLElement | null | undefined, key: string | number) {
  void nextTick(() => {
    if (document.activeElement && document.activeElement !== document.body) return
    root?.querySelector<HTMLElement>(`[data-edit="${CSS.escape(String(key))}"]`)?.focus()
  })
}
