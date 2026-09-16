<script setup lang="ts" generic="T extends { id: number; name: string }">
import { computed, onMounted, ref, watch } from 'vue'
import Button from 'openvue/button'
import Tab from 'openvue/tab'
import TabList from 'openvue/tablist'
import Tabs from 'openvue/tabs'
import { ask } from '../composables/ask'
import { useGuard } from '../composables/guard'
import { refocus } from '../composables/refocus'

// Tabs that live on the daemon (search tabs, pointer tabs): named by their id unless the
// user labels them, so a tab keeps its name when others close.
const props = defineProps<{
  tabs: T[]
  active: number | undefined
  /** "Scan" names tab 3 "Scan 3" until renamed. */
  noun: string
  /** What a tab is, for the rename dialog: "scan", "pointer scan". */
  what: string
  /** What the tab holds, shown in brackets after its name. */
  describe: (t: T) => string
  /** A shorter one for a narrow bar ("53,248" for "4 Bytes: 53,248"); the full one stays for screen readers. */
  brief?: (t: T) => string
  /** The tab a job runs in; it gets a dot. */
  running?: number | null
  runningTitle: string
  /** "search", "pointer scan": names New tab for screen readers ("New tab for a search"). */
  kind: string
  newTitle: string
  closeDisabled?: boolean
  /** What closing the tab throws away, to confirm; empty closes at once. */
  closeLoses?: (t: T) => string
}>()
const emit = defineEmits<{ select: [id: number]; add: []; rename: [id: number, name: string]; close: [id: number] }>()

/** At most this many tabs of a kind, as the daemon allows. */
const MAX_TABS = 8

const defaultName = (t: T) => `${props.noun} ${t.id}`
// Close tab and Rename act on the selected tab; their accessible names say which.
const activeName = computed(() => {
  const t = props.tabs.find((x) => x.id === props.active)
  return t ? t.name || defaultName(t) : ''
})
const { confirm } = useGuard()

// Closing the second-last tab removes Close itself; the tab that is left gets the focus.
const root = ref<HTMLElement | null>(null)
let closing = 0
watch(
  () => props.tabs.length,
  () => {
    if (Date.now() - closing > 3000) return
    closing = 0
    const tabs = root.value?.querySelectorAll<HTMLElement>('[role="tab"]')
    refocus([root.value?.querySelector('[role="tab"][aria-selected="true"]'), tabs?.[0]], '.p-confirmpopup')
  },
  { flush: 'post' },
)

// On a narrow bar the tabs scroll sideways; the selected one is always brought fully into view.
function showActive() {
  root.value
    ?.querySelector('[role="tab"][aria-selected="true"]')
    ?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
}
watch(() => [props.active, props.tabs.length], showActive, { flush: 'post' })
onMounted(showActive)

function close(e: Event) {
  const t = props.tabs.find((t) => t.id === props.active)
  if (!t) return
  const loses = props.closeLoses?.(t) ?? ''
  const run = () => {
    closing = Date.now()
    emit('close', t.id)
  }
  confirm(e, `Close ${t.name || defaultName(t)}? ${loses}`, 'Close tab', run, !!loses)
}

async function rename() {
  const t = props.tabs.find((t) => t.id === props.active)
  if (!t) return
  const name = await ask({
    title: `Rename ${t.name || defaultName(t)}`,
    label: `Name of this ${props.what}`,
    value: t.name || defaultName(t),
    hint: `Empty for the default, ${defaultName(t)}.`,
    maxlength: 32,
    empty: true,
  })
  if (name !== null) emit('rename', t.id, name === defaultName(t) ? '' : name)
}
</script>

<template>
  <div ref="root" class="tabbar">
    <div class="bar">
      <Tabs :value="active ?? 0" scrollable @update:value="emit('select', Number($event))">
        <TabList>
          <!-- No TabPanels: the panel is the card below, so drop the aria-controls OpenVue points at one. -->
          <Tab v-for="t in tabs" :key="t.id" :value="t.id" :aria-controls="undefined">
            {{ t.name || defaultName(t)
            }}<span :class="{ full: brief }">{{ ` (${describe(t)})` }}</span
            ><span v-if="brief" class="brief" aria-hidden="true">{{ ` · ${brief(t)}` }}</span>
            <span v-if="running === t.id" class="dot" :title="runningTitle"
              ><span class="visually-hidden">{{ runningTitle }}</span></span
            >
          </Tab>
        </TabList>
      </Tabs>
      <Button
        label="New tab"
        data-new-tab
        :aria-label="`New tab for a ${kind}`"
        size="small"
        text
        :disabled="tabs.length >= MAX_TABS"
        :title="tabs.length >= MAX_TABS ? `At most ${MAX_TABS} tabs` : newTitle"
        @click="emit('add')"
      />
      <Button label="Rename" :aria-label="`Rename tab: ${activeName}`" size="small" text severity="secondary" @click="rename" />
      <Button
        v-if="tabs.length > 1"
        label="Close tab"
        :aria-label="`Close tab: ${activeName}`"
        size="small"
        text
        severity="secondary"
        :disabled="closeDisabled"
        @click="close"
      />
    </div>
  </div>
</template>

<style scoped>
.tabbar {
  container: tabbar / inline-size;
}
.bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.25rem;
}
.bar :deep(.p-tabs) {
  flex: 1;
  min-width: 0;
}
.brief {
  display: none;
}
/* Narrow: short labels (the panel shows the type); the full one stays for screen readers. */
@container tabbar (max-width: 40rem) {
  .full {
    position: absolute;
    clip-path: inset(50%);
    width: 1px;
    height: 1px;
    overflow: hidden;
    white-space: nowrap;
  }
  .brief {
    display: inline;
  }
}
/* A phone: the tabs get the whole row, the buttons move to the row under them. */
@container tabbar (max-width: 28rem) {
  .bar :deep(.p-tabs) {
    flex-basis: 100%;
  }
}
</style>
