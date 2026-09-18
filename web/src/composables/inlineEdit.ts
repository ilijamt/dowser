import { ref, type Ref } from 'vue'
import { backTo } from './focus'

export interface InlineEditOptions<K> {
  /** Holds the cells (`data-edit="<key>"`) the focus goes back to after Enter or Esc. */
  root: () => HTMLElement | null | undefined
  /**
   * Stores the typed text. Returning false keeps the field open with it (a failed write);
   * while it runs, leaving the field does not drop the edit.
   */
  commit: (key: K, text: string) => unknown
  /**
   * Leaving the field: 'cancel' (default) drops the edit, since a value written to the live
   * game should take Enter; 'commit' keeps it (dowser's own text, such as a description).
   */
  blur?: 'cancel' | 'commit'
  /** Where the focus goes after Enter or Esc, instead of the key's cell. */
  back?: (key: K) => void
}

/**
 * An in-place editor: a cell that becomes a field on click, Enter or F2. Enter commits, Esc
 * drops the edit (and stops there, so it does not also stop a job); either way the focus goes
 * back to the cell. The field takes `v-focus-select`, `v-model="draft"`, `@keydown="onKeydown"`
 * and `@blur="onBlur(key)"`.
 */
export function useInlineEdit<K extends string | number>(o: InlineEditOptions<K>) {
  const editing = ref(null) as Ref<K | null>
  const draft = ref('')
  const pending = ref(false)

  function start(key: K, text: string) {
    editing.value = key
    draft.value = text
  }

  function close(refocus: boolean) {
    const k = editing.value
    editing.value = null
    if (refocus && k !== null) (o.back ?? ((x: K) => backTo(o.root(), x)))(k)
  }

  async function commit(refocus = true) {
    const k = editing.value
    if (k === null || pending.value) return
    pending.value = true
    let ok: unknown
    try {
      ok = await o.commit(k, draft.value)
    } finally {
      pending.value = false
    }
    if (ok !== false && editing.value === k) close(refocus)
  }

  const cancel = () => close(true)

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Enter' && !e.isComposing && !e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey) {
      e.preventDefault()
      void commit()
    } else if (e.key === 'Escape') {
      e.preventDefault()
      e.stopPropagation()
      cancel()
    }
  }

  // A blur from a field already closed (another cell opened meanwhile) changes nothing.
  function onBlur(key: K) {
    if (editing.value !== key || pending.value) return
    if (o.blur === 'commit') void commit(false)
    else editing.value = null
  }

  return { editing, draft, pending, start, commit, cancel, onKeydown, onBlur }
}
