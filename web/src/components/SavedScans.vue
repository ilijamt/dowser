<script setup lang="ts">
import { computed } from 'vue'
import Button from 'openvue/button'
import Tag from 'openvue/tag'
import { useDaemonStore } from '../stores/daemon'
import { useScanStore } from '../stores/scan'
import { ask } from '../composables/ask'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'

// Copies of this tab's results a later scan can compare with ("Compare to").
const scan = useScanStore()
const daemon = useDaemonStore()
const savedNames = computed(() => daemon.status?.saved ?? [])

const { confirm } = useGuard()
const { busy, run } = usePending()

async function save() {
  const n = await ask({
    title: 'Save these results',
    label: 'Name',
    ok: 'Save',
    hint: 'A later scan can compare with it (Compare to). The same name replaces the older copy.',
    maxlength: 40,
  })
  if (n) await run('save', () => scan.saveScan(n))
}
</script>

<template>
  <div class="saved" role="group" aria-label="Saved scans">
    <Button
      type="button"
      label="Save results"
      severity="secondary"
      text
      :disabled="scan.busy || busy('save')"
      title="Keep a copy of these results to compare a later scan with"
      @click="save"
    />
    <Tag v-for="n in savedNames" :key="n" severity="secondary" class="saved-tag">
      {{ n }}
      <button
        type="button"
        class="x"
        :aria-label="`Delete saved scan ${n}`"
        :title="`Delete saved scan ${n}`"
        @click="confirm($event, `Delete the saved scan ${n}?`, 'Delete', () => scan.deleteSaved(n))"
      >
        <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true">
          <path d="M4 4l8 8M12 4l-8 8" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" />
        </svg>
      </button>
    </Tag>
  </div>
</template>

<style scoped>
.saved {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
.saved-tag {
  gap: 0.25rem;
}
.x {
  display: inline-grid;
  place-items: center;
  width: 1.25rem;
  height: 1.25rem;
  margin-right: -0.25rem;
  border: 0;
  border-radius: 50%;
  padding: 0;
  background: none;
  color: inherit;
  cursor: pointer;
}
.x:hover {
  background: color-mix(in srgb, currentColor 14%, transparent);
}
@media (pointer: coarse) {
  .x {
    position: relative;
  }
  .x::before {
    content: '';
    position: absolute;
    inset: -10px;
  }
}
</style>
