/**
 * Focuses the first connected element of `to`, if the focus fell back to the page because
 * the element that had it was removed or disabled (a removed row, a closed tab), or sits in
 * `leaving` (a selector: a menu that is closing). Focus the user moved elsewhere stays.
 */
export function refocus(to: (Element | null | undefined)[], leaving?: string) {
  const a = document.activeElement
  if (a && a !== document.body && !(leaving && a.closest(leaving))) return
  const el = to.find((e): e is HTMLElement => e instanceof HTMLElement && e.isConnected)
  el?.focus()
}
