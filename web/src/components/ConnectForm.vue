<script setup lang="ts">
import { computed, onMounted } from 'vue'
import Button from 'openvue/button'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Password from 'openvue/password'
import { useSessionStore } from '../stores/session'
import ErrorNote from './ErrorNote.vue'

const s = useSessionStore()
const wrong = computed(() => s.errorAt === 'connect' && /password/i.test(s.error))

// The address is known (served by the Deck, or remembered): the password is what is left.
onMounted(() => document.getElementById(s.host ? 'password' : 'host')?.focus())
</script>

<template>
  <form class="card connect" @submit.prevent="s.connect()">
    <h2>Connect to the Deck</h2>

    <!-- Served by the Deck, the address is the page's own; another Deck is the exception. -->
    <component :is="s.served ? 'details' : 'div'" class="where">
      <summary v-if="s.served" class="muted">Change the Deck address ({{ s.address }})</summary>
      <div class="field">
        <label for="host">IP address or hostname</label>
        <InputText
          id="host"
          v-model="s.host"
          required
          autocomplete="off"
          spellcheck="false"
          placeholder="192.168.1.50"
          aria-describedby="host-error"
        />
        <div id="host-error" class="error-msg">Error: enter the Steam Deck's IP address or hostname.</div>
      </div>

      <div class="field">
        <label for="port">Port</label>
        <input
          id="port"
          class="p-inputtext p-component"
          v-model.number="s.port"
          type="number"
          required
          min="1"
          max="65535"
          aria-describedby="port-error"
        />
        <div id="port-error" class="error-msg">Error: enter a port between 1 and 65535 (default 8787).</div>
      </div>
    </component>

    <div class="field">
      <label for="password">Password</label>
      <Password
        v-model="s.password"
        input-id="password"
        :feedback="false"
        toggle-mask
        fluid
        :invalid="wrong"
        :input-props="{
          autocomplete: 'current-password',
          required: s.needsPassword,
          'aria-describedby': s.needsPassword ? undefined : 'password-hint',
        }"
      />
      <!-- Once the Deck has asked for a password, the field is required and the hint would mislead. -->
      <small v-if="!s.needsPassword" id="password-hint" class="muted">
        Leave empty if Require password is off in dowser's settings.
      </small>
    </div>
    <Message v-if="s.notice" severity="info" role="status">{{ s.notice }}</Message>
    <ErrorNote at="connect" />

    <Button type="submit" :label="s.busy ? 'Connecting…' : 'Connect'" :loading="s.busy" />
    <p class="muted note">Plain HTTP: the password and memory values are not encrypted. Use trusted networks only.</p>
  </form>
</template>

<style scoped>
.connect {
  max-width: 24rem;
  margin: 4rem auto;
  display: grid;
  gap: 1rem;
}
.where {
  display: grid;
  gap: 1rem;
}
details.where[open] > summary {
  margin-bottom: 0;
}
summary {
  cursor: pointer;
  font-size: var(--text-meta);
}
.field {
  display: grid;
  gap: 0.25rem;
}
.note {
  margin: 0;
  font-size: var(--text-meta);
}
.error-msg {
  display: none;
  color: var(--danger-text);
  font-size: var(--text-meta);
}
input:user-invalid {
  border-color: var(--p-red-500);
}
input:user-invalid + .error-msg {
  display: block;
}
</style>
