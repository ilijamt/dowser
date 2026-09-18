<script setup lang="ts">
import Checkbox from 'openvue/checkbox'
import InputText from 'openvue/inputtext'
import type { DictPart } from '../api/unity'

// A dictionary value of several numbers, one field per part: an enum part offers its
// names, a flags enum is a checkbox per flag (the number is their sum).
const props = defineProps<{ parts: DictPart[]; idPrefix: string; label?: string }>()
const model = defineModel<string[]>({ required: true })

const flagsOf = (p: DictPart) => p.choices.map((c) => BigInt(c.value)).filter((v) => v !== 0n)
/** A flags enum: every choice is a power of two (or 0). */
const isFlags = (p: DictPart) => {
  const f = flagsOf(p)
  return f.length > 1 && p.choices.every((c) => /^-?\d+$/.test(c.value)) && f.every((v) => v > 0n && (v & (v - 1n)) === 0n)
}
const big = (s: string | undefined) => (/^-?\d+$/.test((s ?? '').trim()) ? BigInt(s!.trim()) : 0n)
const hasFlag = (i: number, c: { value: string }) => (big(model.value[i]) & BigInt(c.value)) !== 0n
function set(i: number, v: string) {
  const next = [...model.value]
  next[i] = v
  model.value = next
}
function setFlag(i: number, c: { value: string }, on: boolean) {
  const b = BigInt(c.value)
  set(i, String(on ? big(model.value[i]) | b : big(model.value[i]) & ~b))
}
</script>

<template>
  <div class="parts" role="group" :aria-label="props.label">
    <div v-for="(p, i) in props.parts" :key="p.name" class="part">
      <template v-if="isFlags(p)">
        <span class="part-name">{{ p.name }}</span>
        <label v-for="c in p.choices.filter((c) => c.value !== '0')" :key="c.value" class="check">
          <Checkbox
            binary
            :model-value="hasFlag(i, c)"
            :aria-label="`${props.label ? props.label + ', ' : ''}${p.name}: ${c.name}`"
            @update:model-value="(on: boolean) => setFlag(i, c, on)"
          />
          {{ c.name }}
        </label>
      </template>
      <template v-else>
        <label :for="`${props.idPrefix}-${i}`" class="part-name">{{ p.name }}</label>
        <InputText
          :id="`${props.idPrefix}-${i}`"
          :model-value="model[i] ?? ''"
          class="mono w-part"
          size="small"
          :list="p.choices.length ? `${props.idPrefix}-c${i}` : undefined"
          placeholder="0"
          autocomplete="off"
          spellcheck="false"
          @update:model-value="(v) => set(i, v ?? '')"
        />
        <datalist v-if="p.choices.length" :id="`${props.idPrefix}-c${i}`">
          <option v-for="c in p.choices" :key="c.value" :value="c.name" />
        </datalist>
      </template>
    </div>
  </div>
</template>

<style scoped>
.parts {
  display: flex;
  flex-wrap: wrap;
  align-items: end;
  gap: 0.4rem 0.75rem;
}
.part {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.2rem 0.5rem;
}
.part-name {
  font-size: var(--text-meta);
  color: var(--p-text-muted-color);
}
.check {
  display: inline-flex;
  align-items: center;
  gap: 0.4rem;
}
.w-part {
  width: 6rem;
}
</style>
