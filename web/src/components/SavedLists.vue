<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Popover from 'openvue/popover'
import Select from 'openvue/select'
import type { SavedKind } from '../api'
import { useDaemonStore } from '../stores/daemon'
import { useGuard } from '../composables/guard'
import { refocus } from '../composables/refocus'
import type { SavedLists } from '../composables/savedFiles'

// The saved lists of the attached game on the Deck behind one "Saved lists" button: save,
// load, delete, and copies on this device (download, upload). The default slot adds more
// list actions (the pointer scan's compare).
const props = defineProps<{
  /** The store's saved lists of one kind (`useSavedFiles`). */
  lists: SavedLists
  /** Something to save: shows the save form. */
  canSave: boolean
  saveLabel: string
  loadLabel: string
  loadTitle: string
  disabled?: boolean
  /** What loading replaces, to confirm first; empty loads at once. */
  replaces?: string
}>()
const daemon = useDaemonStore()
const name = ref('')
const saveName = ref('')
const picker = ref<HTMLInputElement>()
const pop = ref<InstanceType<typeof Popover> | null>(null)
const open = ref(false)

const ID = `saved-${props.lists.kind}`
const ACCEPT: Record<SavedKind, string> = {
  watch: '.json,application/json',
  pointers: '.txt,text/plain',
  scans: '.scan',
}
const game = computed(() => daemon.proc?.name ?? '')

// The list this one was last loaded from or saved to; "Save to" puts it back there in one step.
const resave = computed(() => {
  const c = props.lists.current
  return props.lists.files.some((f) => f.name === c) ? c : ''
})
watch(
  () => props.lists.current,
  (c) => {
    if (c) saveName.value = c
  },
  { immediate: true },
)

const { confirm } = useGuard()

function store(n: string) {
  void props.lists.save(n)
  pop.value?.hide()
}

// A name typed over an existing list asks first.
function save(e: SubmitEvent) {
  const n = saveName.value.trim()
  const at = e.submitter ?? (e.currentTarget as HTMLElement)
  confirm(at, `Replace the saved list ${n}?`, 'Replace', () => store(n), props.lists.files.some((f) => f.name === n))
}

function load(e: SubmitEvent) {
  const n = name.value
  const at = e.submitter ?? (e.currentTarget as HTMLElement)
  confirm(
    at,
    `Load ${n}? It replaces ${props.replaces}.`,
    props.loadLabel,
    () => {
      void props.lists.load(n)
      pop.value?.hide()
    },
    !!props.replaces,
  )
}

// Delete turns disabled once its list is gone, and the whole form goes with the last list:
// focus moves to the list picker, else to Upload, else (the popover closed) to its button.
const uploadButton = ref<{ $el: HTMLElement } | null>(null)
const opener = ref<{ $el: HTMLElement } | null>(null)
let deleting = false
const afterDelete = () => refocus([document.getElementById(ID), uploadButton.value?.$el, opener.value?.$el], '.p-confirmpopup')
watch(
  () => props.lists.files.length,
  () => {
    if (deleting) afterDelete()
    deleting = false
  },
  { flush: 'post' },
)

// A confirm asked from inside the popover (Delete, Load) renders outside it, so OpenVue takes a
// click or Esc there for one outside the popover and closes it too. Marking the click as the
// popover's own (its `selfClick` flag) and keeping Esc from its document listener keeps it open.
const inConfirm = (e: Event) => e.target instanceof Element && !!e.target.closest('.p-confirmpopup')
function keepOnClick(e: MouseEvent) {
  if (inConfirm(e) && pop.value) (pop.value as unknown as { selfClick: boolean }).selfClick = true
}
function keepOnEsc(e: KeyboardEvent) {
  if (e.key === 'Escape' && inConfirm(e)) e.stopImmediatePropagation()
}
function unlisten() {
  document.removeEventListener('click', keepOnClick, true)
  document.removeEventListener('keydown', keepOnEsc)
}
onBeforeUnmount(unlisten)

function onShow() {
  open.value = true
  // Before the popover adds its Esc listener (after `show`), so this one runs first.
  document.addEventListener('click', keepOnClick, true)
  document.addEventListener('keydown', keepOnEsc)
}

function onHide() {
  open.value = false
  unlisten()
  refocus([opener.value?.$el], '.p-popover, .p-confirmpopup')
}

function remove(e: Event) {
  const n = name.value
  confirm(e, `Delete the saved list ${n} from the Deck?`, 'Delete', () => {
    deleting = true
    void props.lists.remove(n)
    name.value = ''
    void nextTick(afterDelete)
  })
}

async function upload(e: Event) {
  const input = e.target as HTMLInputElement
  const file = input.files?.[0]
  input.value = ''
  if (!file) return
  const n = await props.lists.upload(file)
  if (n) name.value = n
}
</script>

<template>
  <template v-if="game">
    <Button
      ref="opener"
      :label="lists.files.length ? `Saved lists (${lists.files.length})` : 'Saved lists'"
      size="small"
      severity="secondary"
      text
      aria-haspopup="dialog"
      :aria-expanded="open"
      :aria-controls="open ? `${ID}-pop` : undefined"
      @click="pop?.toggle($event)"
    />
    <Popover :id="`${ID}-pop`" ref="pop" @show="onShow" @hide="onHide">
      <div class="lists" role="group" :aria-label="`Saved lists for ${game}`">
        <small v-if="lists.error" class="muted">Saving is unavailable: {{ lists.error }}</small>
        <template v-else>
          <div v-if="canSave && resave" class="row">
            <Button
              :label="`Save to ${resave}`"
              size="small"
              severity="secondary"
              :disabled="disabled"
              :title="`Replace the saved list ${resave} with this one`"
              @click="store(resave)"
            />
          </div>
          <form v-if="canSave" class="row" @submit.prevent="save">
            <div class="field">
              <label :for="`${ID}-save`">{{ saveLabel }}</label>
              <InputText
                :id="`${ID}-save`"
                v-model="saveName"
                size="small"
                autocomplete="off"
                spellcheck="false"
                autofocus
              />
            </div>
            <Button type="submit" label="Save" size="small" severity="secondary" :disabled="disabled || !saveName.trim()" />
          </form>
          <form v-if="lists.files.length" class="row" @submit.prevent="load">
            <div class="field">
              <label :id="`${ID}-label`" :for="ID">Saved for {{ game }}</label>
              <Select
                v-model="name"
                :input-id="ID"
                :options="lists.files"
                option-label="name"
                option-value="name"
                placeholder="Pick a list"
                size="small"
                class="w-file"
              />
            </div>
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
              @click="lists.download(name)"
            />
            <Button type="button" label="Delete" size="small" severity="danger" text :disabled="!name" @click="remove" />
          </form>
          <p v-else class="muted none">No saved lists for {{ game }} yet.</p>
          <div>
            <Button
              ref="uploadButton"
              type="button"
              label="Upload"
              size="small"
              severity="secondary"
              text
              title="Copy a list from this device to the Deck"
              @click="picker?.click()"
            />
          </div>
          <slot />
        </template>
      </div>
    </Popover>
    <input
      ref="picker"
      type="file"
      :accept="ACCEPT[lists.kind]"
      hidden
      @change="upload"
    />
  </template>
</template>

<style scoped>
.lists {
  display: grid;
  gap: 0.75rem;
  max-width: min(32rem, calc(100vw - 3rem));
}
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
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.w-file {
  min-width: 12rem;
}
.none {
  margin: 0;
}
</style>
