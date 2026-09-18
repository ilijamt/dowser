<script setup lang="ts">
import Button from 'openvue/button'
import type { AddressAction } from '../actions'

// Address actions (`addressActions`) as a row of quiet buttons.
defineProps<{ actions: AddressAction[] }>()
</script>

<template>
  <Button
    v-for="a in actions"
    :key="a.id"
    :label="a.label"
    size="small"
    text
    :disabled="a.disabled"
    :title="a.title"
    @click="a.run()"
  />
</template>
