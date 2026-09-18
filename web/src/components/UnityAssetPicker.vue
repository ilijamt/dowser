<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import Dialog from 'openvue/dialog'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import { errorText } from '../api'
import { unityApi, type GameAsset } from '../api/unity'
import { count } from '../format'

// Picks a game asset of one kind (a weapon, an item, ...) by name, from the asset engine
// that recognised the game. Lists only what the field can take. A click selects; Write
// changes the game, saying how many copies it reaches.
const props = defineProps<{
  kind: string
  field: string
  current: string | null
  currentName?: string | null
  /** Objects the write reaches (Every copy), when known. */
  copies?: number | null
  /** The button's word: Write (the default) changes the game; another (Use) only picks. */
  verb?: string
  /** For a field taking any asset (a bare id): the class of the asset it holds now,
   * whose kind is offered first. */
  like?: string | null
}>()
const open = defineModel<boolean>('open', { required: true })
const emit = defineEmits<{ pick: [asset: GameAsset] }>()

const q = ref('')
const items = ref<GameAsset[]>([])
const total = ref(0)
const engine = ref('')
const error = ref('')
const loading = ref(false)
// The asset clicked, which Write puts in the field.
const chosen = ref<GameAsset | null>(null)
// A field taking any asset lists those like the current one, until widened.
const narrow = ref(true)
const guess = computed(() => (!props.kind && props.like ? props.like : ''))
const kind = computed(() => props.kind || (narrow.value ? guess.value : ''))

async function load() {
  loading.value = true
  try {
    const r = await unityApi.assets(kind.value, q.value.trim())
    items.value = r.items
    total.value = r.total
    engine.value = r.engine
    error.value = ''
  } catch (e) {
    error.value = errorText(e)
  } finally {
    loading.value = false
  }
}

let timer: ReturnType<typeof setTimeout> | undefined
watch(q, () => {
  clearTimeout(timer)
  timer = setTimeout(() => void load(), 200)
})
watch(
  open,
  (o) => {
    if (!o) return
    q.value = ''
    chosen.value = null
    narrow.value = true
    void load()
  },
  { immediate: true },
)
watch(narrow, () => void load())

/** A kind as words: `ClassicWeaponData` is "classic weapon". */
const words = (k: string) =>
  k
    .replace(/Data$/, '')
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .toLowerCase()
const what = computed(() => (kind.value ? words(kind.value) : 'asset'))
const header = computed(() => `Choose ${/^[aeiou]/.test(what.value) ? 'an' : 'a'} ${what.value}`)
// The folder an asset sits in tells similar ones apart (Gifts, Hexes, Trinkets, ...); not
// shown when it only repeats the name (Weapons/Boomerang/_BoomerangWeapon).
function folder(a: GameAsset) {
  const f = a.path.split('/').slice(-2, -1)[0] ?? ''
  const n = a.name.toLowerCase().replace(/[^a-z0-9]/g, '')
  return n.includes(f.toLowerCase().replace(/[^a-z0-9]/g, '')) ? '' : f
}
// The current asset first, so it is seen without searching.
const shown = computed(() => {
  const i = items.value.findIndex((a) => a.id === props.current)
  if (i >= 0) return [items.value[i], ...items.value.slice(0, i), ...items.value.slice(i + 1)]
  // Past the first page: shown from what the field holds, unless a search left it out.
  if (props.current && props.currentName && !q.value.trim())
    return [{ id: props.current, name: props.currentName, path: '', class: props.like ?? '' }, ...items.value]
  return items.value
})

// Arrow keys move through the list, from the search field too.
const list = ref<HTMLElement | null>(null)
function arrow(ev: KeyboardEvent) {
  const items = [...(list.value?.querySelectorAll<HTMLElement>('.item') ?? [])]
  if (!items.length) return
  const i = items.indexOf(document.activeElement as HTMLElement)
  const j = ev.key === 'ArrowDown' ? Math.min(i + 1, items.length - 1) : i - 1
  ev.preventDefault()
  if (j < 0) document.getElementById('ap-q')?.focus()
  else items[j].focus()
}

