<script setup lang="ts">
import { useSessionStore } from '../stores/session'

const s = useSessionStore()
</script>

<template>
  <form class="card connect" @submit.prevent="s.connect()">
    <h2>Connect to the Deck</h2>

    <div class="field">
      <label for="host">IP address or hostname</label>
      <input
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
        v-model.number="s.port"
        type="number"
        required
        min="1"
        max="65535"
        aria-describedby="port-error"
      />
      <div id="port-error" class="error-msg">Error: enter a port between 1 and 65535 (default 8787).</div>
    </div>

    <div class="field">
      <label for="password">Password</label>
      <input id="password" v-model="s.password" type="password" autocomplete="current-password" aria-describedby="password-hint" />
      <small id="password-hint" class="muted">Leave empty if the password is switched off on the Deck.</small>
    </div>

    <button type="submit" class="primary" :disabled="s.busy">{{ s.busy ? 'Connecting…' : 'Connect' }}</button>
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
.field {
  display: grid;
  gap: 0.25rem;
}
.note {
  margin: 0;
  font-size: 0.85rem;
}
.error-msg {
  display: none;
  color: var(--danger);
  font-size: 0.85rem;
}
input:user-invalid {
  border-color: var(--danger);
}
input:user-invalid + .error-msg {
  display: block;
}
</style>
