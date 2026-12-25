<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, ref, watch } from 'vue'
import { errorText, request, windows, type Browser, type ConnectionStatus, type ControllerState, type Status } from './api'
import { controllerLabels } from './labels'
import Icon from './Icon.vue'
import colorIcon from '../artwork/icon.svg'
import monoIcon from '../src-tauri/icons/tray-mono.png'

const props = defineProps<{ status: Status }>()
const emit = defineEmits<{ refresh: [] }>()
const browser = ref<Browser>('chrome')
const browsers = { chrome: 'Chrome', edge: 'Edge' }
const address = computed(() => browser.value + '://extensions/')
const browserName = computed(() => browsers[browser.value])
const checkingConnection = ref(false)
const checkedAt = ref('')
const checkFailure = ref('')
const justChecked = ref(false)
const recent = ref({ chrome: false, edge: false })
const connected = computed(() => recent.value[browser.value])
const extensionError = ref('')
const controller = ref<ControllerState>()
const controllerError = ref('')
const checkingController = ref(false)
async function checkController() {
  if (checkingController.value) return
  checkingController.value = true
  controllerError.value = ''
  try {
    const result = await request<{ connection: ControllerState }>({ action: 'checkController' })
    controller.value = result.connection
  } catch (error) {
    controller.value = undefined
    controllerError.value = errorText(error)
  } finally {
    checkingController.value = false
  }
}
onActivated(() => {
  checkController()
  window.addEventListener('focus', checkController)
})
onDeactivated(() => window.removeEventListener('focus', checkController))
const expiryTimers: Partial<Record<Browser, ReturnType<typeof setTimeout>>> = {}
let feedbackTimer: ReturnType<typeof setTimeout>

function syncConnection(state: ConnectionStatus) {
  extensionError.value = state.extensionError || ''
  for (const key of Object.keys(browsers) as Browser[]) {
    clearTimeout(expiryTimers[key])
    const remaining = state.browserTtlMs[key]
    recent.value[key] = remaining > 0 && !extensionError.value
    if (recent.value[key]) {
      expiryTimers[key] = setTimeout(() => { recent.value[key] = false }, remaining)
    }
  }
}

watch(() => props.status, state => {
  checkFailure.value = ''
  syncConnection(state)
}, { immediate: true })

async function checkConnection() {
  if (checkingConnection.value) return
  checkingConnection.value = true
  checkFailure.value = ''
  justChecked.value = false
  clearTimeout(feedbackTimer)
  // Start immediately, but keep the pressed state perceptible on a fast local reply.
  const visible = new Promise(resolve => setTimeout(resolve, 420))
  let timeout: ReturnType<typeof setTimeout> | undefined
  try {
    const state = await Promise.race([
      request<ConnectionStatus>({ action: 'checkConnection' }),
      new Promise<never>((_, reject) => {
        timeout = setTimeout(() => reject(new Error('助手响应超时，请重试。')), 8000)
      }),
    ])
    syncConnection(state)
  } catch (e) {
    checkFailure.value = errorText(e)
  } finally {
    clearTimeout(timeout)
    await visible
    checkedAt.value = new Date().toLocaleTimeString('zh-CN', { hour12: false })
    checkingConnection.value = false
    justChecked.value = true
    feedbackTimer = setTimeout(() => { justChecked.value = false }, 1800)
  }
}

const problem = computed(() => checkFailure.value || extensionError.value)
const checkLabel = computed(() => {
  if (checkingConnection.value) return '检查中…'
  if (problem.value) return justChecked.value ? '检查失败' : '重新检查'
  if (justChecked.value) return connected.value ? '检查通过' : '未检测到'
  return checkedAt.value ? '重新检查' : '检查连接'
})

onBeforeUnmount(() => {
  Object.values(expiryTimers).forEach(clearTimeout)
  clearTimeout(feedbackTimer)
  clearTimeout(copyTimer)
})

const copied = ref('')
const preparing = ref(false)
const notice = ref('')
const connectionError = ref('')

