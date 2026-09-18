// Named paths as the Unity browser builds them (`Class::field.field[0]`, `@asset.field`, `$var.field`).
import type { ValueType } from './api'
import type { BrowseElement, BrowseField, BrowseView } from './api/unity'
import { addToList } from './actions'
import { useWatchStore } from './stores/watch'

/** The step to a field: a collection's elements shown as fields are named `[i]`, an index step. */
export const fieldStep = (f: Pick<BrowseField, 'name'>) => (f.name.startsWith('[') ? f.name : `.${f.name}`)

/** A path's prefixes, root first, for the breadcrumbs. */
export function crumbsOf(p: string): { label: string; path: string }[] {
  const root = p.startsWith('$') ? /^\$[A-Za-z_]\w*/.exec(p) : p.startsWith('@') ? /^@[^.[]+/.exec(p) : /^.*?::[^.[]+/.exec(p)
  if (!root) return [{ label: p, path: p }]
  const out = [{ label: root[0], path: root[0] }]
  let i = root[0].length
  while (i < p.length) {
    const end = p[i] === '[' ? p.indexOf(']', i) + 1 || p.length : nextStep(p, i + 1)
    out.push({ label: p.slice(i, end), path: p.slice(0, end) })
    i = end
  }
  return out
}
function nextStep(p: string, from: number) {
  const m = /[.[]/.exec(p.slice(from))
  return m ? from + m.index : p.length
}

/** A runtime class as C# names it: no namespace, no generic arity (`List\`1` is `List`). */
export const shortClass = (c: string) => (c.split('.').at(-1) ?? c).replace(/`\d+$/, '')

/** A list element the list editor acts on: its index and what it shows. */
export type ListItem = Pick<BrowseElement, 'index' | 'text'>

/** The list editor's limits for a view: its last index, and whether it is full. */
export const listLast = (v: BrowseView) => (v.length ?? v.elements.length) - 1
export const listFull = (v: BrowseView) => v.capacity !== null && v.length === v.capacity

/** Adds a path to the address list, labelled `label` unless the entry already has one. */
export async function addPath(p: string, type: ValueType, label: string) {
  const w = useWatchStore()
  await addToList(p, type)
  const added = w.items.at(-1)
  if (added && !added.label) await w.patch(added.id, { label: label.slice(0, 64) })
}
