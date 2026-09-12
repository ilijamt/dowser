import { createApp } from 'vue'
import { createPinia } from 'pinia'
import OpenVue from 'openvue/config'
import Aura from '@openvue/themes/aura'
import App from './App.vue'
import './style.css'

createApp(App)
  .use(createPinia())
  .use(OpenVue, { theme: { preset: Aura, options: { darkModeSelector: 'system', cssLayer: { name: 'openvue', order: 'base, openvue' } } } })
  .mount('#app')
