import { defineStore } from 'pinia'
import { reactive, ref } from 'vue'

export type Tool = 'memory' | 'pointers' | 'trace' | 'unity' | 'assets'

// The tool cards (memory viewer, pointer scan, find what writes, Unity classes, Unity assets) open on demand; a closed
// card stays mounted, so it keeps its state.
export const useToolsStore = defineStore('tools', () => {
  const open = reactive<Record<Tool, boolean>>({
    memory: false,
    pointers: false,
    trace: false,
    unity: false,
    assets: false,
  })
  // A path another card asked the Unity browser to open; the Unity card takes it.
  const browse = ref<string | null>(null)
  return { open, browse }
})
