<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import Button from 'openvue/button'
import InputNumber from 'openvue/inputnumber'
import InputText from 'openvue/inputtext'
import Message from 'openvue/message'
import Password from 'openvue/password'
import Select from 'openvue/select'
import Slider from 'openvue/slider'
import ToggleSwitch from 'openvue/toggleswitch'
import ErrorNote from './ErrorNote.vue'
import HelpNote from './HelpNote.vue'
import type { Settings, SettingsPatch } from '../api'
import { useGuard } from '../composables/guard'
import { usePending } from '../composables/pending'
import { useDaemonStore } from '../stores/daemon'
import { useSessionStore } from '../stores/session'
import { useSettingsStore } from '../stores/settings'

// Every setting of dowser, from the browser (the Decky panel has only the basics). Everything is edited in a draft and saved
// at once; most changes restart dowserd, which this page then follows.
const st = useSettingsStore()
const s = useSessionStore()
const daemon = useDaemonStore()
const guard = useGuard()
const { busy, run } = usePending()

const MIN_PASSWORD = 12

interface Draft {
  port: number
  listen: string
  requirePassword: boolean
  password: string
  allUsers: boolean
  workers: number
  debugger: boolean
  mcp: boolean
  mcpInject: boolean
  repos: string[]
  token: string
  removeToken: boolean
  hidden: string[]
  /** Back to the built-in list. */
  hiddenDefault: boolean
}

const d = reactive<Draft>({
  port: 8787,
  listen: 'all',
  requirePassword: true,
  password: '',
  allUsers: false,
  workers: 1,
  debugger: true,
  mcp: false,
  mcpInject: false,
  repos: [],
  token: '',
  removeToken: false,
  hidden: [],
  hiddenDefault: false,
})

function reset(v: Settings | null) {
  if (!v) return
  Object.assign(d, {
    port: v.port,
    listen: v.listen,
    requirePassword: v.requirePassword,
    password: '',
    allUsers: v.allUsers,
    workers: v.workers ?? v.cpus,
    debugger: v.debugger,
    mcp: v.mcp,
    mcpInject: v.mcpInject,
    repos: [...v.repos],
    token: '',
    removeToken: false,
    hidden: [...v.hidden],
    hiddenDefault: false,
  })
}
watch(() => st.view, reset, { immediate: true })
onMounted(() => run('load', () => st.load().catch((e) => s.report(e, 'settings'))))

const v = computed(() => st.view)
const listenOptions = computed(() => [
  { value: 'all', label: 'All interfaces' },
  ...(v.value?.ips ?? []).map((ip) => ({ value: ip, label: ip })),
  // A saved LAN address the Deck does not have now (the network was down) stays shown.
  ...(v.value && !['all', 'localhost', ...v.value.ips].includes(v.value.listen)
    ? [{ value: v.value.listen, label: `${v.value.listen} (not up now)` }]
    : []),
  { value: 'localhost', label: 'Localhost only' },
])
const same = (a: string[], b: string[]) => a.length === b.length && a.every((x, i) => x === b[i])

const patch = computed<SettingsPatch>(() => {
  const o = v.value
  if (!o) return {}
  const p: SettingsPatch = {}
  if (d.port !== o.port) p.port = d.port
  if (d.listen !== o.listen) p.listen = d.listen
  if (d.requirePassword !== o.requirePassword) p.requirePassword = d.requirePassword
  if (d.password) p.password = d.password
  if (d.allUsers !== o.allUsers) p.allUsers = d.allUsers
  const workers = d.workers >= o.cpus ? null : d.workers
  if (workers !== o.workers) p.workers = workers
  if (d.debugger !== o.debugger) p.debugger = d.debugger
  if (d.mcp !== o.mcp) p.mcp = d.mcp
  if (d.mcpInject !== o.mcpInject) p.mcpInject = d.mcpInject
  if (!same(d.repos, o.repos)) p.repos = [...d.repos]
  if (d.token) p.repoToken = d.token
  else if (d.removeToken) p.repoToken = ''
  if (d.hiddenDefault) p.hidden = null
  else if (!same(d.hidden, o.hidden)) p.hidden = [...d.hidden]
  return p
})
const changed = computed(() => Object.keys(patch.value).length > 0)

