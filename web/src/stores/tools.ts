import { defineStore } from 'pinia'
import { reactive, ref } from 'vue'
import type { ScriptTemplate } from '../api'

export type Tool = 'memory' | 'struct' | 'pointers' | 'trace' | 'speedhack' | 'unity' | 'assets' | 'unrandom' | 'knowledge'

// The tool cards (memory viewer, structure dissector, pointer scan, find what writes, Unity classes, Unity assets, the unrandomizer, the knowledge base) open on demand; a closed
// card stays mounted, so it keeps its state.
export const useToolsStore = defineStore('tools', () => {
  const open = reactive<Record<Tool, boolean>>({
    memory: false,
    struct: false,
    pointers: false,
    trace: false,
    speedhack: false,
    unity: false,
    assets: false,
    unrandom: false,
    knowledge: false,
  })
  // A path another card asked the Unity browser to open; the Unity card takes it.
  const browse = ref<string | null>(null)
  // A code address (and the register likely meant) another card asked the Variables form to catch; the form takes it.
  const catchAt = ref<{ code: string; register?: string } | null>(null)
  // A new script another card asked for (New script here); the Scripts section opens its editor with it.
  const script = ref<ScriptTemplate | null>(null)
  /** The scan screen (where the tool cards live) is shown, not Settings or the process picker;
   * App.vue keeps it. Tool polls run only while it is. */
  const screen = ref(false)
  return { open, browse, catchAt, script, screen }
})
