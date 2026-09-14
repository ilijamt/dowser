<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import Button from 'openvue/button'
import Dialog from 'openvue/dialog'
import InputText from 'openvue/inputtext'
import { asking } from '../composables/ask'

// The name prompt behind ask(): Enter saves, Esc cancels, focus goes back to the opener.
const name = ref('')
const o = computed(() => asking.options)

watch(
  () => asking.open,
  (open) => {
    if (open) name.value = o.value.value ?? ''
  },
)

const valid = computed(() => {
  const n = name.value.trim()
  if (!n) return !!o.value.empty
  return !o.value.pattern || new RegExp(`^(?:${o.value.pattern})$`).test(n)
})

const visible = computed({
  get: () => asking.open,
  set: (v) => {
    if (!v) asking.done(null)
  },
})

function save() {
  if (valid.value) asking.done(name.value.trim())
}
</script>

<template>
  <Dialog v-model:visible="visible" modal :header="o.title" class="ask" :draggable="false">
    <form class="grid" @submit.prevent="save">
      <label for="ask-name">{{ o.label }}</label>
      <InputText
        id="ask-name"
        v-model="name"
        autofocus
        autocomplete="off"
        spellcheck="false"
        :maxlength="o.maxlength"
        :pattern="o.pattern"
        :list="o.suggestions?.length ? 'ask-list' : undefined"
        :aria-describedby="o.hint ? 'ask-hint' : undefined"
        :invalid="!!name.trim() && !valid"
        @focus="($event.target as HTMLInputElement).select()"
      />
      <datalist v-if="o.suggestions?.length" id="ask-list">
        <option v-for="s in o.suggestions" :key="s" :value="s" />
      </datalist>
      <small v-if="o.hint" id="ask-hint" class="muted">{{ o.hint }}</small>
      <div class="buttons">
        <Button type="button" label="Cancel" severity="secondary" text @click="asking.done(null)" />
        <Button type="submit" :label="o.ok ?? 'Save'" :disabled="!valid" />
      </div>
    </form>
  </Dialog>
</template>

<style scoped>
.grid {
  display: grid;
  gap: 0.4rem;
  min-width: min(22rem, calc(100vw - 4rem));
}
.buttons {
  display: flex;
  justify-content: flex-end;
  gap: 0.5rem;
  margin-top: 0.5rem;
}
</style>
