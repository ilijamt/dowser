import { reactive } from 'vue'

export interface AskOptions {
  title: string
  label: string
  value?: string
  /** The confirm button's label. */
  ok?: string
  hint?: string
  maxlength?: number
  /** An HTML pattern the whole name must match. */
  pattern?: string
  /** Allow an empty name (a tab's default). */
  empty?: boolean
  /** Names offered as the user types (existing groups). */
  suggestions?: string[]
}

/** The one open name dialog (NameDialog.vue, mounted in App.vue). */
export const asking = reactive<{ open: boolean; options: AskOptions; done: (name: string | null) => void }>({
  open: false,
  options: { title: '', label: '' },
  done: () => {},
})

/** Asks for a name in a small dialog; null when cancelled. Replaces window.prompt. */
export function ask(options: AskOptions): Promise<string | null> {
  asking.done(null)
  return new Promise((resolve) => {
    asking.options = options
    asking.done = (name) => {
      asking.done = () => {}
      asking.open = false
      resolve(name)
    }
    asking.open = true
  })
}
