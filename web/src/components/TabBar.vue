<script setup lang="ts" generic="T extends { id: number; name: string }">
import Button from 'openvue/button'
import Tab from 'openvue/tab'
import TabList from 'openvue/tablist'
import Tabs from 'openvue/tabs'

// Tabs that live on the daemon (search tabs, pointer tabs): named by their id unless the
// user labels them, so a tab keeps its name when others close.
const props = defineProps<{
  tabs: T[]
  active: number | undefined
  /** "Scan" names tab 3 "Scan 3" until renamed. */
  noun: string
  /** What a tab is, for the rename prompt: "scan", "pointer scan". */
  what: string
  /** What the tab holds, shown in brackets after its name. */
  describe: (t: T) => string
  /** The tab a job runs in; it gets a dot. */
  running?: number | null
  runningTitle: string
  newLabel: string
  newTitle: string
  closeLabel: string
  closeDisabled?: boolean
}>()
const emit = defineEmits<{ select: [id: number]; add: []; rename: [id: number, name: string]; close: [id: number] }>()

/** At most this many tabs of a kind, as the daemon allows. */
const MAX_TABS = 8

const defaultName = (t: T) => `${props.noun} ${t.id}`

function rename() {
  const t = props.tabs.find((t) => t.id === props.active)
  if (!t) return
  const name = window.prompt(`Name this ${props.what} (empty for the default)`, t.name || defaultName(t))
  if (name !== null) emit('rename', t.id, name === defaultName(t) ? '' : name)
}
</script>

<template>
  <div class="tabbar">
    <Tabs :value="active ?? 0" scrollable @update:value="emit('select', Number($event))">
      <TabList>
        <Tab v-for="t in tabs" :key="t.id" :value="t.id">
          {{ `${t.name || defaultName(t)} (${describe(t)})` }}
          <span v-if="running === t.id" class="dot" :title="runningTitle"></span>
        </Tab>
      </TabList>
    </Tabs>
    <Button
      :label="newLabel"
      size="small"
      text
      :disabled="tabs.length >= MAX_TABS"
      :title="newTitle"
      @click="emit('add')"
    />
    <Button label="Rename" size="small" text severity="secondary" @click="rename" />
    <Button
      v-if="tabs.length > 1"
      :label="closeLabel"
      size="small"
      text
      severity="secondary"
      :disabled="closeDisabled"
      @click="active !== undefined && emit('close', active)"
    />
  </div>
</template>

<style scoped>
.tabbar {
  display: flex;
  align-items: center;
  gap: 0.25rem;
}
.tabbar :deep(.p-tabs) {
  flex: 1;
  min-width: 0;
}
.dot {
  display: inline-block;
  width: 0.5rem;
  height: 0.5rem;
  margin-left: 0.35rem;
  border-radius: 50%;
  background: var(--p-primary-color);
  vertical-align: middle;
}
</style>
