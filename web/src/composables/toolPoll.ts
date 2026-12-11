import { watch } from 'vue'
import { usePoll } from '../poll'
import { useDaemonStore } from '../stores/daemon'
import { useToolsStore, type Tool } from '../stores/tools'
import { useRates } from './rates'

/**
 * A tool card's store poll: `load` every second while the card is open on the scan screen
 * and a process is attached, with calls per second from its counters (`take`). Another
 * process calls `forget` (drop what the card showed) and loads again if the card is open.
 */
export function useToolPoll(tool: Tool, load: () => Promise<unknown>, forget: () => void) {
  const daemon = useDaemonStore()
  const tools = useToolsStore()
  const active = () => tools.screen && tools.open[tool] && !!daemon.proc
  const { rates, take, reset } = useRates(active)
  void usePoll(load, 1000, { visibleOnly: true, active }).start()
  watch(
    () => daemon.proc?.pid,
    () => {
      reset()
      forget()
      if (active()) void load()
    },
  )
  return { rates, take, active }
}
