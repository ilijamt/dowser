<script setup lang="ts">
import Message from 'openvue/message'
import { useSessionStore, type ErrorPlace } from '../stores/session'

// The last API error, shown next to the controls of `at` (Message announces it as an alert).
// `explain` rewrites a message the card knows the cause of, adding the way out.
const props = defineProps<{ at: ErrorPlace; explain?: (msg: string) => string }>()
const s = useSessionStore()
</script>

<template>
  <Message v-if="s.error && s.errorAt === at" severity="error" closable @close="s.error = ''">
    {{ props.explain ? props.explain(s.error) : s.error }}
  </Message>
</template>
