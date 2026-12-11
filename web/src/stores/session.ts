import { defineStore } from 'pinia'
import { computed, ref } from 'vue'
import { api, ApiError, clearCredentials, errorText, configure, setUnauthorizedHandler, type Proc } from '../api'

const LAST_SERVER = 'dowser:last-server'

/** Where an action's error is shown: next to its card's controls, or '' for the banner under the top bar. */
export type ErrorPlace = '' | 'connect' | 'processes' | 'scan' | 'watch' | 'pointers' | 'trace' | 'unity' | 'browse' | 'dict' | 'presets' | 'instances' | 'struct' | 'scripts' | 'speedhack' | 'memory' | 'unrandom' | 'knowledge' | 'settings'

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
  /** A note for the connect form that is not an error (the password changed in Settings). */
  const notice = ref('')
  const errorAt = ref<ErrorPlace>('')
  // The Deck answered 401: its password is switched on, so the field is not optional.
  const needsPassword = ref(false)

  const address = computed(() => `${host.value}:${port.value}`)

  function disconnect(message = '') {
    connected.value = false
    password.value = ''
    processes.value = []
    clearCredentials()
    error.value = message
    errorAt.value = ''
  }

  setUnauthorizedHandler(() => {
    if (connected.value) disconnect('Disconnected, check the Deck: the password was rejected or has changed.')
  })

  // Reports an API failure; 401 is already handled by the unauthorized handler.
  function report(e: unknown, at: ErrorPlace = '') {
    if (e instanceof ApiError && e.code === 'unauthorized') return
    error.value = errorText(e)
    errorAt.value = at
  }

  /** Wraps an action: report its failure, then `reload` either way; true when it went through. */
  const withReload =
    (reload: () => Promise<unknown>) =>
    async (fn: () => Promise<unknown>, at: ErrorPlace = ''): Promise<boolean> => {
      let ok = true
      try {
        await fn()
      } catch (e) {
        ok = false
        report(e, at)
      }
      await reload()
      return ok
    }

  async function connect(quiet = false) {
    busy.value = true
    error.value = ''
    notice.value = ''
    errorAt.value = ''
    configure(host.value.trim(), port.value, password.value)
    try {
      await api.status()
      connected.value = true
      localStorage.setItem(LAST_SERVER, JSON.stringify({ host: host.value, port: port.value }))
      await loadProcesses()
    } catch (e) {
      clearCredentials()
      const rejected = e instanceof ApiError && e.code === 'unauthorized'
      if (rejected) needsPassword.value = true
      if (quiet) return
      if (rejected) {
        error.value = password.value
          ? 'Wrong password. After 10 wrong tries the Deck refuses this device for 5 minutes.'
          : 'This Deck requires a password.'
        errorAt.value = 'connect'
      } else report(e, 'connect')
    } finally {
      busy.value = false
    }
  }

  // Served by the Deck: connect straight away when it wants no password. Asking first
  // keeps a password-protected Deck from answering 401 before the user typed anything.
  async function probe() {
    configure(host.value.trim(), port.value, '')
    try {
      if ((await api.auth()).password) {
        needsPassword.value = true
        return
      }
    } catch {
      // Unreachable: the quiet connect below fails the same way and shows nothing.
    }
    await connect(true)
  }
  if (served) void probe()

  async function loadProcesses() {
    try {
      processes.value = (await api.processes()).sort((a, b) => b.pid - a.pid)
    } catch (e) {
      report(e)
    }
  }

  return { served, host, port, password, needsPassword, connected, processes, busy, picking, error, errorAt, notice, address, connect, disconnect, loadProcesses, report, withReload }
})
