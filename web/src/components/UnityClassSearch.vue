<script setup lang="ts">
import { ref, watch } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import InputText from 'openvue/inputtext'
import { unityApi, type UnityClassItem } from '../api/unity'
import { count } from '../format'
import { useDaemonStore } from '../stores/daemon'
import { useUnityStore } from '../stores/unity'

// The class search: classes listed by name once a name is typed (unfiltered, the list
// starts with compiler-made classes such as <>c and $Burst...).
defineProps<{ selected: number | null }>()
const emit = defineEmits<{ open: [index: number] }>()
const daemon = useDaemonStore()
const unity = useUnityStore()

const PAGE = 100
const query = ref('')
const all = ref(false)
const list = ref<UnityClassItem[]>([])
const total = ref(0)
const loading = ref(false)

async function search(more = false) {
  if (!unity.info) return
  if (!query.value.trim()) {
    list.value = []
    total.value = 0
    return
  }
  loading.value = true
  try {
    const r = await unity.call(() => unityApi.classes(query.value.trim(), all.value, more ? list.value.length : 0, PAGE), 'unity')
    if (r) {
      list.value = more ? [...list.value, ...r.items] : r.items
      total.value = r.total
    }
  } finally {
    loading.value = false
  }
}
defineExpose({ search })

let timer: ReturnType<typeof setTimeout> | undefined
watch([query, all], () => {
  clearTimeout(timer)
  timer = setTimeout(() => void search(), 250)
})
watch(
  () => daemon.proc?.pid,
  () => {
    list.value = []
    total.value = 0
  },
)
</script>

<template>
  <div class="row">
    <div class="field grow">
      <label for="un-q">Class</label>
      <InputText id="un-q" v-model="query" class="mono" placeholder="Name or Namespace.Name" autocomplete="off" spellcheck="false" />
    </div>
    <label class="check"><Checkbox v-model="all" binary /> Also classes not loaded yet</label>
  </div>
  <p class="muted small" role="status">
    <template v-if="!query.trim()">Type a class name to list matching classes, e.g. Player or Manager.</template>
    <template v-else>
      {{ count(total, 'class', 'classes') }}<template v-if="loading"> …</template>
    </template>
  </p>
  <div v-if="list.length" class="table-scroll list">
    <table class="ut">
      <tbody>
        <tr v-for="c in list" :key="c.index" :class="{ on: selected === c.index, off: !c.address }">
          <td>
            <button type="button" class="link mono" :disabled="!c.address" @click="emit('open', c.index)">
              {{ c.name }}
            </button>
          </td>
          <td class="mono muted small">{{ c.namespace }}</td>
          <td class="muted small">{{ c.address ? '' : 'not loaded' }}</td>
        </tr>
      </tbody>
    </table>
  </div>
  <Button
    v-if="list.length < total"
    :label="`Show more (${(total - list.length).toLocaleString()} left)`"
    size="small"
    text
    @click="search(true)"
  />
</template>

<style scoped>
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem 1rem;
  align-items: end;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.grow {
  flex: 1 1 16rem;
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.list {
  max-height: 18rem;
  overflow-y: auto;
}
.ut {
  width: 100%;
  border-collapse: collapse;
}
.ut td {
  text-align: left;
  padding: 0.25rem 0.5rem 0.25rem 0;
  border-bottom: 1px solid var(--p-content-border-color);
  vertical-align: top;
}
.ut tr.on td {
  background: var(--p-highlight-background);
}
.ut tr.off .link {
  color: var(--p-text-muted-color);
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
.link:disabled {
  cursor: default;
}
.small {
  font-size: var(--text-meta);
  margin: 0;
}
</style>
