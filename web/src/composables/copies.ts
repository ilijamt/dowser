import { ref } from 'vue'

/**
 * "Every copy" for the Unity card: writes also go to the copies a game keeps of an object (one
 * per frame, say), which would otherwise overwrite the change. One setting for the browser, the
 * dictionary editor and presets.
 */
export const everyCopy = ref(true)