const label = (a: GameAsset) => a.title ?? a.name
const writeLabel = computed(() => {
  const a = chosen.value
  const verb = props.verb ?? 'Write'
  if (!a) return verb
  const n = verb === 'Write' && props.copies && props.copies > 1 ? ` to ${props.copies} copies` : ''
  return `${verb} ${label(a)}${n}`
})
function write() {
  if (!chosen.value || chosen.value.id === props.current) return
  emit('pick', chosen.value)
  open.value = false
}
</script>

<template>
  <Dialog v-model:visible="open" modal :header="header" class="picker" :draggable="false">
    <div class="grid">
      <p class="small">
        For <span class="mono">{{ field }}</span>, now
        <span class="mono">{{ currentName ?? (current === '0' ? 'none' : current) }}</span>
      </p>
      <label for="ap-q" class="muted small">Name or folder</label>
      <InputText id="ap-q" v-model="q" autofocus autocomplete="off" spellcheck="false" placeholder="Search" @keydown.down="arrow" />
      <label v-if="guess" class="check small">
        <Checkbox v-model="narrow" binary /> Only {{ words(guess) }} assets, like the current one
      </label>
      <p class="muted small" role="status">
        {{ count(total, 'asset') }}<template v-if="engine"> · {{ engine }}</template
        ><template v-if="loading"> …</template>
      </p>
      <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>
      <ul ref="list" class="list" :aria-label="header" @keydown.down="arrow" @keydown.up="arrow">
        <li v-for="a in shown" :key="a.id">
          <button
            type="button"
            class="item"
            :class="{ on: a.id === current, chosen: a.id === chosen?.id }"
            :aria-current="a.id === current ? 'true' : undefined"
            :aria-pressed="a.id === chosen?.id"
            @click="chosen = a"
            @dblclick="write()"
          >
            <span class="what">
              <template v-if="a.title">
                <span>{{ a.title }}</span> <span class="mono muted small">{{ a.name }}</span>
              </template>
              <span v-else class="mono">{{ a.name }}</span>
              <span v-if="a.text" class="muted small desc">{{ a.text }}</span>
            </span>
            <span class="meta muted small">
              <span>{{ a.id === current ? 'current' : folder(a) }}</span>
              <!-- The class and id tell apart assets with the same title (a set and a weapon). -->
              <span class="mono">{{ a.class || 'not loaded' }}</span>
              <span class="mono id">{{ a.id }}</span>
            </span>
          </button>
        </li>
      </ul>
      <p v-if="items.length < total" class="muted small">The first {{ items.length }}; type to narrow it down.</p>
      <div class="buttons">
        <Button type="button" label="Cancel" severity="secondary" text @click="open = false" />
        <Button type="button" :label="writeLabel" :disabled="!chosen || chosen.id === current" @click="write()" />
      </div>
    </div>
  </Dialog>
</template>

<style scoped>
.grid {
  display: grid;
  gap: 0.4rem;
  width: min(30rem, calc(100vw - 4rem));
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
.list {
  list-style: none;
  margin: 0;
  padding: 0;
  max-height: min(24rem, 55vh);
  overflow-y: auto;
  border: 1px solid var(--p-content-border-color);
  border-radius: var(--p-content-border-radius);
}
.item {
  display: flex;
  justify-content: space-between;
  gap: 1rem;
  width: 100%;
  padding: 0.35rem 0.6rem;
  background: none;
  border: 0;
  border-bottom: 1px solid var(--p-content-border-color);
  font: inherit;
  color: inherit;
  text-align: left;
  cursor: pointer;
}
.item:hover,
.item:focus-visible {
  background: var(--p-highlight-background);
}
.what {
  display: grid;
  min-width: 0;
}
.desc {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.meta {
  display: grid;
  justify-items: end;
  text-align: right;
  flex-shrink: 0;
  max-width: 45%;
  overflow-wrap: anywhere;
}
.id {
  opacity: 0.8;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.item.on {
  font-weight: 600;
}
.item.chosen {
  background: var(--p-highlight-background);
  color: var(--p-highlight-color);
}
.buttons {
  display: flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 0.5rem;
}
@media (pointer: coarse) {
  .item {
    min-height: 40px;
  }
}
</style>
