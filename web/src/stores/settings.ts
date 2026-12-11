import { defineStore } from 'pinia'
import { ref, watch } from 'vue'
import { api, ApiError, authAt, authority, type Settings, type SettingsPatch, type SettingsSaved } from '../api'
import { useSessionStore } from './session'

/** How long a restart may take: the running job ends (up to 3 s) and hooks come out first. */
const RESTART_MS = 40_000

// The Deck's settings (GET/PUT /api/settings), and following dowserd through the restart a
// change asks for: to its new address, back to the connect form when the password changed.
export const useSettingsStore = defineStore('settings', () => {
  const session = useSessionStore()
  /** The Settings screen is shown instead of the scan screen. */
  const open = ref(false)
  const view = ref<Settings | null>(null)
  /** False: dowserd was started without a settings file (its command line sets everything). */
  const available = ref(false)
  /** While dowserd restarts: what the screen says. */
  const restarting = ref('')
  /** Said once on the Settings screen after a save. */
  const note = ref('')
  /** A generated password that is not in use yet (Require password is off), to show. */
  const generated = ref('')
  /** `GET /api/auth`'s `started` of the daemon this page talks to. */
  let started = 0

  async function check() {
    try {
      view.value = await api.settings()
      available.value = true
      started = (await api.auth()).started
    } catch (e) {
      available.value = false
      if (!(e instanceof ApiError && e.status === 404)) throw e
    }
  }

  watch(
    () => session.connected,
    (on) => {
      if (on) void check().catch(() => {})
      else if (!restarting.value) open.value = false
    },
  )

  async function load() {
    note.value = ''
    await check()
  }

  /** Polls `host:port` until a daemon that started after `before` answers. */
  async function waitForRestart(host: string, port: number, before: number) {
    const until = Date.now() + RESTART_MS
    while (Date.now() < until) {
      await new Promise((r) => setTimeout(r, 500))
      try {
        const info = await authAt(host, port)
        if (info.started !== before) return info
      } catch {
        // Not up yet (or still the old one going down).
      }
    }
    return null
  }

  async function follow(r: SettingsSaved, password?: string) {
    view.value = r.settings
    if (!r.restart) {
      note.value = 'Saved.'
      return
    }
    const host = r.reconnect?.host ?? session.host
    const port = r.reconnect?.port ?? session.port
    const where = authority(host, port)
    restarting.value = `Restarting dowserd with the new settings at ${where}…`
    // Stops every poll (the cards unmount) until the new daemon answers.
    session.connected = false
    const back = await waitForRestart(host, port, started)
    restarting.value = ''
    session.host = host
    session.port = port
    if (!back) {
      session.disconnect(
        host === '127.0.0.1'
          ? `dowserd now answers only on the Deck itself (${where}): use it there, or through an SSH tunnel.`
          : `dowserd did not answer at ${where} after the restart. Check the Deck panel and dowserd.log.`,
      )
      return
    }
    started = back.started
    // Served by the old address: the page itself moves (its password stays behind, in memory).
    if (session.served && where !== location.host) {
      location.assign(`http://${where}/`)
      return
    }
    if (r.passwordChanged) {
      open.value = false
      session.disconnect()
      session.needsPassword = true
      session.password = password ?? ''
      session.notice = r.password
        ? `dowserd restarted with a new password: ${r.password}. It is filled in below; keep it somewhere safe.`
        : password
          ? 'dowserd restarted with the new password. It is filled in below.'
          : 'dowserd restarted and now asks for a password: the one shown in the Deck panel.'
      return
    }
    if (!r.auth) session.password = ''
    await session.connect()
    if (session.connected) note.value = 'dowserd restarted with the new settings.'
  }

  async function save(patch: SettingsPatch) {
    note.value = ''
    generated.value = ''
    await follow(await api.saveSettings(patch), patch.password)
  }

  async function generatePassword() {
    note.value = ''
    const r = await api.generatePassword()
    generated.value = r.restart ? '' : (r.password ?? '')
    await follow(r, r.password)
  }

  return { open, view, available, restarting, note, generated, load, save, generatePassword }
})
