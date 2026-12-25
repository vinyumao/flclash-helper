<script setup lang="ts">
import { computed, onActivated, ref } from 'vue'
import { errorText, request, windows, type Browser, type Status } from './api'
import Icon from './Icon.vue'

const props = defineProps<{ status: Status; loading: boolean }>()
const emit = defineEmits<{ refresh: [] }>()
const browser = ref<Browser>('chrome')
const browsers = { chrome: 'Chrome', edge: 'Edge' }
const address = computed(() => browser.value + '://extensions/')
const browserName = computed(() => browsers[browser.value])
const connected = computed(() => props.status.browsers?.[browser.value] ?? false)
const copied = ref('')
const preparing = ref(false)
const notice = ref('')
const connectionError = ref('')

function choose(value: Browser) {
  browser.value = value
  notice.value = connectionError.value = copied.value = ''
}

async function prepare() {
  preparing.value = true
  connectionError.value = notice.value = ''
  try {
    await request({ action: 'prepare', browser: browser.value })
    notice.value = browserName.value + ' 本机通信已准备好，请继续加载扩展。'
    emit('refresh')
  } catch (e) {
    connectionError.value = errorText(e)
  } finally {
    preparing.value = false
  }
}

async function folder() {
  connectionError.value = ''
  try {
    await request({ action: 'folder' })
  } catch (e) {
    connectionError.value = errorText(e)
  }
}

let copyTimer: ReturnType<typeof setTimeout>
async function copy(value: string) {
  connectionError.value = ''
  try {
    await navigator.clipboard.writeText(value)
  } catch {
    // Some desktop WebViews only expose the synchronous copy command.
    const field = document.createElement('textarea')
    field.value = value
    field.style.position = 'fixed'
    field.style.opacity = '0'
    document.body.append(field)
    try {
      field.select()
      if (!document.execCommand('copy')) throw new Error()
    } catch {
      connectionError.value = '复制失败，请选择上方文字并手动复制。'
      return
    } finally {
      field.remove()
    }
  }
  copied.value = value
  clearTimeout(copyTimer)
  copyTimer = setTimeout(() => { copied.value = '' }, 1800)
}

const recording = ref(false)
const keyError = ref('')
const keyBusy = ref(false)

async function shortcut(value: string) {
  recording.value = false
  keyError.value = ''
  keyBusy.value = true
  try {
    await request({ action: 'shortcut', value })
    emit('refresh')
  } catch (e) {
    keyError.value = errorText(e)
  } finally {
    keyBusy.value = false
  }
}

function capture(event: KeyboardEvent) {
  if (!recording.value) return
  event.preventDefault()
  if (event.key === 'Escape') {
    recording.value = false
    return
  }
  if (!(event.ctrlKey || event.altKey || event.metaKey) || !/^(Key[A-Z]|Digit\d)$/.test(event.code)) return
  const parts = [event.ctrlKey && 'Ctrl', event.altKey && 'Alt', event.shiftKey && 'Shift', event.metaKey && 'Super', event.code.slice(-1)]
  shortcut(parts.filter(Boolean).join('+'))
}

interface Update { version: string | null; body?: string }
const update = ref<Update>()
const dialog = ref<HTMLDialogElement>()
const updateError = ref('')
const checking = ref(false)
const installing = ref(false)
const installed = ref(false)

let pendingDialog = false
function showOffer() {
  if (pendingDialog && dialog.value?.isConnected) {
    dialog.value.showModal()
    pendingDialog = false
  }
}
onActivated(showOffer)

async function checkUpdate() {
  checking.value = true
  update.value = undefined
  updateError.value = ''
  try {
    update.value = await request<Update>({ action: 'checkUpdate' })
    pendingDialog = !!update.value.version
    showOffer()
  } catch (e) {
    updateError.value = errorText(e)
  } finally {
    checking.value = false
  }
}

async function install() {
  installing.value = true
  updateError.value = ''
  try {
    await request({ action: 'installUpdate' })
    installed.value = true
    dialog.value?.close()
  } catch (e) {
    updateError.value = errorText(e)
  } finally {
    installing.value = false
  }
}
</script>

