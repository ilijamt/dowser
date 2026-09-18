<script setup lang="ts">
import { computed } from 'vue'
import type { BrowseView, ListAction } from '../api/unity'
import { listFull, listLast } from '../unityPath'
import BrowseListActions from './BrowseListActions.vue'

// The first elements of an array or list, each opening on click; a list's with the list editor.
const props = defineProps<{ view: BrowseView; busy: (tag: string) => boolean }>()
const emit = defineEmits<{ into: [step: string]; list: [action: ListAction, index: number, to: number] }>()
const last = computed(() => listLast(props.view))
const full = computed(() => listFull(props.view))
</script>

<template>
  <div class="table-scroll">
    <table class="ut">
      <tbody>
        <tr v-for="e in view.elements" :key="e.index" class="el">
          <td class="mono muted">[{{ e.index }}]</td>
          <td class="mono sum">
            <button
              v-if="e.open"
              type="button"
              class="link"
              :title="e.text"
              :aria-label="`Open [${e.index}]: ${e.text.split(' · ')[0]}`"
              @click="emit('into', `[${e.index}]`)"
            >
              {{ e.text }}
            </button>
            <span v-else :title="e.text">{{ e.text }}</span>
          </td>
          <td v-if="view.kind === 'list'" class="acts">
            <BrowseListActions :item="e" :last="last" :full="full" :busy="busy" @edit="(a, i, to) => emit('list', a, i, to)" />
          </td>
        </tr>
      </tbody>
    </table>
    <p v-if="view.length !== null && view.length > view.elements.length" class="muted small">
      The first {{ view.elements.length }}; type <span class="mono">[n]</span> in the path for others.
    </p>
  </div>
</template>

<style scoped>
.small {
  font-size: var(--text-meta);
  margin: 0;
}
.ut {
  width: 100%;
  border-collapse: collapse;
}
.ut td {
  text-align: left;
  padding: 0.25rem 0.5rem 0.25rem 0;
  border-bottom: 1px solid var(--p-content-border-color);
  /* The index on the line of its summary, also when the summary is a tall touch target. */
  vertical-align: baseline;
}
.acts {
  white-space: nowrap;
  width: 1%;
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
/* Narrow: the summary on one line, the actions in their "…" menu. */
@container browse (max-width: 34rem) {
  .sum {
    max-width: 0;
    width: 100%;
  }
  .sum > * {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
}
@media (pointer: coarse) {
  .link {
    min-height: 40px;
  }
}
</style>
