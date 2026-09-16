<script setup lang="ts">
import { useDaemonStore } from '../stores/daemon'
import { MOD } from '../composables/shortcuts'
import HelpNote from './HelpNote.vue'

// The keyboard shortcuts in one place, under the two used every round. Not on touch screens.
const daemon = useDaemonStore()
</script>

<template>
  <HelpNote class="keys-help" detached>
    <template #lead><kbd>{{ MOD }}Enter</kbd> scans, <kbd>Esc</kbd> stops.</template>
    <ul>
      <li><kbd>{{ MOD }}Enter</kbd> First scan or Next scan, unless another text field has the keyboard</li>
      <li><kbd>Esc</kbd> stops the running scan, pointer scan or find what writes</li>
      <li><kbd>{{ MOD }}Z</kbd> brings back the address list entry or variable removed last</li>
      <li>Results: <kbd>Enter</kbd> or <kbd>F2</kbd> on Current edits it; <kbd>Enter</kbd> on a checkbox adds the result</li>
      <li>
        Address list: <kbd>Enter</kbd> or <kbd>F2</kbd> on Description or Value edits it, <kbd>Enter</kbd> writes
        the value, <kbd>Alt+Enter</kbd> freezes or unfreezes the entry,
        <kbd>Alt+↑</kbd> <kbd>Alt+↓</kbd> move it
      </li>
      <li v-if="daemon.has('memory')">
        Memory viewer: arrows move, two hex digits write a byte, <kbd>PageUp</kbd> <kbd>PageDown</kbd> scroll; in
        Disassembly <kbd>Enter</kbd> follows a jump or call
      </li>
    </ul>
  </HelpNote>
</template>

<style scoped>
ul {
  margin: 0;
  padding-left: 1.25rem;
}
li + li {
  margin-top: 0.15rem;
}
</style>

<!-- Not scoped: HelpNote renders two roots (the summary and the list), which take no scope id. -->
<style>
@media (pointer: coarse) {
  .keys-help {
    display: none;
  }
}
</style>