// Switching the password on from open mode: the saved one is shown only in the Deck panel,
// so this page asks for a new one with it.
const needsNewPassword = computed(() => !!v.value && d.requirePassword && !v.value.requirePassword && !d.password)
const passwordShort = computed(() => !!d.password && d.password.length < MIN_PASSWORD)
const invalid = computed(() => needsNewPassword.value || passwordShort.value)

/** Why to ask before saving: what drops this connection, widens access, or lets go of the game. */
const reasons = computed(() => {
  const o = v.value
  const p = patch.value
  const out: string[] = []
  if (!o) return out
  if (p.requirePassword === false)
    out.push('Without a password, anyone on your network can read and change game memory, and change these settings.')
  if (p.listen === 'localhost') out.push('Only the Deck itself will reach dowser; this page loses it unless it runs there.')
  else if (p.listen === 'all') out.push('dowser will answer on every network the Deck is on.')
  else if (p.listen) out.push(`dowser will answer only at ${p.listen}.`)
  if (p.port !== undefined) out.push(`dowser moves to port ${p.port}.`)
  if (p.mcpInject && d.mcp && d.debugger) out.push('AI agents will be able to inject code into the game; a wrong guess can crash it.')
  if (out.length && daemon.proc) out.push(`The restart lets go of ${daemon.proc.name}: its results and address list are dropped.`)
  return out
})

function save(e: Event) {
  const go = () => run('save', () => st.save(patch.value).catch((err) => s.report(err, 'settings')))
  guard.confirm(e, reasons.value.join(' '), 'Save and restart', go, reasons.value.length > 0)
}

function generate(e: Event) {
  const go = () => run('generate', () => st.generatePassword().catch((err) => s.report(err, 'settings')))
  guard.confirm(
    e,
    'Make a new password? dowser restarts with it, and you connect again with it (it is shown once).',
    'New password',
    go,
    !!v.value?.requirePassword,
  )
}

const repoText = ref('')
function addRepo() {
  const r = repoText.value.trim()
  if (r && !d.repos.some((x) => x.toLowerCase() === r.toLowerCase())) d.repos.push(r)
  repoText.value = ''
}

const hideText = ref('')
function hide() {
  const p = hideText.value.trim().toLowerCase()
  if (p && !d.hidden.includes(p)) d.hidden.push(p)
  d.hiddenDefault = false
  hideText.value = ''
}
function show(p: string) {
  d.hidden = d.hidden.filter((x) => x !== p)
  d.hiddenDefault = false
}
const working = computed(() => busy('save') || busy('generate') || !!st.restarting)
</script>

