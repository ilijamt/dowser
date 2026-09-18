<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import type { BrowseField, BrowseView, GameAsset, ListAction } from '../api/unity'
import { vFocusSelect } from '../composables/focus'
import { useInlineEdit } from '../composables/inlineEdit'
import { addPath, fieldStep, listFull, listLast, type ListItem } from '../unityPath'
import BrowseListActions from './BrowseListActions.vue'
import UnityAssetPicker from './UnityAssetPicker.vue'

// The fields of what the browser shows: numbers and enums edited in place (Enter writes, Esc
// cancels), assets through the picker, an engine list's `[i]` rows with the list editor.
const props = defineProps<{
  view: BrowseView
  path: string
  title: string
  /** "Enter writes N copies", said under a value being typed. */
  reach: string
  /** Objects a write reaches (for the asset picker's button). */
  copies: number | null
  busy: (tag: string) => boolean
  /** Writes typed text at `p`; false keeps the field open (a failed or refused write). */
  save: (tag: string, p: string, text: string, old: string | null, label: string, f?: Pick<BrowseField, 'fixed' | 'boolean'>) => Promise<boolean>
  /** Writes an asset id. */
  writeAsset: (f: BrowseField, a: GameAsset) => Promise<unknown>
}>()
const emit = defineEmits<{ into: [step: string]; list: [action: ListAction, index: number, to: number] }>()

// Fields in memory order by default, as the memory viewer and Cheat Engine's dissector show
// them; by name on request. A collection's `[i]` rows keep their order.
const order = ref<'offset' | 'name'>('offset')
const offsetOf = (f: BrowseField) => (/^0x[0-9a-f]+$/i.test(f.offset) ? BigInt(f.offset) : null)
const sorted = computed(() => !props.view.fields.some((f) => f.name.startsWith('[')))
const fields = computed(() => {
  const fs = props.view.fields
  if (!sorted.value) return fs
  const by =
    order.value === 'name'
      ? (a: BrowseField, b: BrowseField) => a.name.localeCompare(b.name)
      : (a: BrowseField, b: BrowseField) => {
          const x = offsetOf(a)
          const y = offsetOf(b)
          // Engine members without an offset (a component's collections) after the fields.
          return x === null ? (y === null ? 0 : 1) : y === null ? -1 : x < y ? -1 : x > y ? 1 : 0
        }
  return [...fs].sort(by)
})

const root = ref<HTMLElement | null>(null)
const edit = useInlineEdit<string>({
  root: () => root.value,
  commit(name, text) {
    const f = props.view.fields.find((x) => x.name === name)
    if (!f) return
    return props.save(`w${name}`, props.path + fieldStep(f), text, f.value, name, f)
  },
})
const { editing, draft } = edit
const editable = (f: BrowseField) => f.value !== null && !!(f.valueType || f.fixed || f.boolean || f.choices.length)
const listId = (name: string) => `ub-c-${name.replace(/\W/g, '_')}`

const picker = ref<BrowseField | null>(null)
const pickerOpen = ref(false)
function openPicker(f: BrowseField) {
  picker.value = f
  pickerOpen.value = true
}
async function pick(a: GameAsset) {
  if (picker.value) await props.writeAsset(picker.value, a)
}

/** An engine's list shows its elements as `[i]` field rows (numbers and assets edit in
 * place); the list editor acts on those too. */
function fieldItem(f: BrowseField): ListItem | null {
  if (props.view.kind !== 'list') return null
  const m = /^\[(\d+)\]$/.exec(f.name)
  if (!m) return null
  return { index: Number(m[1]), text: f.asset?.title ?? f.asset?.name ?? f.value ?? f.points ?? '' }
}
const last = computed(() => listLast(props.view))
const full = computed(() => listFull(props.view))
</script>

