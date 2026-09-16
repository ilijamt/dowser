import { useConfirm } from 'openvue/useconfirm'
import type { ToastMessageOptions } from 'openvue/toast'
import { useToast } from 'openvue/usetoast'

/** The toast group App.vue renders with an Undo button. */
export const UNDO_GROUP = 'undo'

export interface UndoDetail {
  text: string
  undo: () => unknown
  /** After an Undo by click (whose button is gone with its toast): back to where the user was. */
  refocus: () => void
}

// The element the user last focused outside a toast. A write often disables the button
// that started it, so the focus is on the page by the time the toast appears.
// Its place is taken on focus: an in-place editor is gone, and out of its cell, by then.
let lastFocus: Element | null = null
let lastPlace: Element | null = null
const PLACE = 'td, li, tr, [role="row"]'
document.addEventListener('focusin', (e) => {
  if (!(e.target instanceof Element) || e.target.closest('.p-toast')) return
  lastFocus = e.target
  lastPlace = e.target.closest(PLACE)
})

const FOCUSABLE = 'button:not(:disabled), input:not(:disabled), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"])'

/** Where the user was (their cell, row or list item), for `refocus`. */
function placeOf(): () => void {
  const a = document.activeElement
  const here = a && a !== document.body && !a.closest('.p-toast')
  const from = here ? a : lastFocus
  const place = here ? a.closest(PLACE) : lastPlace
  return () => {
    const now = document.activeElement
    if (now && now !== document.body && !now.closest('.p-toast')) return
    if (from instanceof HTMLElement && from.isConnected && from.matches(FOCUSABLE)) return from.focus()
    if (place?.isConnected) place.querySelector<HTMLElement>(FOCUSABLE)?.focus()
  }
}

// Undo toasts on screen, newest last, for the keyboard shortcut (Ctrl+Z) to take.
const shown: ToastMessageOptions[] = []

/** Forgets a toast that closed (Undo, its close button, or its time ran out). */
export function forgetUndo(m: ToastMessageOptions) {
  // By id: the Toast hands back its reactive copy, and gives each message its id when added.
  const i = shown.findIndex((x) => x.id === m.id)
  if (i >= 0) shown.splice(i, 1)
}

/** The newest undo toast still on screen, taken off the list. */
export const takeUndo = () => shown.pop()

/**
 * Guards for actions on a live game. `confirm` asks next to the button for what the daemon
 * cannot take back; `undoable` reports what it can, with Undo for a few seconds.
 */
export function useGuard() {
  const c = useConfirm()
  const toast = useToast()

  /**
   * Runs `run` after the user accepts, asking next to `at` (an element, or the event's
   * element); `when: false` runs it at once (nothing to lose).
   */
  function confirm(at: Event | HTMLElement, message: string, accept: string, run: () => unknown, when = true) {
    if (!when) return void run()
    c.require({
      target: (at instanceof Event ? at.currentTarget : at) as HTMLElement,
      message,
      // Cancel has focus, so a stray Enter does not destroy anything.
      defaultFocus: 'reject',
      rejectProps: { label: 'Cancel', severity: 'secondary', text: true, size: 'small' },
      acceptProps: { label: accept, severity: 'danger', size: 'small' },
      accept: () => void run(),
    })
    // ConfirmPopup places itself next to its target only on a document click after it opened,
    // which a click that opened it from inside a popover or menu never gives; a click inside
    // it once shown does that without closing it.
    requestAnimationFrame(() =>
      requestAnimationFrame(() =>
        document.querySelector('.p-confirmpopup')?.dispatchEvent(new MouseEvent('click', { bubbles: true })),
      ),
    )
  }

  function undoable(text: string, undo: () => unknown) {
    const detail: UndoDetail = { text, undo, refocus: placeOf() }
    const m: ToastMessageOptions = { group: UNDO_GROUP, severity: 'secondary', detail, life: 8000 }
    shown.push(m)
    toast.add(m)
  }

  return { confirm, undoable }
}