<template>
  <section class="card settings" aria-labelledby="settings-heading">
    <header class="toolbar">
      <h2 id="settings-heading">Settings</h2>
      <span class="push"></span>
      <Button v-if="!st.restarting" label="Close" size="small" text severity="secondary" aria-label="Close settings" @click="st.open = false" />
    </header>

    <p v-if="st.restarting" role="status" class="restarting">{{ st.restarting }}</p>
    <template v-else-if="v">
      <p class="muted small">
        Every setting of dowser; its Decky panel on the Deck has only the basics (on and off, port, listen address, password). Most changes restart dowserd: the running job stops, a paused game is
        resumed, hooks are taken out of it, and dowser lets go of it.
      </p>
      <Message v-if="st.note" severity="success" closable @close="st.note = ''">{{ st.note }}</Message>

      <fieldset>
        <legend>Access</legend>
        <div class="switch">
          <ToggleSwitch v-model="d.requirePassword" input-id="set-auth" aria-describedby="set-auth-note" />
          <label for="set-auth">Require password</label>
        </div>
        <Message v-if="!d.requirePassword" id="set-auth-note" severity="warn" class="small">
          Off: anyone on your network can read and change game memory, and change these settings.
        </Message>
        <template v-if="d.requirePassword">
          <div class="field">
            <label for="set-password">{{ v.requirePassword ? 'New password' : 'Password' }}</label>
            <Password
              v-model="d.password"
              input-id="set-password"
              :feedback="false"
              toggle-mask
              fluid
              class="narrow"
              :invalid="invalid"
              :input-props="{ autocomplete: 'new-password', 'aria-describedby': 'set-password-hint' }"
            />
            <small id="set-password-hint" class="muted" :class="{ warn: invalid }">
              <template v-if="needsNewPassword">Set one to switch it on: the saved password is shown only in the Deck panel.</template>
              <template v-else>At least {{ MIN_PASSWORD }} characters, no spaces. Empty keeps the current one.</template>
            </small>
          </div>
        </template>
        <div class="row">
          <Button label="Generate a new password" size="small" outlined :disabled="working" @click="generate" />
        </div>
        <Message v-if="st.generated" severity="info" closable @close="st.generated = ''">
          New password saved: <span class="mono">{{ st.generated }}</span>. It is used once Require password is on.
        </Message>
        <div class="field">
          <label for="set-port">Port</label>
          <InputNumber
            v-model="d.port"
            input-id="set-port"
            :min="1024"
            :max="65535"
            :use-grouping="false"
            :input-style="{ width: '8rem' }"
            @input="d.port = typeof $event.value === 'number' ? $event.value : d.port"
          />
        </div>
        <div class="field">
          <label id="set-listen-label" for="set-listen">Listen on</label>
          <Select
            v-model="d.listen"
            input-id="set-listen"
            :options="listenOptions"
            option-label="label"
            option-value="value"
            class="w-listen"
            aria-describedby="set-listen-hint"
          />
          <small id="set-listen-hint" class="muted">Localhost only suits an SSH tunnel.</small>
        </div>
      </fieldset>

      <fieldset>
        <legend>Processes and scans</legend>
        <div class="switch">
          <ToggleSwitch v-model="d.allUsers" input-id="set-users" aria-describedby="set-users-hint" />
          <label for="set-users">All users' processes</label>
        </div>
        <small id="set-users-hint" class="muted">Off lists only the deck user's processes.</small>
        <div class="field">
          <label id="set-workers-label">Scan threads: {{ d.workers >= v.cpus ? `Auto (${v.cpus})` : d.workers }}</label>
          <Slider
            v-model="d.workers"
            class="slider"
            :min="1"
            :max="v.cpus"
            :step="1"
            aria-labelledby="set-workers-label"
            aria-describedby="set-workers-hint"
          />
          <small id="set-workers-hint" class="muted">Fewer leave more CPU for the game.</small>
        </div>
        <details class="hidden-list">
          <summary>Hidden processes ({{ d.hidden.length }}{{ v.hiddenCustom && !d.hiddenDefault ? ', changed' : '' }})</summary>
          <p class="muted small">
            Never listed. Names are matched without .exe, ignoring case; * matches anything.
          </p>
          <form class="row" @submit.prevent="hide">
            <label for="set-hide" class="visually-hidden">Process name to hide</label>
            <InputText id="set-hide" v-model="hideText" size="small" autocomplete="off" spellcheck="false" placeholder="name or pattern*" />
            <Button type="submit" label="Hide it" size="small" outlined :disabled="!hideText.trim()" />
            <Button
              v-if="v.hiddenCustom || !same(d.hidden, v.hidden)"
              label="Reset to the default list"
              size="small"
              text
              severity="secondary"
              :aria-pressed="d.hiddenDefault"
              @click="d.hiddenDefault = true"
            />
          </form>
          <p v-if="d.hiddenDefault" class="muted small">The built-in list is used again once saved.</p>
          <ul v-else class="chips">
            <li v-for="p in d.hidden" :key="p">
              <span class="mono">{{ p }}</span>
              <Button label="Show" size="small" text :aria-label="`Show ${p}`" @click="show(p)" />
            </li>
          </ul>
        </details>
      </fieldset>

      <fieldset>
        <legend>Features</legend>
        <div class="switch">
          <ToggleSwitch v-model="d.debugger" input-id="set-debugger" aria-describedby="set-debugger-hint" />
          <label for="set-debugger">Find what writes and code injection</label>
        </div>
        <small id="set-debugger-hint" class="muted">Off disables the ptrace-based features.</small>
        <div class="switch">
          <ToggleSwitch v-model="d.mcp" input-id="set-mcp" aria-describedby="set-mcp-hint" />
          <label for="set-mcp">AI agent access (MCP)</label>
        </div>
        <small id="set-mcp-hint" class="muted">
          <template v-if="d.mcp">
            Agents connect to /mcp on this address{{ d.requirePassword ? ', with the password as a Bearer token' : '' }};
            they can read and change game memory.
          </template>
          <template v-else>Off: no MCP endpoint.</template>
        </small>
        <template v-if="d.mcp && d.debugger">
          <div class="switch">
            <ToggleSwitch v-model="d.mcpInject" input-id="set-inject" aria-describedby="set-inject-hint" />
            <label for="set-inject">Let agents inject code</label>
          </div>
          <small id="set-inject-hint" class="muted">
            Catchers, scripts, speedhack and unrandomizer for agents; a wrong guess can crash the game.
          </small>
        </template>
      </fieldset>

      <fieldset>
        <legend>Knowledge repositories</legend>
        <HelpNote lead="GitHub repositories with game notes and saved lists; the first is the default.">
          Download from them, and upload as pull requests with a token. Written <span class="mono">owner/name</span> or
          <span class="mono">owner/name@branch</span>. Needs internet on the Deck.
        </HelpNote>
        <ul v-if="d.repos.length" class="repos">
          <li v-for="(r, i) in d.repos" :key="r">
            <span class="mono">{{ r }}</span><span v-if="i === 0" class="muted"> (default)</span>
            <Button label="Remove" size="small" text severity="secondary" :aria-label="`Remove ${r}`" @click="d.repos.splice(i, 1)" />
          </li>
        </ul>
        <p v-else class="muted small">No repository.</p>
        <form class="row" @submit.prevent="addRepo">
          <label for="set-repo" class="visually-hidden">Repository to add</label>
          <InputText id="set-repo" v-model="repoText" size="small" autocomplete="off" spellcheck="false" placeholder="owner/name" />
          <Button type="submit" label="Add" size="small" outlined :disabled="!repoText.trim()" />
        </form>
        <div v-if="d.repos.length" class="field">
          <label for="set-token">{{ v.repoTokenSet ? 'Upload token (set; type to replace)' : 'Upload token (optional)' }}</label>
          <Password
            v-model="d.token"
            input-id="set-token"
            :feedback="false"
            toggle-mask
            fluid
            class="narrow"
            :input-props="{ autocomplete: 'off', 'aria-describedby': 'set-token-hint' }"
          />
          <small id="set-token-hint" class="muted">
            A GitHub token that may open pull requests; kept on the Deck, never shown again. Without one, download only.
          </small>
          <div v-if="v.repoTokenSet && !d.token" class="row">
            <Button
              :label="d.removeToken ? 'Keep the upload token' : 'Remove the upload token'"
              size="small"
              text
              severity="secondary"
              @click="d.removeToken = !d.removeToken"
            />
            <span v-if="d.removeToken" class="muted small">Removed once saved.</span>
          </div>
        </div>
      </fieldset>

      <ErrorNote at="settings" />
      <div class="row">
        <Button label="Save" :disabled="!changed || invalid || working" @click="save" />
        <Button v-if="changed" label="Revert" text severity="secondary" :disabled="working" @click="reset(v)" />
      </div>
      <p class="muted small">Plain HTTP: the password and memory values are not encrypted. Use trusted networks only.</p>
    </template>
    <ErrorNote v-else at="settings" />
  </section>
