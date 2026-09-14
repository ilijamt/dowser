import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, ApiError, clearCredentials, errorText, configure, setUnauthorizedHandler, type Proc } from '../api'

const LAST_SERVER = 'dowser:last-server'

export const useSessionStore = defineStore('session', () => {
  const saved = JSON.parse(localStorage.getItem(LAST_SERVER) ?? '{}')
  // Served by the Deck itself: prefill from location. Otherwise use what was remembered.
  const served = !import.meta.env.DEV && location.protocol.startsWith('http') && !!location.hostname
  const host = ref<string>(served ? location.hostname : (saved.host ?? ''))
  const port = ref<number>(served ? Number(location.port || 80) : (saved.port ?? 8787))
  const password = ref('') // never persisted
  const connected = ref(false)
  const processes = ref<Proc[]>([])
  const busy = ref(false)
  // Process picker open on request; it also shows whenever nothing is attached.
  const picking = ref(false)
  const error = ref('')

  const address = computed(() => `${host.value}:${port.value}`)

  function disconnect(message = '') {
    connected.value = false
    password.value = ''
    processes.value = []
    clearCredentials()
    error.value = message
  }

  setUnauthorizedHandler(() => {
    if (connected.value) disconnect('Disconnected, check the Deck: the password was rejected or has changed.')
  })

  // Reports an API failure; 401 is already handled by the unauthorized handler.
  function report(e: unknown) {
    if (e instanceof ApiError && e.status === 401) return
    error.value = errorText(e)
  }

  /** Wraps an action: report its failure, then `reload` either way. */
  const withReload =
    (reload: () => Promise<unknown>) =>
    async (fn: () => Promise<unknown>) => {
      try {
        await fn()
      } catch (e) {
        report(e)
      }
      await reload()
    }

  async function connect(quiet = false) {
    busy.value = true
    error.value = ''
    configure(host.value.trim(), port.value, password.value)
    try {
      await api.status()
      connected.value = true
      localStorage.setItem(LAST_SERVER, JSON.stringify({ host: host.value, port: port.value }))
      await loadProcesses()
    } catch (e) {
      clearCredentials()
      if (quiet) return
      if (e instanceof ApiError && e.status === 401) {
        error.value = password.value ? 'Wrong password.' : 'This Deck requires a password.'
      } else report(e)
    } finally {
      busy.value = false
    }
  }

  // Served by the Deck with the password switched off: connect straight away.
  if (served) void connect(true)

  async function loadProcesses() {
    try {
      processes.value = (await api.processes()).sort((a, b) => b.pid - a.pid)
    } catch (e) {
      report(e)
    }
  }

  return { host, port, password, connected, processes, busy, picking, error, address, connect, disconnect, loadProcesses, report, withReload }
})