<template>
  <div class="preferences">
    <section class="box install">
      <div class="row heading">
        <div class="line">
          <h2>本地安装扩展</h2>
          <span class="tag" :class="{ ok: connected }">
            {{ connected ? '已连接' : '未验证' }}
          </span>
        </div>
        <div class="line">
          <button v-for="(name, key) in browsers" :key="key" class="plain" :disabled="preparing"
            :aria-pressed="key === browser" @click="choose(key)">{{ name }}</button>
        </div>
      </div>
      <div class="step">
        <div>
          <div class="row">
            <div><strong>允许 {{ browserName }} 与本机助手通信</strong>
              <p>点击后为该浏览器注册本机宿主。每个浏览器需分别准备。</p>
            </div>
            <button class="primary" :disabled="preparing" @click="prepare">{{ preparing ? '准备中…' : '准备扩展' }}</button>
          </div>
          <p v-if="notice" class="success" role="status">{{ notice }}</p>
          <p v-if="connectionError || status.extensionError" role="alert" class="error">{{ connectionError || status.extensionError }}</p>
        </div>
      </div>
      <div class="step">
        <div>
          <strong>把下方地址粘贴到 {{ browserName }} 地址栏，打开后启用「开发者模式」</strong>
          <div class="copyfield">
            <code>{{ address }}</code>
            <button class="plain" @click="copy(address)"><Icon name="copy"/>{{ copied === address ? '已复制' : '复制地址' }}</button>
          </div>
        </div>
      </div>
      <div class="step">
        <div>
          <strong>点击「{{ browser === 'edge' ? '加载解压缩' : '加载已解压的扩展程序' }}」，选择下方文件夹</strong>
          <p>选中包含 manifest.json 的整个 extension 文件夹。安装后请勿移动或删除。</p>
          <div v-if="status.extensionPath" class="copyfield">
            <code>{{ status.extensionPath }}</code>
            <div class="line">
              <button class="plain" @click="copy(status.extensionPath)"><Icon name="copy"/>{{ copied === status.extensionPath ? '已复制' : '复制路径' }}</button>
              <button class="plain" @click="folder"><Icon name="folder"/>{{ windows ? '在资源管理器中打开' : '在 Finder 中打开' }}</button>
            </div>
          </div>
          <p v-else class="error">未找到扩展目录，请重新准备扩展。</p>
          <p class="caption">在选择窗口按 {{ windows ? 'Ctrl + L' : '⇧⌘G' }}，粘贴路径并回车，再点「{{ windows ? '选择文件夹' : '选择' }}」。</p>
        </div>
      </div>
      <div class="step">
        <div class="row">
          <div><strong>点击 {{ browserName }} 工具栏里的 FlClash Helper</strong>
            <p>请确认扩展已启用。升级后在扩展页点「重新加载」。</p>
            <p v-if="connected" class="success">{{ browserName }} 近期已连接本机助手。</p>
          </div>
          <button class="plain" :disabled="loading" @click="emit('refresh')">{{ loading ? '检查中…' : '检查连接' }}</button>
        </div>
      </div>
    </section>
    <section class="box">
      <div class="row">
        <strong>全局快捷键</strong>
        <div class="line">
          <button class="plain rec" :disabled="keyBusy" @click="($event.currentTarget as HTMLButtonElement).focus(); recording = true"
            @keydown="capture" @blur="recording = false">
            {{ recording ? '请按组合键' : status.shortcut?.replace('Super', windows ? 'Win' : '⌘') || '点击录入' }}
          </button>
          <button class="plain" :disabled="keyBusy || !status.shortcut" @click="shortcut('')">清除</button>
        </div>
      </div>
      <p v-if="recording">请使用 Ctrl、Alt 或 {{ windows ? 'Win' : 'Command' }} 加字母或数字，可搭配 Shift。按 Esc 取消。</p>
      <p v-else-if="keyError || status.shortcutError" class="error" role="alert">{{ keyError || status.shortcutError }}</p>
      <p v-else>{{ status.shortcut ? '按组合键打开添加规则面板。' : '默认未设置。仅在点击录入后读取按键。' }}</p>
    </section>
    <section class="box">
      <div class="row">
        <div><strong>软件更新</strong><p>当前版本 {{ status.version }} · GitHub Releases</p></div>
        <button class="plain" :disabled="checking || installing" @click="checkUpdate">{{ checking ? '正在检查…' : '检查更新' }}</button>
      </div>
      <p v-if="updateError" class="error" role="alert">{{ updateError }}</p>
      <p v-else-if="update?.version === null" class="success">{{ update.body || '已是最新版本。' }}</p>
      <p v-else-if="installed">安装请求已完成，请在助手重启后核对版本。</p>
      <dialog ref="dialog" @cancel="installing && $event.preventDefault()">
        <h2>更新到 {{ update?.version }}</h2>
        <p>{{ update?.body || '此版本未提供变更说明。' }}</p>
        <p>安装期间助手可能重启。完成后请到浏览器扩展页重新加载扩展。</p>
        <p v-if="updateError" class="error" role="alert">{{ updateError }}</p>
        <div class="line">
          <button class="plain" :disabled="installing" @click="dialog?.close()">稍后</button>
          <button class="primary" :disabled="installing" @click="install">{{ installing ? '正在安装…' : '下载并安装' }}</button>
        </div>
      </dialog>
    </section>
    <div class="row"><strong>数据存储</strong><span class="caption">仅本机 · 不跨设备同步</span></div>
  </div>
</template>

<style scoped>
.install { gap: 0; padding: 0 16px; counter-reset: step }
.heading { padding: 12px 0 }
.heading .plain, .copyfield .plain { height: 30px }
.plain[aria-pressed=true] { color: var(--teal); background: #e7f7f1; border-color: #addfce }
.step { display: grid; align-items: start; grid-template-columns: 23px minmax(0,1fr); gap: 11px; border-top: 1px solid var(--edge); padding: 12px 0 }
.step::before { counter-increment: step; content: counter(step); background: #e5f6ef; color: #04745a; border-radius: 50%; text-align: center; line-height: 23px; font-size: 12px; font-weight: 630 }
.step strong { font-size: 14px; line-height: 23px }
.step p { margin-top: 3px; line-height: 1.55 }
.copyfield { display: flex; align-items: center; flex-wrap: wrap; background: #f3f6fa; border-radius: 9px; margin-top: 8px; padding: 6px 7px 6px 12px; gap: 6px }
.copyfield code { font: 12px/1.55 ui-monospace, Menlo, Consolas, monospace; overflow-wrap: anywhere; user-select: all; color: #2f4762; flex: 1 1 235px }
.copyfield .plain { font-size: 12px; border-radius: 7px }
.caption { font-size: 12px; color: var(--muted) }
.rec:focus { outline: 2px solid #14a584 }
</style>
