<script setup lang="ts">
import { ref } from 'vue'
import Button from 'openvue/button'
import { unityApi, type UnityOwner } from '../api/unity'
import { usePending } from '../composables/pending'
import { useUnityStore } from '../stores/unity'

// Find owners: from an object upwards. `trail` is the way back down from the object whose
// owners are listed to the one browsed, so a static owner completes the path.
const emit = defineEmits<{ go: [path: string] }>()
const unity = useUnityStore()
const { busy, run } = usePending()

const owners = ref<{ object: string; trail: string; items: UnityOwner[]; total: number } | null>(null)

async function find(object: string, trail = '') {
  await run('owners', async () => {
    const r = await unity.call(() => unityApi.owners(object), 'browse')
    if (r) owners.value = { object, trail, items: r.items, total: r.total }
  })
}
const close = () => (owners.value = null)
defineExpose({ find, close, busy: () => busy('owners') })

/** A List's backing array is reached as `list._items[i]`; the path says `list[i]`. */
function stepUp(o: UnityOwner, trail: string) {
  const list = o.class.startsWith('System.Collections.Generic.List`1') && o.step === '._items'
  return (list ? '' : o.step) + trail
}
function ownerText(o: UnityOwner) {
  if (o.kind === 'static') return o.path ?? `${o.class}${o.step.replace('.', '::')}`
  return `${o.class.split('.').at(-1)} ${o.object}${o.step}`
}
</script>

<template>
  <section v-if="owners" class="owners" aria-labelledby="ub-owners">
    <header class="toolbar">
      <h4 id="ub-owners">Owners of <span class="mono">{{ owners.object }}</span></h4>
      <span v-if="owners.trail" class="mono muted small">then {{ owners.trail }}</span>
      <span class="push"></span>
      <Button label="Close" size="small" text severity="secondary" aria-label="Close the owners" @click="close()" />
    </header>
    <p v-if="!owners.items.length" class="muted small">
      Nothing the game's classes describe points at it: it may be held only by native code or the stack.
    </p>
    <table v-else class="ut">
      <tbody>
        <tr v-for="(o, i) in owners.items" :key="i">
          <td class="muted small">{{ o.kind === 'static' ? 'static field' : o.kind === 'field' ? 'field' : 'element' }}</td>
          <td class="mono">{{ ownerText(o) }}</td>
          <td class="acts">
            <Button
              v-if="o.kind === 'static' && o.path"
              label="Use this path"
              size="small"
              outlined
              @click="emit('go', o.path + owners.trail)"
            />
            <Button
              v-else-if="o.object"
              label="Owners of this"
              size="small"
              text
              :disabled="busy('owners')"
              @click="find(o.object, stepUp(o, owners.trail))"
            />
          </td>
        </tr>
      </tbody>
    </table>
    <p v-if="owners.total > owners.items.length" class="muted small">The first {{ owners.items.length }} of {{ owners.total }}.</p>
  </section>
</template>

<style scoped>
.owners {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
  border: 1px solid var(--p-content-border-color);
  border-radius: var(--p-content-border-radius);
  padding: 0.75rem;
}
.toolbar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
h4 {
  margin: 0;
  font-size: var(--text-meta);
  font-weight: 600;
}
.push {
  flex: 1;
}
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
  vertical-align: top;
}
.acts {
  white-space: nowrap;
}
</style>
