import { ref, useTemplateRef, type Ref } from 'vue'

interface PopupMenu {
  show(e: Event, target?: HTMLElement): void
  hide(): void
}

/**
 * One popup menu for every row's actions. Bind the Menu with `ref` set to `name` (default
 * `menu`), `@show` and `@hide` setting `shown`. `open` shows it for a row at its
 * "…" button; a click on the same row's button again closes it. `isOpen(row)` is for that
 * button's `aria-expanded`; `at` is the button, for a confirmation asked from the menu.
 * `confirmLater` runs a menu item's confirmation once the item's click is done (opened by that
 * click, the confirmation would take it as one outside and close at once), next to the row's
 * button as `button` finds it then (a list re-rendered meanwhile), else the one that opened it.
 */
export function useRowMenu<T>(
  key: (row: T) => unknown,
  name = 'menu',
  button?: (row: T) => HTMLElement | null | undefined,
) {
  const menu = useTemplateRef<PopupMenu>(name)
  const row = ref(null) as Ref<T | null>
  const at = ref<HTMLElement | null>(null)
  const shown = ref(false)
  const isOpen = (r: T) => shown.value && row.value !== null && key(row.value) === key(r)
  function open(e: Event, r: T, button = e.currentTarget as HTMLElement) {
    const m = menu.value
    if (!m) return
    if (isOpen(r) && e.type === 'click') return m.hide()
    row.value = r
    at.value = button
    m.show(e, button)
  }
  function confirmLater(r: T, f: (at: HTMLElement) => void) {
    setTimeout(() => {
      const b = button?.(r) ?? at.value
      if (b?.isConnected) f(b)
    })
  }
  return { row, at, shown, isOpen, open, confirmLater }
}