function choose(value: Browser) {
  if (value === browser.value || checkingConnection.value) return
  browser.value = value
  checkedAt.value = checkFailure.value = ''
  justChecked.value = false
  notice.value = connectionError.value = copied.value = ''
}

async function prepare() {
  checkedAt.value = checkFailure.value = ''
  justChecked.value = false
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
      connectionError.value = '复制失败，请检查剪贴板权限后重试。'
      return
    } finally {
      field.remove()
    }
  }
  copied.value = value
  clearTimeout(copyTimer)
  copyTimer = setTimeout(() => { copied.value = '' }, 1800)
}

const trayLabel = windows ? '托盘图标' : '菜单栏图标'
const trayStyles = [
  { name: '彩色', mono: false, icon: colorIcon },
  { name: '单色', mono: true, icon: monoIcon },
]
const monochrome = ref(props.status.monochromeTray)
const trayBusy = ref(false)
const trayError = ref('')

async function setTrayIcon(mono: boolean) {
  if (trayBusy.value || mono === monochrome.value) return
  trayBusy.value = true
  trayError.value = ''
  try {
    await request({ action: 'setTrayIcon', monochrome: mono })
    monochrome.value = mono
  } catch (e) {
    trayError.value = errorText(e)
  } finally {
    trayBusy.value = false
  }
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
          <span class="tag" :class="{ ok: !checkingConnection && !problem && connected }">
            {{ checkingConnection ? '检查中…' : problem ? '检查失败' : connected ? '近期已连接' : '未检测到连接' }}
          </span>
        </div>
        <div class="line">
          <button v-for="(name, key) in browsers" :key="key" class="plain" :disabled="preparing || checkingConnection"
            :aria-pressed="key === browser" @click="choose(key)">{{ name }}</button>
        </div>
      </div>
      <div class="step">
        <div>
          <div class="row">
            <div><strong>允许 {{ browserName }} 与本机助手通信</strong>
              <p>点击后为该浏览器注册本机宿主。每个浏览器需分别准备。</p>
            </div>
            <button class="primary" :disabled="preparing || checkingConnection" @click="prepare">{{ preparing ? '准备中…' : '准备扩展' }}</button>
          </div>
          <p v-if="notice" class="success" role="status">{{ notice }}</p>
          <p v-if="connectionError || extensionError" role="alert" class="error">{{ connectionError || extensionError }}</p>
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
        <div class="row connection">
          <div>
            <strong>点击 {{ browserName }} 工具栏里的 FlClash Helper</strong>
            <p>请保持开发者模式开启。扩展随助手更新，下次使用时自动加载。</p>
            <p class="result" role="status" aria-live="polite" aria-atomic="true"
              :class="checkingConnection ? 'progress' : problem ? 'error' : connected ? 'success' : checkedAt ? 'caution' : ''">
              <template v-if="checkingConnection">正在检查 {{ browserName }} 扩展的通信记录…</template>
              <template v-else>
                <span v-if="checkedAt" class="timestamp">上次检查 {{ checkedAt }}</span>
                <span v-if="problem">检查失败 · {{ problem }}</span>
                <span v-else-if="connected">近 2 分钟内已收到 {{ browserName }} 扩展消息。</span>
                <span v-else-if="checkedAt">近 2 分钟未收到消息，请点击 {{ browserName }} 工具栏中的扩展后重试。</span>
                <span v-else>等待 {{ browserName }} 扩展发来消息。</span>
              </template>
            </p>
          </div>
          <button class="plain probe" :disabled="checkingConnection || preparing" :aria-busy="checkingConnection"
            :class="{ pending: checkingConnection, passed: justChecked && connected && !problem,
              missed: justChecked && !connected && !problem, failed: justChecked && problem }" @click="checkConnection">
            <span v-if="checkingConnection" class="spinner" aria-hidden="true"></span>
            <Icon v-else-if="justChecked && connected && !problem" name="check" />
            <Icon v-else name="search" />
            {{ checkLabel }}
          </button>
        </div>
      </div>
    </section>
    <section class="box">
      <div class="row">
        <div>
          <strong>请求域名 · 近期连接</strong>
          <p role="status" :class="checkingController ? '' : controllerError || controller === 'unavailable' || controller === 'unreadable' ? 'error' : controller === 'available' ? 'success' : 'caution'">
            {{ checkingController ? '正在检查 FlClash 外部控制器…' : controllerError || (controller && controllerLabels[controller]) }}
          </p>
        </div>
        <button class="plain" :disabled="checkingController" @click="checkController"><Icon name="refresh"/>{{ checkingController ? '检查中…' : '重新检查' }}</button>
      </div>
      <p>助手自动读取本机控制器配置，后台采集同域名连接的分流结果。记录只在内存中保留 5 分钟，退出助手即清除。密钥不会发给扩展。</p>
    </section>
    <section class="box tray-style">
      <div class="row">
        <div>
          <strong>{{ trayLabel }}</strong>
          <p v-if="trayError" class="error" role="alert">{{ trayError }}</p>
          <p v-else role="status">{{ trayBusy ? '正在切换…' : windows ? '仅更改任务栏通知区域的图标。' : '单色图标随菜单栏背景自动切换深浅。' }}</p>
        </div>
        <div class="line" role="group" :aria-label="trayLabel" :aria-busy="trayBusy">
          <button v-for="style in trayStyles" :key="style.name" class="plain"
            :disabled="trayBusy" :aria-pressed="monochrome === style.mono" @click="setTrayIcon(style.mono)">
            <img :src="style.icon" width="18" height="18" alt="" :class="{ template: style.mono && !windows }">
            {{ style.name }}
            <Icon v-if="monochrome === style.mono" name="check" :size="14" />
          </button>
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
        <p>安装期间助手可能重启。扩展会随助手更新，通常无需手动重新加载。</p>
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
.tray-style .plain { gap: 7px; width: 100px; height: 38px }
.tray-style .template { filter: brightness(.22) }
.step { display: grid; align-items: start; grid-template-columns: 23px minmax(0,1fr); gap: 11px; border-top: 1px solid var(--edge); padding: 12px 0 }
.step::before { counter-increment: step; content: counter(step); background: #e5f6ef; color: #04745a; border-radius: 50%; text-align: center; line-height: 23px; font-size: 12px; font-weight: 630 }
.step strong { font-size: 14px; line-height: 23px }
.step p { margin-top: 3px; line-height: 1.55 }
.copyfield { display: flex; align-items: center; flex-wrap: wrap; background: #f3f6fa; border-radius: 9px; margin-top: 8px; padding: 6px 7px 6px 12px; gap: 6px }
.copyfield code { font: 12px/1.55 ui-monospace, Menlo, Consolas, monospace; overflow-wrap: anywhere; color: #2f4762; flex: 1 1 235px }
.copyfield .plain { font-size: 12px; border-radius: 7px }
.caption { font-size: 12px; color: var(--muted) }
.connection > div { flex: 1 1 320px; min-width: 0 }
.result { min-height: 21px }
.result.progress { color: var(--blue) }
.timestamp { font-variant-numeric: tabular-nums; margin-right: 9px; font-size: 12px; color: var(--muted) }
.probe { min-width: 114px; transition: background-color .15s, color .15s }
.connection .probe.pending { color: var(--blue); border-color: #b7cdfc; background: #eef4ff; opacity: 1; cursor: progress }
.connection .probe.passed { color: var(--teal); border-color: #9adcc4; background: #e3f7ef }
.connection .probe.missed { color: #915309; border-color: #f2cf9a; background: #fff6e7 }
.connection .probe.failed { color: #ad3649; border-color: #efbfca; background: #fff0f2 }
.spinner { width: 14px; height: 14px; border-radius: 50%; border: 2px solid #bdcff5; border-top-color: currentColor; animation: spin .7s linear infinite }
@keyframes spin { to { transform: rotate(360deg) } }
@media (prefers-reduced-motion: reduce) { .spinner { animation: none } }
.rec:focus { outline: 2px solid #14a584 }
</style>
