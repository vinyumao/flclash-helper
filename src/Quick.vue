<script setup lang="ts">
import { computed, nextTick, onMounted, ref } from 'vue'
import Icon from './Icon.vue'
import logo from '../artwork/icon.svg'
import { extractHost } from './address'
import { errorText, extension, request, windows, type Policy, type Preview, type Result, type Status, type View } from './api'
import { policyNames, resultText } from './labels'
import { needsMigration, prepareReload } from './extensionUpdate'

const actions = [
  { policy: 'direct', icon: 'arrow-up-right' },
  { policy: 'proxy', icon: 'send' },
  { policy: 'reject', icon: 'ban' },
] as const
const mode = ref<'manual' | 'current' | 'edit'>(extension ? 'current' : 'manual')
const input = ref<HTMLTextAreaElement>()
const text = ref('')
const host = ref('')
const tabHint = ref('')
const preview = ref<Preview>()
const exact = ref(false)
const expanded = ref(false)
const checking = ref(false)
const saving = ref(false)
const status = ref<Status>()
const statusError = ref('')
const migrating = ref(extension && needsMigration())
const updateHint = ref('')
const invalid = ref('')
const actionError = ref('')
const result = ref<Result>()
const failed = ref<{ action: 'set' | 'remove' | 'undo'; policy?: Policy }>()
const selected = computed(() => preview.value?.rule?.policy)
const inherited = computed(() => preview.value?.inherited)
const parent = computed(() => inherited.value?.kind === 'suffix' ? inherited.value : null)
const domain = computed(() => preview.value?.kind === 'suffix' || preview.value?.kind === 'exact')
const coverage = computed(() => {
  const s = status.value
  if (!s) return '查看接入'
  if (!s.connected) return '待接入 FlClash'
  return s.connected === s.total ? '全部订阅' : '已接入 ' + s.connected + '/' + s.total + ' 个订阅'
})

let statusId = 0
async function loadStatus(initial = false) {
  const id = ++statusId
  try {
    const data = await request<Status>({ action: 'status' })
    if (id === statusId) {
      status.value = data
      statusError.value = ''
      if (extension && initial) {
        updateHint.value = prepareReload(data.extensionVersion, () => {
          updateHint.value = '扩展更新中断，下次打开时会重试。'
        })
      }
    }
  } catch (error) {
    if (id === statusId) {
      status.value = undefined
      statusError.value = errorText(error)
    }
  }
}

// Discard any response for an earlier keystroke, tab or matching scope.
let generation = 0
let delay: ReturnType<typeof setTimeout>
function invalidate() {
  ++generation
  clearTimeout(delay)
  preview.value = undefined
  invalid.value = actionError.value = ''
  failed.value = undefined
  checking.value = false
}

async function lookup() {
  invalidate()
  if (!host.value) return
  checking.value = true
  const id = generation
  try {
    const data = await request<Preview>({ action: 'preview', host: host.value, exact: exact.value })
    if (id === generation) preview.value = data
  } catch (error) {
    if (id !== generation) return
    if (mode.value === 'current' && !result.value && !exact.value) manual(errorText(error))
    else invalid.value = errorText(error)
  } finally {
    if (id === generation) checking.value = false
  }
}

function change(value: string) {
  invalidate()
  host.value = ''
  text.value = value
  result.value = undefined
  expanded.value = exact.value = false
  if (!value.trim()) return
  try {
    host.value = extractHost(value)
    checking.value = true
    delay = setTimeout(lookup, 150)
  } catch (error) {
    invalid.value = errorText(error)
  }
}

function manual(reason = '') {
  mode.value = 'manual'
  tabHint.value = reason
  change('')
  nextTick(() => input.value?.focus())
}

async function readTab() {
  mode.value = 'current'
  tabHint.value = ''
  change('')
  const id = generation
  checking.value = true
  try {
    const [tab] = await chrome.tabs.query({ active: true, currentWindow: true })
    if (id !== generation) return
    if (!tab?.url || tab.pendingUrl || !/^https?:\/\//i.test(tab.url)) {
      manual('当前页无法识别地址，请手动输入。')
      return
    }
    host.value = extractHost(tab.url)
    await lookup()
  } catch {
    if (id === generation) manual('当前页无法识别地址，请手动输入。')
  }
}

