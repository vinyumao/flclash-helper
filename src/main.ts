import { createApp } from 'vue'
import './style.css'
import Quick from './Quick.vue'

if (import.meta.env.MODE === 'extension') {
  document.documentElement.classList.add('extension')
  createApp(Quick).mount('#app')
} else {
  const view = new URLSearchParams(location.search).get('view')
  if (view === 'quick') createApp(Quick).mount('#app')
  else {
    const { default: Desktop } = await import('./Desktop.vue')
    createApp(Desktop, { view: view === 'rules' || view === 'settings' ? view : 'setup' }).mount('#app')
  }
}
