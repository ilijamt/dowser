<script setup lang="ts">
import { computed, ref } from 'vue'
import Button from 'openvue/button'
import Checkbox from 'openvue/checkbox'
import { useWatchStore } from '../stores/watch'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { count } from '../format'

// Cheat Engine tables in the address list's Saved lists popover. Auto Assembler scripts in a
// table become the list's scripts: never run on import, only when the user enables one.
const w = useWatchStore()
const { confirm } = useGuard()
const { busy, run } = usePending()
const picker = ref<HTMLInputElement>()
const importButton = ref<{ $el: HTMLElement } | null>(null)
const append = ref(false)

const lost = computed(() => {
  const n = w.items.length
  return n ? count(n, 'entry', 'entries') : ''
})

function picked(e: Event) {
  const input = e.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file) return
  const go = () => run('', () => w.importCt(file, append.value))
  const at = importButton.value?.$el ?? (e.currentTarget as HTMLElement)
  confirm(at, `Import ${file.name}? It replaces the address list (${lost.value}).`, 'Replace', go, !append.value && !!lost.value)
}
</script>

<template>
  <div class="ct" role="group" aria-labelledby="ct-label">
    <span id="ct-label" class="label">Cheat Engine tables (.CT)</span>
    <div class="row">
      <Button
        ref="importButton"
        type="button"
        label="Import Cheat Engine table…"
        size="small"
        severity="secondary"
        text
        :disabled="busy()"
        title="Entries, groups and pointers from a table; its scripts are kept, never run on import"
        @click="picker?.click()"
      />
      <Button
        type="button"
        label="Export as Cheat Engine table"
        size="small"
        severity="secondary"
        text
        :disabled="busy() || !(w.items.length || w.scripts.length || w.kept.length)"
        title="Save the address list as a .CT file Cheat Engine opens"
        @click="run('', w.exportCt)"
      />
    </div>
    <div v-if="w.items.length" class="check">
      <Checkbox v-model="append" input-id="ct-append" binary />
      <label for="ct-append">Import adds to the list instead of replacing it</label>
    </div>
    <input ref="picker" type="file" accept=".ct,.CT,.xml" hidden @change="picked" />
  </div>
</template>

<style scoped>
.ct {
  display: grid;
  gap: 0.4rem;
  border-top: 1px solid var(--p-content-border-color);
  padding-top: 0.6rem;
}
.label {
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.row,
.check {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  align-items: center;
}
.check label {
  font-size: var(--text-meta);
}
</style>
