import { computed, ref } from 'vue'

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
  // Groups made with "New group" live here until an entry is moved into them.
  const pending = ref<string[]>([])
  const collapsed = ref(new Set<string>(JSON.parse(localStorage.getItem(COLLAPSED_KEY) ?? '[]') as string[]))

  const sections = computed<Section<T>[]>(() => {
    const map = new Map<string, T[]>()
    for (const it of items()) {
      const list = map.get(it.group)
      if (list) list.push(it)
      else map.set(it.group, [it])
    }
    for (const g of pending.value) if (!map.has(g)) map.set(g, [])
    // Ungrouped entries need a section to be dropped into once groups exist.
    if (map.size && !map.has('') && [...map.keys()].some(Boolean)) map.set('', [])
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

  function askName(title: string, current = ''): string | null {
    const n = window.prompt(title, current)?.trim()
    if (!n) return null
    if (n.length > 32) {
      window.alert('Group names are at most 32 characters.')
      return null
    }
    return n
  }

  function newGroup() {
    const n = askName('Name of the new group')
    if (n && !sections.value.some((s) => s.name === n)) pending.value = [...pending.value, n]
  }

  function setGroup(from: string, to: string) {
    pending.value = pending.value.filter((g) => g !== from)
    if (to && !items().some((it) => it.group === from)) pending.value = [...pending.value, to]
    void arrange(items().map((it) => (it.group === from ? { ...it, group: to } : it)))
  }

  function renameGroup(name: string) {
    const n = askName('Rename the group', name)
    if (n && n !== name) setGroup(name, n)
  }

  // Not from inside a field or button, so text in the inputs can still be selected.
  const drag = ref<Drag | null>(null)
  const over = ref<{ key: string; after: boolean } | null>(null)

  function arm(e: MouseEvent) {
    const t = e.target as HTMLElement
    ;(e.currentTarget as HTMLElement).draggable = !t.closest('input, textarea, select, button, a, [role="switch"]')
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

  /** Alt+Up/Down: moves the entry within its group. */
  function nudge(e: KeyboardEvent, it: T, by: number) {
    e.preventDefault()
    const list = [...items()]
    const i = list.findIndex((x) => x.id === it.id)
    let j = i + by
    while (list[j] && list[j].group !== it.group) j += by
    if (!list[j]) return
    list.splice(i, 1)
    list.splice(j, 0, it)
    void arrange(list)
  }

  return {
    sections, grouped, collapsed, shown, toggle, newGroup, setGroup, renameGroup,
    arm, start, hover, leave, end, drop, marker, nudge,
  }
}
