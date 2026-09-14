import { ref, watch } from 'vue'
import { api, errorText, type SavedFile, type SavedKind } from '../api'
import { useDaemonStore } from '../stores/daemon'

/**
 * The attached game's saved lists of one kind, reloaded when another game is attached.
 * `error` says why saving is unavailable (no data folder), if it is.
 */
export function useSavedFiles(kind: SavedKind, opts: { enabled?: () => boolean } = {}) {
  const daemon = useDaemonStore()
  const files = ref<SavedFile[]>([])
  const error = ref('')

  async function load() {
    if (!(opts.enabled?.() ?? true)) {
      files.value = []
      return
    }
    try {
      files.value = await api.files(kind)
      error.value = ''
    } catch (e) {
      files.value = []
      error.value = errorText(e)
    }
  }

  // Saved lists are per game. Separate sources, so a poll's fresh `proc` object with the
  // same name does not count as a change.
  watch(
    [() => daemon.proc?.name, () => opts.enabled?.() ?? true],
    ([name]) => (name ? void load() : (files.value = [])),
    { immediate: true },
  )

  return { files, error, load }
}
