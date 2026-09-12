<script setup lang="ts">
import { ref } from 'vue'
import Button from 'openvue/button'
import Select from 'openvue/select'
import { api, type SavedFile, type SavedKind } from '../api'
import { useSessionStore } from '../stores/session'

// The saved lists of the attached game on the Deck: load, delete, and copies on this
// device (download, upload).
const props = defineProps<{
  kind: SavedKind
  files: SavedFile[]
  game: string
  loadLabel: string
  loadTitle: string
  disabled?: boolean
}>()
const emit = defineEmits<{ load: [name: string]; remove: [name: string]; uploaded: [] }>()
const session = useSessionStore()
const name = ref('')
const picker = ref<HTMLInputElement>()

const ID = `saved-${props.kind}`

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
  const game = `${props.game} `
  if (n.startsWith(game)) n = n.slice(game.length)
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
  <form class="row" @submit.prevent="emit('load', name)">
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
