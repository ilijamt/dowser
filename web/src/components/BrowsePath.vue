<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import { crumbsOf } from '../unityPath'

// The browser's Path field and breadcrumbs. Narrow, the breadcrumbs stand in for the field
// until Edit path opens it.
const props = defineProps<{ path: string; suggestions: string[] }>()
const emit = defineEmits<{ go: [path: string] }>()

const draft = ref(props.path)
const editPath = ref(false)
const crumbs = computed(() => crumbsOf(props.path))

watch(
  () => props.path,
  (p) => {
    draft.value = p
    editPath.value = false
    void toEnd()
  },
)
/** The end of a long path is the part that matters: the field shows it. */
async function toEnd() {
  await nextTick()
  const el = document.getElementById('ub-path') as HTMLInputElement | null
  if (el && document.activeElement !== el) el.scrollLeft = el.scrollWidth
}
async function openPath() {
  editPath.value = true
  await nextTick()
  document.getElementById('ub-path')?.focus()
}
</script>

<template>
  <form class="pathform" :class="{ folds: crumbs.length > 1 && !editPath }" @submit.prevent="emit('go', draft)">
    <div class="field grow">
      <label for="ub-path">Path</label>
      <InputText
        id="ub-path"
        v-model="draft"
        class="mono"
        autocomplete="off"
        spellcheck="false"
        placeholder="Class::field.field[0] or @asset.field"
        list="ub-steps"
      />
      <datalist id="ub-steps">
        <option v-for="s in suggestions" :key="s" :value="s" />
      </datalist>
    </div>
    <Button type="submit" label="Go" size="small" />
  </form>
  <div v-if="crumbs.length > 1" class="where">
    <nav aria-label="Path" class="crumbs mono">
      <template v-for="(c, i) in crumbs" :key="c.path">
        <button v-if="i < crumbs.length - 1" type="button" class="link" @click="emit('go', c.path)">{{ c.label }}</button>
        <span v-else aria-current="location" class="here">{{ c.label }}</span>
      </template>
    </nav>
    <Button v-if="!editPath" label="Edit path" size="small" text class="edit-path" @click="openPath()" />
  </div>
</template>

<style scoped>
.pathform {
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
  flex: 1 1 20rem;
}
/* The path is where the browser is, so it reads larger than the section labels; inline
   text, so a long one wraps in reading order. */
.where {
  display: flex;
  align-items: baseline;
  gap: 0.5rem;
}
.crumbs {
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
}
.here {
  font-weight: 600;
}
.edit-path {
  display: none;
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
@container browse (max-width: 34rem) {
  .pathform.folds {
    display: none;
  }
  .edit-path {
    display: inline-flex;
  }
}
@media (pointer: coarse) {
  /* A wrapped path would read as separate lines at 40px each; still above WCAG's 24px. */
  .crumbs .link {
    padding-block: 0.3rem;
  }
}
</style>
