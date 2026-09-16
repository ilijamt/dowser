<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Dialog from 'openvue/dialog'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import { api, errorText, type GameAsset } from '../api'

// Picks a game asset of one kind (a weapon, an item, ...) by name, from the asset engine
// that recognised the game. Lists only what the field can take.
const props = defineProps<{ kind: string; field: string; current: string | null; currentName?: string | null }>()
const open = defineModel<boolean>('open', { required: true })
const emit = defineEmits<{ pick: [asset: GameAsset] }>()

const q = ref('')
const items = ref<GameAsset[]>([])
const total = ref(0)
const engine = ref('')
const error = ref('')
const loading = ref(false)

async function load() {
  loading.value = true
  try {
    const r = await api.unityAssets(props.kind, q.value.trim())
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
    void load()
  },
  { immediate: true },
)

const what = computed(() => (props.kind ? props.kind.replace(/Data$/, '').toLowerCase() : 'asset'))
const header = computed(() => `Choose a ${what.value}`)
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
    return [{ id: props.current, name: props.currentName, path: '', class: '' }, ...items.value]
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

function pick(a: GameAsset) {
  emit('pick', a)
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
      <p class="muted small" role="status">
        {{ total.toLocaleString() }} {{ total === 1 ? 'asset' : 'assets' }}<template v-if="engine"> · {{ engine }}</template
        ><template v-if="loading"> …</template>
      </p>
      <Message v-if="error" severity="error" :closable="false">{{ error }}</Message>
      <ul ref="list" class="list" :aria-label="header" @keydown.down="arrow" @keydown.up="arrow">
        <li v-for="a in shown" :key="a.id">
          <button
            type="button"
            class="item"
            :class="{ on: a.id === current }"
            :aria-current="a.id === current ? 'true' : undefined"
            @click="pick(a)"
          >
            <span class="what">
              <template v-if="a.title">
                <span>{{ a.title }}</span> <span class="mono muted small">{{ a.name }}</span>
              </template>
              <span v-else class="mono">{{ a.name }}</span>
              <span v-if="a.text" class="muted small desc">{{ a.text }}</span>
            </span>
            <span class="muted small">{{ a.id === current ? 'current' : folder(a) }}</span>
          </button>
        </li>
      </ul>
      <p v-if="items.length < total" class="muted small">The first {{ items.length }}; type to narrow it down.</p>
      <div class="buttons">
        <Button type="button" label="Cancel" severity="secondary" text @click="open = false" />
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
.item.on {
  font-weight: 600;
}
.buttons {
  display: flex;
  justify-content: flex-end;
}
@media (pointer: coarse) {
  .item {
    min-height: 40px;
  }
}
</style>