function scope(value: boolean) {
  exact.value = value
  expanded.value = false
  result.value = undefined
  lookup()
}

async function write(action: 'set' | 'remove' | 'undo', policy?: Policy) {
  const rule = preview.value
  if (saving.value) return
  const message = action === 'undo'
    ? result.value?.token && { action, token: result.value.token }
    : rule && { action, target: rule.target, kind: rule.kind, policy }
  if (!message) return
  const id = generation
  saving.value = true
  actionError.value = ''
  failed.value = undefined
  try {
    const response = await request<Result>(message)
    if (id !== generation) return
    result.value = response
    expanded.value = false
    if (mode.value === 'manual') {
      mode.value = 'edit'
      text.value = ''
    }
    await Promise.all([lookup(), loadStatus()])
  } catch (error) {
    if (id === generation) {
      actionError.value = errorText(error)
      failed.value = { action, policy }
    }
  } finally {
    saving.value = false
  }
}

async function open(view?: View) {
  failed.value = undefined
  try {
    if (view) await request({ action: 'open', view })
    else if (import.meta.env.MODE !== 'extension') await request({ action: 'hide' })
    if (extension) window.close()
  } catch (error) {
    actionError.value = errorText(error)
  }
}

function retry() {
  if (extension && tabHint.value && !text.value) readTab()
  refresh()
}

function refresh() {
  loadStatus()
  if (!saving.value && host.value) lookup()
}

onMounted(async () => {
  const initialStatus = loadStatus(true)
  if (import.meta.env.MODE === 'extension') {
    if (migrating.value) {
      await initialStatus
      migrating.value = false
    }
    readTab()
    const changed = () => { if (mode.value === 'current') readTab() }
    chrome.tabs.onActivated.addListener(changed)
    chrome.tabs.onUpdated.addListener((_, info, tab) => {
      if (tab.active && (info.url || info.status === 'loading')) changed()
    })
  } else {
    manual()
    const { listen } = await import('@tauri-apps/api/event')
    await listen('quick-open', () => { manual(); loadStatus() })
    await listen('refresh', refresh)
    window.addEventListener('keydown', e => { if (e.key === 'Escape') open() })
  }
})
</script>

