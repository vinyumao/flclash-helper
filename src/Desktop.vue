<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { listen } from '@tauri-apps/api/event'
import { errorText, request, type Status, type View } from './api'
import logo from '../artwork/icon.svg'
import Rules from './Rules.vue'
import Settings from './Settings.vue'
import Setup from './Setup.vue'

type Page = Exclude<View, 'quick'>
const props = defineProps<{ view: Page }>()
const view = ref<Page>(props.view)
const views = { setup: '接入 FlClash', rules: '管理规则', settings: '扩展与设置' }
const status = ref<Status>()
const error = ref('')
const revision = ref(0)
const loading = ref(false)
let sequence = 0

async function refresh() {
  const id = ++sequence
  loading.value = true
  try {
    const data = await request<Status>({ action: 'status' })
    if (id === sequence) {
      status.value = data
      error.value = ''
    }
  } catch (cause) {
    if (id === sequence) error.value = errorText(cause)
  } finally {
    if (id === sequence) loading.value = false
  }
}

async function open(view: View) {
  try {
    await request({ action: 'open', view })
  } catch (cause) {
    error.value = errorText(cause)
  }
}

function navigate(page: Page) {
  if (view.value !== page) {
    // External navigation (tray or extension) can arrive during a dialog.
    document.querySelector<HTMLDialogElement>('dialog[open]')?.close()
    view.value = page
  }
  revision.value++
  void refresh()
}

onMounted(async () => {
  let notified = false
  await listen<Page>('navigate', ({ payload }) => {
    notified = true
    navigate(payload)
  })
  await listen('refresh', () => {
    revision.value++
    refresh()
  })
  try {
    const latest = await request<{ view: Page }>({ action: 'currentView' })
    if (!notified) navigate(latest.view)
  } catch (cause) {
    if (!notified) error.value = errorText(cause)
  }
})
</script>

<template>
  <main class="desktop">
    <header>
      <strong><img :src="logo" width="20" height="20" alt="">FlClash Helper</strong>
      <nav>
        <button v-for="(name, key) in views" :key="key" :aria-current="key === view ? 'page' : undefined"
          :disabled="key === view" @click="open(key)">{{ name }}</button>
      </nav>
    </header>
    <p v-if="error" class="error" role="alert">{{ error }} <button @click="refresh">重试</button></p>
    <KeepAlive>
      <Rules v-if="view === 'rules'" :revision="revision" :count="status?.count" @add="open('quick')"/>
      <Settings v-else-if="view === 'settings' && status" :status="status" :loading="loading" @refresh="refresh"/>
      <Setup v-else-if="status" :status="status" :loading="loading" :unavailable="!!error" @refresh="refresh" @add="open('quick')"/>
    </KeepAlive>
    <p v-if="!status && loading && view !== 'rules'" class="waiting">正在读取助手状态…</p>
  </main>
</template>

<style scoped>
.desktop { display: flex; flex-direction: column; height: 100vh }
header, strong, nav { display: flex; align-items: center; gap: 8px }
header { padding: 8px 18px; min-height: 47px; justify-content: space-between; background: #f7f9fc; border-bottom: 1px solid var(--edge); font-size: 13px; flex-wrap: wrap }
nav { gap: 3px }
nav button { color: #607288; padding: 5px 10px; border-radius: 8px; font-size: 13px }
nav button:enabled:hover { color: var(--ink); background: #e9eef4 }
nav button:disabled { background: #192d44; color: white; opacity: 1 }
.error, .waiting { margin: 12px 20px }
@media (max-width: 480px) { header { padding: 8px 12px } nav button { padding: 5px 7px } }
</style>

<style>
.preferences { overflow: auto; min-height: 0; padding: 14px 20px; display: flex; flex-direction: column; gap: 12px; font-size: 13px }
.preferences h2 { font-size: 17px }
.preferences p { color: var(--muted); line-height: 1.65; overflow-wrap: anywhere }
.preferences .box { border: 1px solid #dee6ed; border-radius: 12px; padding: 12px 16px; display: grid; gap: 9px }
.preferences .row, .preferences .line { display: flex; align-items: center; gap: 9px; flex-wrap: wrap }
.preferences .row { justify-content: space-between }
.preferences .primary, .preferences .plain, .preferences select {
  height: 34px; padding: 0 11px; border-radius: 8px; font-size: 13px; cursor: pointer;
}
.preferences .primary { background: #14283b; color: white; padding: 0 15px }
.preferences .primary:enabled:hover { background: #264662 }
.preferences .plain, .preferences select { border: 1px solid #dce4ed; background: white; color: #35465b }
.preferences .plain:enabled:hover { background: #f0f5f9 }
.preferences .tag { color: #586b83; background: #eef2f7; display: inline-flex; align-items: center; gap: 6px; border-radius: 24px; padding: 4px 10px; font-size: 12px; white-space: nowrap }
.preferences .tag::before { content: ''; background: currentColor; width: 6px; height: 6px; border-radius: 50% }
.preferences .tag.ok { color: var(--teal); background: #e3f7ef }
.preferences .success { color: var(--teal) }
.preferences .caution { color: #995b09 }
.desktop .error { color: #b3404e; overflow-wrap: anywhere }
.preferences dialog { width: min(440px,90vw); color: var(--ink); border: 0; padding: 20px; border-radius: 16px; box-shadow: 0 16px 66px #12283c4f }
.preferences dialog::backdrop { background: #16283f55 }
.preferences dialog p { margin-top: 10px; white-space: pre-line }
.preferences dialog .line { justify-content: flex-end; margin-top: 20px }
@media (max-width: 600px) { .preferences { padding: 12px } .preferences .box { padding: 11px } }
</style>
