<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Select from 'openvue/select'
import { api, type SavedFile, type SavedKind } from '../api'
import { useDaemonStore } from '../stores/daemon'
import { useSessionStore } from '../stores/session'

// The saved lists of the attached game on the Deck: save, load, delete, and copies on
// this device (download, upload).
const props = defineProps<{
  kind: SavedKind
  files: SavedFile[]
  /** Why saving is unavailable, if it is. */
  error: string
  /** Something to save: shows the save form. */
  canSave: boolean
  saveLabel: string
  /** Fills the save name when it changes (the list the current one came from). */
  suggest?: string | null
  loadLabel: string
  loadTitle: string
  disabled?: boolean
}>()
const emit = defineEmits<{ save: [name: string]; load: [name: string]; remove: [name: string]; uploaded: [] }>()
const session = useSessionStore()
const daemon = useDaemonStore()
const name = ref('')
const saveName = ref('')
const picker = ref<HTMLInputElement>()

const ID = `saved-${props.kind}`
const game = computed(() => daemon.proc?.name ?? '')

watch(
  () => props.suggest,
  (s) => {
    if (s) saveName.value = s
  },
)

async function download() {
  try {
    await api.downloadSaved(props.kind, name.value)
  } catch (e) {
    session.report(e)
  }
}

// "Game.exe run 1.json" (a download) is uploaded as "run 1".
function listName(file: string) {
  let n = file.replace(/\.(json|txt)$/i, '')
  const prefix = `${game.value} `
  if (n.startsWith(prefix)) n = n.slice(prefix.length)
  return n.replace(/[^A-Za-z0-9 _.-]/g, '_').replace(/^\.+/, '').slice(0, 64) || 'uploaded'
}

async function upload(e: Event) {
  const input = e.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file) return
  const n = listName(file.name)
  try {
    await api.uploadSaved(props.kind, n, file)
    name.value = n
    emit('uploaded')
  } catch (err) {
    session.report(err)
  }
}
</script>

<template>
  <form v-if="canSave" class="row" @submit.prevent="emit('save', saveName.trim())">
    <div class="field">
      <label :for="`${ID}-save`">{{ saveLabel }}</label>
      <InputText
        :id="`${ID}-save`"
        v-model="saveName"
        size="small"
        autocomplete="off"
        spellcheck="false"
        placeholder="name"
      />
    </div>
    <Button type="submit" label="Save" size="small" severity="secondary" :disabled="disabled || !saveName.trim()" />
  </form>
  <form v-if="game && !error" class="row" @submit.prevent="emit('load', name)">
    <div v-if="files.length" class="field">
      <label :for="ID">Saved for {{ game }}</label>
      <Select
        v-model="name"
        :input-id="ID"
        :options="files"
        option-label="name"
        option-value="name"
        placeholder="Pick a list"
        size="small"
        class="w-file"
      />
    </div>
    <template v-if="files.length">
      <Button
        type="submit"
        :label="loadLabel"
        size="small"
        severity="secondary"
        :disabled="disabled || !name"
        :title="loadTitle"
      />
      <Button
        type="button"
        label="Download"
        size="small"
        severity="secondary"
        text
        :disabled="!name"
        title="Save a copy on this device"
        @click="download"
      />
      <Button
        type="button"
        label="Delete"
        size="small"
        severity="danger"
        text
        :disabled="!name"
        @click="emit('remove', name), (name = '')"
      />
    </template>
    <Button
      type="button"
      label="Upload"
      size="small"
      severity="secondary"
      text
      title="Copy a list from this device to the Deck"
      @click="picker?.click()"
    />
    <input
      ref="picker"
      type="file"
      :accept="kind === 'watch' ? '.json,application/json' : '.txt,text/plain'"
      hidden
      @change="upload"
    />
  </form>
  <small v-if="game && error" class="muted">Saving is unavailable: {{ error }}</small>
</template>

<style scoped>
.row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.5rem;
  align-items: end;
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label {
  font-size: 0.85rem;
  color: var(--p-text-muted-color);
}
.w-file {
  min-width: 12rem;
}
</style>