<template>
  <main v-if="migrating" class="panel"><section role="status">正在更新扩展，完成后请再次点开图标。</section></main>
  <main v-else class="panel" :class="{ windows }">
    <header>
      <div class="line">
        <button v-if="extension && mode !== 'current' && !tabHint" class="close" aria-label="返回当前网页"
          :disabled="saving" @click="readTab"><Icon name="chevron-left"/></button>
        <img v-else :src="logo" alt="" width="20" height="20">
        {{ mode === 'current' ? '当前网页' : mode === 'edit' ? '编辑规则' : '添加规则' }}
      </div>
      <div class="line">
        <button v-if="mode === 'current'" class="link" :disabled="saving" @click="manual()"><Icon name="plus"/>手动添加</button>
        <button v-if="!extension" class="close" aria-label="扩展与设置" title="扩展与设置" @click="open('settings')"><Icon name="settings"/></button>
        <button class="close" aria-label="关闭" @click="open()"><Icon name="x"/></button>
      </div>
    </header>
    <section>
      <p v-if="updateHint" class="note" role="status">{{ updateHint }}</p>
      <template v-if="mode === 'manual'">
        <p v-if="tabHint && !text && !statusError" class="error">{{ tabHint }} <button @click="readTab">重试</button></p>
        <label for="address">网址、域名或 IP 地址</label>
        <div class="editbox">
          <textarea id="address" ref="input" :value="text" :disabled="saving" autocomplete="off"
            autocorrect="off" autocapitalize="none" spellcheck="false" rows="3"
            :placeholder="(windows ? 'Ctrl + V' : '⌘V') + ' 粘贴链接，也可输入 IP 地址'"
            @input="change(($event.target as HTMLTextAreaElement).value)"></textarea>
          <button class="close" aria-label="清空网址" :disabled="saving" @click="manual()"><Icon name="x"/></button>
        </div>
        <p class="meta">{{ host ? '已识别 ' + host : '仅提取主机，忽略端口、路径和参数' }}</p>
      </template>
      <p v-else-if="host" class="meta">{{ host }}</p>
      <div aria-live="polite">
        <template v-if="preview">
          <div class="target">
            <h3>{{ preview.target }}</h3>
            <span class="badge" :class="selected || parent?.policy">
              {{ selected ? policyNames[selected] : parent ? '继承' + policyNames[parent.policy] : '跟随默认' }}
            </span>
          </div>
          <p v-if="preview.suspended" class="error">此规则的匹配范围已失效，已暂停分发。请移除后重新添加。</p>
          <p v-else class="scope">
            {{ domain ? exact ? '仅此域名' : '包含所有子域名' : '单个 IP · 所有端口' }}
            · <button title="查看订阅接入情况" @click="open('setup')">{{ coverage }}</button>
          </p>
          <div v-if="inherited?.kind === 'exact'" class="control">
            {{ host }} 单独设为{{ policyNames[inherited.policy] }}，优先生效。
            <button :disabled="saving" @click="scope(true)">查看</button>
          </div>
        </template>
        <p v-else-if="invalid && invalid !== statusError" class="error">
          {{ invalid }} <button v-if="host" @click="lookup">重试</button>
        </p>
        <p v-else-if="!statusError" class="hint">{{ checking ? '正在识别…' : '粘贴后显示匹配范围' }}</p>
        <p v-if="statusError" class="error">{{ statusError }} <button @click="retry">重试</button></p>
      </div>
      <div class="choices">
        <button v-for="{ policy, icon } in actions" :key="policy" :class="['choice', policy]"
          :disabled="!preview || preview.suspended || saving || selected === policy"
          :aria-pressed="selected === policy" @click="write('set', policy)">
          <Icon :name="icon" :size="24"/>{{ policyNames[policy] }}
          <Icon v-if="selected === policy" name="check" class="mark" :size="14"/>
        </button>
      </div>
      <div v-if="expanded && domain" class="control">
        <div class="line"><strong>匹配范围</strong>
          <button :disabled="saving" @click="scope(!exact)">{{ exact ? '改为整个站点' : '仅匹配此域名' }}</button>
        </div>
        <small>{{ host }}</small>
      </div>
      <p v-if="selected === 'proxy' || (!selected && parent?.policy === 'proxy')" class="note">使用当前订阅的代理组，实际出口取决于组内选择。</p>
      <p v-if="preview && !domain" class="note">若流量绕过 FlClash，此规则不会命中。</p>
      <div v-if="result" class="result" :class="{ warning: result.state === 'partial' }" role="status">
        <span>{{ resultText(result) }}</span>
        <button v-if="result.state === 'partial'" @click="open('setup')">查看接入</button>
        <button v-if="result.token" :disabled="saving" @click="write('undo')">撤销</button>
      </div>
      <p v-if="actionError" class="error" role="alert">{{ actionError }}
        <button v-if="failed" :disabled="saving" @click="write(failed.action, failed.policy)">重试</button>
      </p>
      <div v-if="mode === 'edit' && selected" class="control">
        <button class="remove" :disabled="saving" @click="write('remove')"><Icon name="trash-2"/>移除规则</button>
      </div>
    </section>
    <footer>
      <button v-if="mode === 'edit'" :disabled="saving" @click="manual()"><Icon name="plus"/>添加规则</button>
      <button v-else class="remove" :disabled="!selected || saving" @click="write('remove')"><Icon name="trash-2"/>移除规则</button>
      <button @click="open('rules')"><Icon name="list"/>管理规则{{ status ? ' · ' + status.count.toLocaleString('en-US') : '' }}</button>
      <button v-if="domain" aria-label="匹配范围" title="匹配范围" :aria-expanded="expanded" @click="expanded = !expanded"><Icon name="more"/></button>
    </footer>
  </main>
