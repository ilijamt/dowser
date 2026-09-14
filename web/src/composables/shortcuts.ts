import { onActivated, onDeactivated, onMounted, onUnmounted } from 'vue'

/** How the platform writes the modifier for shortcuts (Cmd on a Mac, Ctrl elsewhere). */
export const MOD = /Mac|iPhone|iPad/.test(navigator.userAgent) ? '⌘' : 'Ctrl+'

/** Ctrl, or Cmd on a Mac, without the other one. */
export const modKey = (e: KeyboardEvent) => e.ctrlKey !== e.metaKey && !e.altKey

const NOT_TEXT = new Set(['checkbox', 'radio', 'button', 'submit', 'reset', 'range', 'color', 'file'])

/** A field that takes typing, where Enter and Ctrl+Z belong to the field (a switch does not count). */
export function isTyping(el: EventTarget | null) {
  if (!(el instanceof HTMLElement)) return false
  if (el instanceof HTMLInputElement) return !NOT_TEXT.has(el.type)
  return el instanceof HTMLTextAreaElement || el instanceof HTMLSelectElement || el.isContentEditable
}

// Dialogs, confirm popups, popovers, menus and open selects: each owns Escape (and Enter)
// while it is open, and is only in the DOM while it is.
const OVERLAYS = '[role="dialog"], [role="alertdialog"], [role="menu"], [role="listbox"], .p-popover'

export const overlayOpen = () => !!document.querySelector(OVERLAYS)

/**
 * A document keydown listener for as long as the component is in use: mounted (or, inside
 * KeepAlive, active).
 */
export function useKeys(fn: (e: KeyboardEvent) => void) {
  let on = false
  const add = () => {
    if (!on) document.addEventListener('keydown', fn)
    on = true
  }
  const remove = () => {
    document.removeEventListener('keydown', fn)
    on = false
  }
  onMounted(add)
  onActivated(add)
  onDeactivated(remove)
  onUnmounted(remove)
}
