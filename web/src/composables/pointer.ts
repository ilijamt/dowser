import { computed, readonly, ref } from 'vue'

// A touch screen (an iPad, a phone): no hover, no drag and drop, a tap places the caret.
const query = matchMedia('(pointer: coarse)')
const state = ref(query.matches)
query.addEventListener('change', (e) => (state.value = e.matches))

/** True while the main pointer is coarse (touch); follows a change of input device. */
export const coarse = readonly(state)

// A phone's width with 40px touch targets: nine paginator buttons do not fit in one row, seven do.
const phone = matchMedia('(pointer: coarse) and (max-width: 30rem)')
const few = ref(phone.matches)
phone.addEventListener('change', (e) => (few.value = e.matches))

/** Page buttons a paginator shows: three on a phone, so first, previous, next and last fit beside them. */
export const pageLinks = computed(() => (few.value ? 3 : 5))
