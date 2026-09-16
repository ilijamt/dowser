import { computed, ref, watch } from 'vue'
import { ask } from './ask'

interface Grouped {
  id: number
  /** The group's name; empty for none. */
  group: string
}

export interface Section<T> {
  name: string
  items: T[]
}

/** What is being dragged: a whole row, or a group by its header. */
export type Drag = { kind: 'row'; id: number } | { kind: 'group'; name: string }

const COLLAPSED_KEY = 'dowser.collapsedGroups'

/**
 * Groups of a list (a name on each entry), shown as a section per group in the order they
 * first appear, with drag and drop and Alt+Up/Down to reorder. `arrange` stores a new order
 * (and changed groups).
 */
export function useGroupedDrag<T extends Grouped>(items: () => T[], arrange: (next: T[]) => unknown) {
  // Groups made with "New group" live here, empty, until an entry is put in them; after that
  // a group lasts as long as its entries do.
  const pending = ref<string[]>([])
  watch(
    () => new Set(items().map((it) => it.group)),
    (used) => {
      if (pending.value.some((g) => used.has(g))) pending.value = pending.value.filter((g) => !used.has(g))
    },
  )
  const collapsed = ref(new Set<string>(JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? '[]') as string[]))

  const sections = computed<Section<T>[]>(() => {
    const map = new Map<string, T[]>()
    for (const it of items()) {
      const list = map.get(it.group)
      if (list) list.push(it)
      else map.set(it.group, [it])
    }
    for (const g of pending.value) if (!map.has(g)) map.set(g, [])
    // Grouped entries need a section to be dropped out into.
    if (items().length && !map.has('') && [...map.keys()].some(Boolean)) map.set('', [])
    return [...map].map(([name, items]) => ({ name, items }))
  })
  const grouped = computed(() => sections.value.some((s) => s.name))
  const shown = (s: Section<T>) => !grouped.value || !collapsed.value.has(s.name)

  function toggle(name: string) {
    const c = new Set(collapsed.value)
    if (!c.delete(name)) c.add(name)
    collapsed.value = c
    localStorage.setItem(COLLAPSED_KEY, JSON.stringify([...c]))
  }

  const askName = (title: string, ok: string, value = '') =>
    ask({ title, label: 'Group name', value, ok, maxlength: 32 })

  async function newGroup() {
    const n = await askName('New group', 'Add group')
    if (n && !sections.value.some((s) => s.name === n)) pending.value = [...pending.value, n]
  }

  function setGroup(from: string, to: string) {
    pending.value = pending.value.filter((g) => g !== from)
    if (to && !items().some((it) => it.group === from)) pending.value = [...pending.value, to]
    void arrange(items().map((it) => (it.group === from ? { ...it, group: to } : it)))
  }

  async function renameGroup(name: string) {
    const n = await askName(`Rename ${name}`, 'Rename', name)
    if (n && n !== name) setGroup(name, n)
  }

  // Not from inside a field or button, so text in the inputs can still be selected.
  const drag = ref<Drag | null>(null)
  const over = ref<{ key: string; after: boolean } | null>(null)

  function arm(e: MouseEvent) {
    const t = e.target as HTMLElement
    // `data-drag`: text that edits on click (a description), which a drag may still start from.
    ;(e.currentTarget as HTMLElement).draggable = !t.closest('input, textarea, select, button:not([data-drag]), a, [role="switch"]')
  }

  function start(e: DragEvent, d: Drag) {
    drag.value = d
    if (e.dataTransfer) {
      e.dataTransfer.effectAllowed = 'move'
      e.dataTransfer.setData('text/plain', d.kind === 'row' ? String(d.id) : d.name)
    }
  }

  function hover(e: DragEvent, key: string) {
    if (!drag.value) return
    e.preventDefault()
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect()
    over.value = { key, after: e.clientY > r.top + r.height / 2 }
  }

  function end() {
    drag.value = null
    over.value = null
  }

  const leave = () => (over.value = null)

  const marker = (key: string) =>
    over.value?.key === key ? (over.value.after ? 'drop-after' : 'drop-before') : undefined

  function drop(target: { section: string; id?: number }) {
    const d = drag.value
    const after = over.value?.after ?? false
    end()
    if (!d) return
    const secs = sections.value.map((s) => ({ name: s.name, items: [...s.items] }))
    if (d.kind === 'row') {
      const from = secs.find((s) => s.items.some((it) => it.id === d.id))
      if (!from || d.id === target.id) return
      const i = from.items.findIndex((it) => it.id === d.id)
      const [moved] = from.items.splice(i, 1)
      const to = secs.find((s) => s.name === target.section)
      if (!to) return
      const at = target.id === undefined ? 0 : to.items.findIndex((it) => it.id === target.id) + (after ? 1 : 0)
      to.items.splice(at, 0, { ...moved, group: to.name })
      pending.value = pending.value.filter((g) => g !== to.name)
    } else {
      if (d.name === target.section) return
      const i = secs.findIndex((s) => s.name === d.name)
      const [moved] = secs.splice(i, 1)
      const j = secs.findIndex((s) => s.name === target.section)
      secs.splice(j + (j >= i ? 1 : 0), 0, moved)
    }
    void arrange(secs.flatMap((s) => s.items))
  }

  // The neighbour in the same group `by` steps away, or -1; groups show in first-seen order,
  // so entries of other groups in between are skipped.
  function neighbour(list: T[], i: number, by: number) {
    // The entry may be gone already (the menu outlives a Remove).
    if (i < 0) return -1
    let j = i + by
    while (list[j] && list[j].group !== list[i].group) j += by
    return list[j] ? j : -1
  }
  const canMove = (it: T, by: number) => {
    const list = items()
    return neighbour(list, list.findIndex((x) => x.id === it.id), by) >= 0
  }

  /** Moves the entry within its group: Alt+Up/Down, and Move up/down in the row menu (touch). */
  function move(it: T, by: number) {
    const list = [...items()]
    const i = list.findIndex((x) => x.id === it.id)
    const j = neighbour(list, i, by)
    if (j < 0) return
    list.splice(i, 1)
    list.splice(j, 0, it)
    void arrange(list)
  }

  function nudge(e: KeyboardEvent, it: T, by: number) {
    e.preventDefault()
    move(it, by)
  }

  /** The row menu's Move to group, the touch path for dragging a row onto a group. */
  async function moveToGroup(it: T, name: string) {
    const groups = sections.value.map((s) => s.name).filter(Boolean)
    const n = await ask({
      title: `Move ${name} to a group`,
      label: 'Group name',
      value: it.group,
      ok: 'Move',
      maxlength: 32,
      empty: true,
      suggestions: groups,
      hint: 'A new name makes a new group; empty takes it out of its group.',
    })
    if (n === null || n === it.group) return
    const list = items().filter((x) => x.id !== it.id)
    // At the end of its new group; a new group starts where the entry was.
    let last = -1
    list.forEach((x, i) => x.group === n && (last = i))
    const at = last >= 0 ? last + 1 : items().findIndex((x) => x.id === it.id)
    list.splice(at, 0, { ...it, group: n })
    pending.value = pending.value.filter((g) => g !== n)
    void arrange(list)
  }

  return {
    sections, grouped, collapsed, shown, toggle, newGroup, setGroup, renameGroup,
    arm, start, hover, leave, end, drop, marker, nudge, move, canMove, moveToGroup,
  }
}
