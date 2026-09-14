import { createApp } from 'vue'
import { createPinia } from 'pinia'
import OpenVue from 'openvue/config'
import ConfirmationService from 'openvue/confirmationservice'
import ToastService from 'openvue/toastservice'
import App from './App.vue'
import Dowser from './theme'
import './style.css'

createApp(App)
  .use(createPinia())
  .use(OpenVue, {
    theme: { preset: Dowser, options: { darkModeSelector: 'system', cssLayer: { name: 'openvue', order: 'base, openvue' } } },
    pt: {
      // A Select names itself after its value ("Exact value"), and <label for> cannot name its
      // <span>: point it at the visible label (id `<input-id>-label`), then the value.
      select: {
        label: ({ props }: { props: { inputId?: string } }) =>
          props.inputId ? { 'aria-labelledby': `${props.inputId}-label ${props.inputId}` } : {},
      },
    },
  })
  .use(ConfirmationService)
  .use(ToastService)
  .mount('#app')
