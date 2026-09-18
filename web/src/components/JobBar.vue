<script setup lang="ts">
// A card's job line: a progress bar while its job runs (status `job`), the card's own summary
// as live text, and Stop when asked for. Buttons the card adds go in the slot.
import { computed } from 'vue'
import Button from 'openvue/button'
import ProgressBar from 'openvue/progressbar'
import type { JobKind } from '../api'
import { percent } from '../format'
import { useDaemonStore } from '../stores/daemon'
import type { ErrorPlace } from '../stores/session'

const props = withDefaults(
  defineProps<{
    kind: JobKind
    /** The tab the card shows, for jobs that work on one. */
    tab?: number
    /** The bar's accessible name. */
    label: string
    text: string
    /** Show Stop while it runs; a failure is shown at this place. */
    stop?: ErrorPlace
    /** Without the bar (a countdown says enough). */
    bar?: boolean
  }>(),
  { tab: undefined, stop: undefined, bar: true },
)

const daemon = useDaemonStore()
const mine = computed(() => daemon.runs(props.kind, props.tab))
</script>

<template>
  <div class="job">
    <ProgressBar
      v-if="bar && mine"
      :value="percent(daemon.progress)"
      :show-value="false"
      class="bar"
      :aria-label="label"
    />
    <span role="status">{{ text }}</span>
    <Button
      v-if="stop !== undefined && mine"
      type="button"
      label="Stop"
      size="small"
      severity="danger"
      outlined
      aria-keyshortcuts="Escape"
      title="Stop (Esc)"
      @click="daemon.stopJob(stop)"
    />
    <slot />
  </div>
</template>

<style scoped>
.job {
  display: flex;
  align-items: center;
  gap: 0.75rem;
  flex-wrap: wrap;
}
.bar {
  flex: none;
  width: 12rem;
  height: 0.5rem;
}
</style>
