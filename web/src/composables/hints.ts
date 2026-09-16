import { ref, watch } from 'vue'

const KEY = 'dowser.hints'

/** Whether the one-line help notes (HelpNote) show; off once learned, remembered. */
export const hints = ref(localStorage.getItem(KEY) !== 'off')
watch(hints, (on) => localStorage.setItem(KEY, on ? 'on' : 'off'))