<template>
  <div ref="root" class="table-scroll">
    <table class="ut ft">
      <!-- Fixed widths, so a long name or type shortens instead of pushing the value and
           the actions out of the card (the full type in its tooltip). -->
      <colgroup>
        <col class="w-off" />
        <col class="w-nm" />
        <col class="w-ty" />
        <col />
        <col class="w-acts" />
      </colgroup>
      <thead>
        <tr>
          <th v-for="c in ['offset', 'name'] as const" :key="c" scope="col" :aria-sort="sorted && order === c ? 'ascending' : undefined">
            <button v-if="sorted" type="button" class="sort" :title="`Order by ${c}`" @click="order = c">
              {{ c === 'offset' ? 'Offset' : 'Name' }}<span v-if="order === c" aria-hidden="true"> ▴</span>
            </button>
            <template v-else>{{ c === 'offset' ? 'Offset' : 'Name' }}</template>
          </th>
          <th scope="col">Type</th>
          <th scope="col">Value</th>
          <th scope="col"><span class="sr-only">Actions</span></th>
        </tr>
      </thead>
      <tbody>
        <tr v-for="f in fields" :key="f.name">
          <td class="mono muted off">{{ f.offset }}</td>
          <td class="mono nm">
            <button v-if="f.open" type="button" class="link" @click="emit('into', fieldStep(f))">{{ f.name }}</button>
            <template v-else>{{ f.name }}</template>
          </td>
          <td class="mono muted ty" :title="f.type">{{ f.type }}</td>
          <td class="mono val">
            <template v-if="f.asset">
              <span :title="f.asset.id ?? ''">
                <template v-if="f.asset.title">
                  <span class="sans">{{ f.asset.title }}</span>
                  <span v-if="f.asset.name !== f.asset.title" class="muted aname">{{ f.asset.name }}</span>
                </template>
                <template v-else>{{ f.asset.name ?? (f.asset.id === '0' ? 'none' : f.asset.id) }}</template>
              </span>
            </template>
            <template v-else-if="editable(f)">
              <span v-if="editing === f.name" class="editor">
                <InputText
                  v-model="draft"
                  class="mono w-val"
                  size="small"
                  v-focus-select
                  :list="f.choices.length ? listId(f.name) : undefined"
                  :aria-label="`New value of ${f.name}`"
                  @keydown="edit.onKeydown"
                  @blur="edit.onBlur(f.name)"
                />
                <span v-if="reach" class="muted small reach">{{ reach }}</span>
              </span>
              <button
                v-else
                type="button"
                :data-edit="f.name"
                class="cell mono"
                :aria-label="`Edit ${f.name}: ${f.value}`"
                :disabled="busy(`w${f.name}`)"
                @click="edit.start(f.name, f.value ?? '')"
              >
                {{ f.value }}
              </button>
              <datalist v-if="f.choices.length" :id="listId(f.name)">
                <option v-for="c in f.choices" :key="c.name" :value="c.name" />
              </datalist>
            </template>
            <template v-else-if="f.points !== null">{{ f.points }}</template>
            <template v-else-if="f.value !== null">{{ f.value }}</template>
            <!-- A struct with no numbers or assets to sum up (a fixed buffer), or a value
                 that could not be read. -->
            <span v-else class="muted">{{ f.open ? 'struct' : '?' }}</span>
          </td>
          <td class="acts">
            <Button
              v-if="f.asset && f.asset.id !== null"
              label="Change"
              size="small"
              text
              :aria-label="`Change ${f.name}: ${f.asset.name ?? f.asset.id}`"
              :disabled="busy(`a${f.name}`)"
              @click="openPicker(f)"
            />
            <template v-for="e in [fieldItem(f)]" :key="f.name">
              <BrowseListActions v-if="e" :item="e" :last="last" :full="full" :busy="busy" @edit="(a, i, to) => emit('list', a, i, to)" />
            </template>
            <Button
              v-if="f.valueType"
              label="Add to list"
              size="small"
              text
              :aria-label="`Add to list: ${f.name}`"
              @click="addPath(path + fieldStep(f), f.valueType, `${title}${fieldStep(f)}`)"
            />
          </td>
        </tr>
      </tbody>
    </table>
    <UnityAssetPicker
      v-if="picker?.asset"
      v-model:open="pickerOpen"
      :kind="picker.asset.kind"
      :field="picker.name"
      :current="picker.asset.id"
      :current-name="picker.asset.title ?? picker.asset.name"
      :like="picker.asset.class"
      :copies="copies"
      @pick="pick"
    />
  </div>
</template>

<style scoped>
/* An asset's name in the game's own text, in a monospace cell. */
.sans {
  font-family: system-ui, sans-serif;
}
/* The asset's own name after the game's title for it. */
.aname {
  margin-inline-start: 0.5em;
}
/* The input with "Enter writes N copies" under it, on one line. */
.editor {
  display: inline-flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 0.15rem;
}
.reach {
  white-space: nowrap;
}
.cell {
  background: none;
  border: 0;
  padding: 0.25rem 0;
  font: inherit;
  color: inherit;
  cursor: text;
  min-width: 3rem;
  text-align: left;
}
.cell:hover {
  text-decoration: underline dotted;
}
.w-val {
  width: 9rem;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
.ut {
  width: 100%;
  border-collapse: collapse;
}
.ut th,
.ut td {
  text-align: left;
  padding: 0.25rem 0.5rem 0.25rem 0;
  border-bottom: 1px solid var(--p-content-border-color);
  vertical-align: top;
}
/* Every row's actions end at the same edge, Add to list last, so they line up; a list
   element's several buttons wrap within the column. */
.ft .acts {
  text-align: right;
  white-space: normal;
}
.ft {
  table-layout: fixed;
}
.w-off {
  width: 4.5rem;
}
.w-nm {
  width: 24%;
}
.w-ty {
  width: 20%;
}
.w-acts {
  width: 12rem;
}
.ft .nm {
  overflow-wrap: anywhere;
}
.ft .ty {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.ft .val {
  overflow-wrap: anywhere;
}
.sort {
  white-space: nowrap;
  border: 0;
  padding: 0;
  background: none;
  color: inherit;
  font: inherit;
  cursor: pointer;
}
.link {
  background: none;
  border: 0;
  padding: 0;
  font: inherit;
  color: var(--p-primary-color);
  cursor: pointer;
  text-align: left;
}
.sr-only {
  position: absolute;
  width: 1px;
  height: 1px;
  overflow: hidden;
  clip-path: inset(50%);
}
/* Narrow (a phone, or the docked pane): a field on two lines, its value and Add to list on
   the second, so neither needs a sideways scroll. */
@container browse (max-width: 56rem) {
  .ft thead,
  .ft colgroup {
    display: none;
  }
  .ft,
  .ft tbody {
    display: block;
  }
  .ft tr {
    display: grid;
    grid-template-columns: max-content minmax(0, max-content) minmax(0, 1fr) auto;
    grid-template-areas: 'off nm ty ty' 'val val val acts';
    column-gap: 0.5rem;
    align-items: baseline;
    padding: 0.25rem 0;
    border-bottom: 1px solid var(--p-content-border-color);
  }
  .ft td {
    padding: 0;
    border: 0;
    min-width: 0;
    overflow-wrap: break-word;
  }
  .ft .off {
    grid-area: off;
  }
  .ft .nm {
    grid-area: nm;
  }
  .ft .nm .link {
    overflow-wrap: anywhere;
  }
  .ft .ty {
    grid-area: ty;
    text-align: right;
  }
  .ft .val {
    grid-area: val;
  }
  .ft .acts {
    grid-area: acts;
    justify-self: end;
  }
}
@media (pointer: coarse) {
  .link {
    min-height: 40px;
  }
}
</style>
