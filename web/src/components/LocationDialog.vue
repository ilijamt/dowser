<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Dialog from 'openvue/dialog'
import InputNumber from 'openvue/inputnumber'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Select from 'openvue/select'
import { api, type ValueType, type WatchItem } from '../api'
import { MAIN_TYPES, TEXT_TYPES, TYPE_LABELS, VARIANT_TYPES, isText } from '../format'
import { useWatchStore } from '../stores/watch'

// Adds a watch entry, or edits the location of `entry`: a base (address or module+offset)
// and pointer offsets, followed in order.
const props = defineProps<{ entry: WatchItem | null }>()
const visible = defineModel<boolean>('visible', { required: true })

const w = useWatchStore()
const base = ref('')
const offsets = ref<string[]>([])
const type = ref<ValueType>('int32')
const length = ref<number | null>(null)
const label = ref('')
const group = ref('')
const error = ref('')
const busy = ref(false)

const TYPES = [...MAIN_TYPES.filter((t) => t !== 'all'), ...VARIANT_TYPES, ...TEXT_TYPES].map((t) => ({
  value: t,
  label: TYPE_LABELS[t],
}))
const editing = computed(() => !!props.entry)
const groups = computed(() => [...new Set(w.items.map((it) => it.group).filter(Boolean))])

watch(visible, (open) => {
  if (!open) return
  const e = props.entry
  base.value = e?.base ?? ''
  offsets.value = [...(e?.offsets ?? [])]
  type.value = e?.type ?? 'int32'
  length.value = e?.length ?? null
  label.value = e?.label ?? ''
  group.value = e?.group ?? ''
  error.value = ''
})

async function save() {
  error.value = ''
  busy.value = true
  const offs = offsets.value.map((o) => o.trim()).filter(Boolean)
  try {
    if (props.entry) {
      await api.patchWatch(props.entry.id, {
        base: base.value.trim(),
        offsets: offs,
        label: label.value,
        group: group.value,
      })
    } else {
      await api.addWatch({
        base: base.value.trim(),
        offsets: offs,
        type: type.value,
        label: label.value,
        group: group.value,
        length: isText(type.value) ? (length.value ?? undefined) : undefined,
      })
    }
    visible.value = false
    await w.load()
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <Dialog v-model:visible="visible" modal :header="editing ? 'Edit address' : 'Add address'" class="loc">
    <form class="grid" @submit.prevent="save">
      <div class="field">
        <label for="loc-base">Address</label>
        <InputText
          id="loc-base"
          v-model="base"
          class="mono"
          required
          autocomplete="off"
          spellcheck="false"
          placeholder="0x7f12ab, GameAssembly.dll+0x1A2B or $hub+0x10"
          aria-describedby="loc-base-hint"
          list="loc-vars"
        />
        <datalist id="loc-vars">
          <option v-for="v in w.vars" :key="v.name" :value="'$' + v.name + '+0x0'" />
        </datalist>
        <small id="loc-base-hint" class="muted">
          A module name with an offset stays valid after the game restarts. <code>$name</code> starts from a variable.
        </small>
      </div>

      <fieldset class="offsets">
        <legend>Pointer offsets <span class="muted">(read a pointer, then add the offset, in order)</span></legend>
        <div v-for="(_, i) in offsets" :key="i" class="row">
          <InputText
            v-model="offsets[i]"
            class="mono"
            size="small"
            autocomplete="off"
            spellcheck="false"
            placeholder="0x18"
            :aria-label="`Offset ${i + 1}`"
          />
          <Button type="button" label="Remove" size="small" text severity="secondary" @click="offsets.splice(i, 1)" />
        </div>
        <Button type="button" label="Add offset" size="small" text @click="offsets.push('')" />
      </fieldset>

      <div class="row">
        <div class="field">
          <label for="loc-type">Type</label>
          <Select
            v-model="type"
            input-id="loc-type"
            :options="TYPES"
            option-label="label"
            option-value="value"
            :disabled="editing"
          />
        </div>
        <div v-if="isText(type)" class="field">
          <label for="loc-len">Length (bytes)</label>
          <InputNumber v-model="length" input-id="loc-len" :min="1" :max="4096" :disabled="editing" :use-grouping="false" />
        </div>
      </div>

      <div class="field">
        <label for="loc-label">Label</label>
        <InputText id="loc-label" v-model="label" autocomplete="off" />
      </div>

      <div class="field">
        <label for="loc-group">Group</label>
        <InputText id="loc-group" v-model="group" autocomplete="off" list="loc-groups" placeholder="none" maxlength="32" />
        <datalist id="loc-groups">
          <option v-for="g in groups" :key="g" :value="g" />
        </datalist>
      </div>

      <Message v-if="error" severity="error">{{ error }}</Message>

      <div class="row end">
        <Button type="button" label="Cancel" severity="secondary" text @click="visible = false" />
        <Button type="submit" :label="editing ? 'Save' : 'Add'" :loading="busy" />
      </div>
    </form>
  </Dialog>
</template>

<style scoped>
.grid {
  display: grid;
  gap: 1rem;
  width: min(32rem, 85vw);
}
.field {
  display: grid;
  gap: 0.3rem;
}
.field > label,
legend {
  font-size: 0.85rem;
  color: var(--p-text-muted-color);
}
.offsets {
  display: grid;
  gap: 0.4rem;
  border: 0;
  margin: 0;
  padding: 0;
}
.offsets > :deep(button) {
  justify-self: start;
}
.row {
  display: flex;
  gap: 0.75rem;
  align-items: end;
}
.end {
  justify-content: end;
}
</style>
