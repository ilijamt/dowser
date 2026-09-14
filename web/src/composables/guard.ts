import { useConfirm } from 'openvue/useconfirm'
import type { ToastMessageOptions } from 'openvue/toast'
import { useToast } from 'openvue/usetoast'

/** The toast group App.vue renders with an Undo button. */
export const UNDO_GROUP = 'undo'

export interface UndoDetail {
  text: string
  undo: () => unknown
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
  }

  function undoable(text: string, undo: () => unknown) {
    const detail: UndoDetail = { text, undo }
    const m: ToastMessageOptions = { group: UNDO_GROUP, severity: 'secondary', detail, life: 8000 }
    shown.push(m)
    toast.add(m)
  }

  return { confirm, undoable }
}