</template>

<style scoped>
.settings {
  max-width: 40rem;
  margin: 0 auto;
  display: grid;
  gap: 0.75rem;
}
h2 {
  margin: 0;
}
.push {
  flex: 1;
}
fieldset {
  border: 1px solid var(--p-content-border-color);
  border-radius: var(--p-content-border-radius);
  padding: 0.75rem;
  margin: 0;
  display: grid;
  gap: 0.5rem;
  min-width: 0;
}
legend {
  font-weight: 600;
  padding: 0 0.25rem;
}
.field {
  display: grid;
  gap: 0.25rem;
}
.switch {
  display: flex;
  align-items: center;
  gap: 0.5rem;
}
.row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 0.5rem;
}
.small,
small {
  font-size: var(--text-meta);
}
p {
  margin: 0;
}
.warn {
  color: var(--danger-text);
}
.narrow {
  max-width: 20rem;
}
.field > .p-inputnumber {
  justify-self: start;
}
.w-listen {
  width: 16rem;
  max-width: 100%;
}
.slider {
  margin: 0.5rem 0.5rem;
  max-width: 20rem;
}
.restarting {
  margin: 1rem 0;
}
ul {
  list-style: none;
  margin: 0;
  padding: 0;
}
.chips {
  display: flex;
  flex-wrap: wrap;
  gap: 0 0.75rem;
}
.repos li,
.chips li {
  display: flex;
  align-items: center;
  gap: 0.25rem;
}
summary {
  cursor: pointer;
}
.hidden-list[open] > summary {
  margin-bottom: 0.5rem;
}
@media (pointer: coarse) {
  summary {
    min-height: 40px;
    display: flex;
    align-items: center;
  }
}
</style>
