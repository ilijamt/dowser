import { defineStore } from 'pinia'
import { ref } from 'vue'
import { api, type ValueType, type WatchItem } from '../api'
import { useSessionStore } from './session'

export const useWatchStore = defineStore('watch', () => {
  const session = useSessionStore()
  const items = ref<WatchItem[]>([])

  async function load() {
    try {
      items.value = await api.watch()
    } catch (e) {
      session.report(e)
    }
  }

  // Poll only while the tab is visible.
  let timer: ReturnType<typeof setInterval> | undefined
  function start() {
    stop()
    void load()
    timer = setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, 500)
  }
  function stop() {
    clearInterval(timer)
    items.value = []
  }

  async function mutate(fn: () => Promise<unknown>) {
    try {
      await fn()
    } catch (e) {
      session.report(e)
    }
    await load()
  }

  const add = (address: string, type: ValueType, label: string) => mutate(() => api.addWatch(address, type, label))
  const patch = (id: number, p: { value?: string; frozen?: boolean; label?: string }) =>
    mutate(() => api.patchWatch(id, p))
  const remove = (id: number) => mutate(() => api.removeWatch(id))

  return { items, start, stop, load, add, patch, remove }
})