</template>

<style scoped>
.panel { display: flex; flex-direction: column; min-height: 100vh }
:global(.extension .panel) { min-height: auto }
header, footer, .line, .target, .badge, .result { display: flex; align-items: center; gap: 8px }
header, footer, .target, .result, .control .line { justify-content: space-between }
header { padding: 0 18px; border-bottom: 1px solid var(--edge); height: 53px; font-weight: 600 }
.close { width: 26px; height: 26px; border-radius: 8px; color: #718093 }
.close:hover, footer button:enabled:hover { background: #eef2f6 }
.link { font-size: 13px; color: #405571 }
.link:hover, .control button { color: var(--teal) }
section { padding: 20px; overflow-wrap: anywhere }
label, .meta, .note, small { font-size: 12px; line-height: 1.65; color: var(--muted) }
.editbox { display: flex; gap: 4px; margin: 8px 0 12px; padding: 10px 10px 9px 12px; border: 1px solid #dce3ec; border-radius: 11px; background: #f7f9fc }
.editbox:focus-within { box-shadow: 0 0 0 3px #10a88716; border-color: #39ad91; background: white }
textarea { resize: none; min-width: 0; flex: 1; height: 64px; outline: 0; font-size: 13px; line-height: 21px; word-break: break-all }
textarea::placeholder { color: #8794a4; font-size: 14px }
.editbox .close { height: 20px; width: 20px }
.editbox + .meta { margin-bottom: 17px }
.target { margin-top: 4px; gap: 6px }
h3 { font-size: 22px; line-height: 1.28; letter-spacing: -.5px; min-width: 0 }
.badge { --color: #586b83; --bg: #eef2f7; color: var(--color); background: var(--bg); font-size: 12px; font-weight: 530; white-space: nowrap; gap: 6px; padding: 5px 10px; border-radius: 20px }
.badge::before { content: ''; width: 6px; height: 6px; background: currentColor; border-radius: 50% }
.direct { --color: var(--teal); --bg: #e3f7ef }
.proxy { --color: var(--blue); --bg: #eaf0ff }
.reject { --color: var(--rose); --bg: #ffedf0 }
.scope { margin-top: 6px; color: #63748b; font-size: 13px }
.scope button { font-weight: 400; text-decoration: underline dotted; text-underline-offset: 3px }
.choices { display: grid; grid-template-columns: repeat(3, 1fr); gap: 10px; margin-top: 18px }
.choice { height: 78px; background: var(--bg); color: var(--color); font-size: 15px; font-weight: 600; flex-direction: column; border-radius: 13px; gap: 6px; position: relative }
.choice:enabled:hover { box-shadow: inset 0 0 0 1.5px currentColor }
.choice[aria-pressed=true] { background: var(--color); color: white; opacity: 1 }
.mark { position: absolute; top: 8px; right: 8px }
.control { border-top: 1px solid var(--edge); padding-top: 13px; margin-top: 14px; font-size: 13px }
.control button { font-size: 12px }
.note { margin-top: 10px }
.hint { color: #7f8ea2 }
.error { color: #b3404e; font-size: 13px; margin: 8px 0 }
.error button { text-decoration: underline }
.result { margin-top: 15px; background: #e9f8f3; color: #006c52; font-size: 13px; border-radius: 11px; padding: 11px 12px }
.result.warning { background: #fff3db; color: #8c5507 }
.result button { font-weight: 600 }
footer { margin-top: auto; padding: 9px 13px; border-top: 1px solid var(--edge); gap: 2px }
footer button, .control .remove { padding: 7px; font-size: 13px; font-weight: 480; border-radius: 8px; color: #536882 }
.control .remove { margin: -4px -7px }
.remove:enabled { color: #b94350 }
.remove:enabled:hover { background: #fff0f1 }
.windows .choice, .windows .editbox, .windows .result { border-radius: 7px }
.windows .choice { height: 72px }
@media (max-width: 330px) {
  section { padding: 15px }
  footer { padding: 9px 6px }
  footer button { font-size: 12px; padding: 6px }
}
</style>
