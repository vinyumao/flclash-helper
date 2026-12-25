<script setup lang="ts">
import { computed, nextTick, onMounted, ref } from 'vue'
import Icon from './Icon.vue'
import logo from '../artwork/icon.svg'
import { extractHost } from './address'
import { errorText, extension, request, windows, type Policy, type Preview, type Result, type Status, type View } from './api'
import { controllerLabels, policyNames, resultText } from './labels'
import { needsMigration, prepareReload } from './extensionUpdate'
import { useRequests } from './resources'

const actions = [
  { policy: 'direct', icon: 'arrow-up-right' },
  { policy: 'proxy', icon: 'send' },
  { policy: 'reject', icon: 'ban' },
] as const
const mode = ref<'manual' | 'current' | 'edit'>(extension ? 'current' : 'manual')
const input = ref<HTMLTextAreaElement>()
const text = ref('')
const host = ref('')
const pageHost = ref('')
let pageTab: number | undefined
const view = ref<'page' | 'list' | 'detail'>('page')
const resources = useRequests()
const { rows, filtered, search, listening, limited, issue, connection, offline, busy, now } = resources
const recent = computed(() => rows.value.find(row => row.host === host.value)?.recent || [])
const routeNames = { ...policyNames, unknown: '无法识别' }
const controllerHint = computed(() => connection.value && connection.value !== 'available' ? controllerLabels[connection.value] : '')
function elapsed(time: number) {
  const seconds = Math.floor((now.value - time) / 1000)
  return seconds < 3 ? '刚刚' : seconds < 60 ? seconds + ' 秒前' : Math.floor(seconds / 60) + ' 分钟前'
}
function showPage() {
  if (view.value === 'page') return
  change('')
  view.value = 'page'
  host.value = pageHost.value
  lookup()
}
function showList() {
  if (view.value === 'list') return
  change('')
  view.value = 'list'
}
function showRequest(name: string) {
  change('')
  view.value = 'detail'
  host.value = name
  exact.value = true
  lookup()
}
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
    invalid.value = errorText(error)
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
  resources.stop()
  pageTab = undefined
  pageHost.value = ''
  view.value = 'page'
  mode.value = 'manual'
  tabHint.value = reason
  change('')
  nextTick(() => input.value?.focus())
}

async function readTab() {
  resources.stop()
  pageTab = undefined
  pageHost.value = ''
  view.value = 'page'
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
    pageHost.value = host.value
    pageTab = tab.id
    if (pageTab !== undefined) resources.start(pageTab, host.value)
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
    if (pageHost.value) resources.inspect()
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
  if (view.value === 'list') {
    if (issue.value && pageTab !== undefined) resources.start(pageTab, pageHost.value)
    else resources.inspect()
  }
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
    chrome.tabs.onUpdated.addListener((id, info, tab) => {
      if (id === pageTab && tab.active && (info.url || info.status === 'loading')) changed()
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
        <button v-if="view === 'detail'" class="close" aria-label="返回请求域名" :disabled="saving" @click="showList"><Icon name="chevron-left"/></button>
        <button v-else-if="extension && mode !== 'current' && !tabHint" class="close" aria-label="返回当前网页"
          :disabled="saving" @click="readTab"><Icon name="chevron-left"/></button>
        <img v-else :src="logo" alt="" width="20" height="20">
        {{ view === 'detail' ? '请求域名' : mode === 'current' ? '当前网页' : mode === 'edit' ? '编辑规则' : '添加规则' }}
      </div>
      <div class="line">
        <button v-if="mode === 'current' && view !== 'detail'" class="link" :disabled="saving" @click="manual()"><Icon name="plus"/>手动添加</button>
        <button v-if="!extension" class="close" aria-label="扩展与设置" title="扩展与设置" @click="open('settings')"><Icon name="settings"/></button>
        <button class="close" aria-label="关闭" @click="open()"><Icon name="x"/></button>
      </div>
    </header>
    <p v-if="updateHint" class="note update" role="status">{{ updateHint }}</p>
    <div v-if="pageHost" v-show="view !== 'detail'" class="overview">
      <h3 :title="pageHost">{{ pageHost }}</h3>
      <nav aria-label="当前网页">
        <button :aria-pressed="view === 'page'" :disabled="saving" @click="showPage">网页规则</button>
        <button :aria-pressed="view === 'list'" :disabled="saving" @click="showList">请求域名 {{ rows.length }}</button>
      </nav>
    </div>
    <section v-if="pageHost" v-show="view === 'list'" class="requests">
      <div class="line">
        <label class="line"><Icon name="search"/><input v-model="search" type="search" autocomplete="off" placeholder="搜索域名" aria-label="搜索域名"></label>
        <span class="badge" :class="{ direct: listening }">{{ listening ? '监听中' : issue ? '已停止' : '读取中' }}</span>
      </div>
      <div class="columns meta"><span>域名</span><span>助手规则</span><span>近 5 分钟</span></div>
      <div class="records">
        <button v-for="row in filtered" :key="row.host" class="columns record" :title="row.host" @click="showRequest(row.host)">
          <span class="name"><b>{{ row.host }}</b><small>{{ row.host === pageHost ? '主文档 · ' : '' }}{{ row.count }} 次</small></span>
          <span :class="row.rule?.policy || ''">{{ row.rule?.policy ? (row.rule.inherited ? '继承' : '') + policyNames[row.rule.policy] : row.rule ? '未设置' : busy ? '查询中' : '未知' }}</span>
          <span class="route" :class="row.recent.length > 1 ? 'mixed' : row.recent[0]?.policy">
            {{ row.recent.length > 1 ? '多种记录' : row.recent.length ? routeNames[row.recent[0].policy] : offline ? '查询失败' : row.rule === undefined && busy ? '查询中' : '暂无记录' }}
          </span>
          <Icon name="chevron-right" :size="14"/>
        </button>
        <p v-if="!filtered.length" class="hint">没有匹配的域名</p>
      </div>
      <p v-if="issue || offline || actionError" class="error">{{ issue || actionError || '无法查询助手规则，请检查桌面助手后重试。' }}</p>
      <p v-if="limited" class="note">已达到 512 个资源域名的显示上限。</p>
      <p v-if="controllerHint" class="note">
        {{ controllerHint }}
        <button class="link" @click="open('settings')">扩展与设置</button>
      </p>
      <p class="note">仅列出此页可见的请求。同域名连接可能来自其他标签页。</p>
    </section>
    <section v-if="view !== 'list'">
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
      <p v-else-if="host && (!pageHost || view === 'detail' && (!exact || !preview))" class="meta">{{ host }}</p>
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
      <template v-if="view === 'detail'">
        <div class="history">
          <strong>同域名连接 · 近 5 分钟</strong>
          <div v-for="item in recent" :key="item.policy" class="line">
            <span class="badge" :class="item.policy">{{ routeNames[item.policy] }}</span>
            <small>{{ elapsed(item.time) }}观测到</small>
          </div>
          <p v-if="controllerHint || offline" class="meta">{{ controllerHint || '无法查询桌面助手。' }}</p>
          <p v-else-if="!recent.length" class="meta">近 5 分钟未观测到此域名的连接，缓存命中或短连接可能没有记录。</p>
          <small v-if="recent.some(item => item.policy === 'unknown')">已观测到连接，无法识别出站类型。</small>
          <small v-else-if="recent.length">显示每种分流的最后观测时间，连接可能来自其他标签页。</small>
        </div>
        <strong>助手规则</strong>
      </template>
      <div class="choices">
        <button v-for="{ policy, icon } in actions" :key="policy" :class="['choice', policy]"
          :disabled="!preview || preview.suspended || saving || selected === policy"
          :aria-pressed="selected === policy" @click="write('set', policy)">
          <Icon :name="icon" :size="24"/>{{ policyNames[policy] }}
          <Icon v-if="selected === policy" name="check" class="mark" :size="14"/>
        </button>
      </div>
      <label v-if="view === 'detail' && domain" class="line entire">
        <input type="checkbox" :checked="!exact" :disabled="saving" @change="scope(!exact)">
        匹配整个站点及所有子域名
      </label>
      <p v-if="view === 'detail'" class="meta">修改只影响新连接，已有连接不会中断。</p>
      <div v-if="view !== 'detail' && expanded && domain" class="control">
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
    <footer v-if="view === 'list'">
      <button @click="open('rules')"><Icon name="list"/>管理规则</button>
      <button :disabled="busy" @click="refresh"><Icon name="refresh"/>{{ busy ? '检查中…' : '重新检查' }}</button>
    </footer>
    <footer v-else>
      <button v-if="mode === 'edit'" :disabled="saving" @click="manual()"><Icon name="plus"/>添加规则</button>
      <button v-else class="remove" :disabled="!selected || saving" @click="write('remove')"><Icon name="trash-2"/>移除规则</button>
      <button @click="open('rules')"><Icon name="list"/>管理规则{{ status ? ' · ' + status.count.toLocaleString('en-US') : '' }}</button>
      <button v-if="domain && view !== 'detail'" aria-label="匹配范围" title="匹配范围" :aria-expanded="expanded" @click="expanded = !expanded"><Icon name="more"/></button>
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
.update { margin-inline: 18px }
.overview { padding: 12px 18px 0 }
.overview h3, .name b { display: block; overflow: hidden; white-space: nowrap; text-overflow: ellipsis }
.overview h3 { font-size: 19px }
nav { display: flex; margin-top: 6px; border-bottom: 1px solid var(--edge) }
nav button { flex: 1; color: var(--muted); padding: 9px 0; border-bottom: 3px solid transparent }
nav button[aria-pressed=true] { color: var(--teal); border-bottom-color: currentColor; font-weight: 600 }
.requests { padding: 12px 16px }
.requests label { flex: 1; background: #f2f5f9; padding: 6px 9px; border-radius: 8px }
.requests label:focus-within { box-shadow: inset 0 0 0 1px var(--teal) }
.requests input { flex: 1; min-width: 0; outline: 0; font-size: 13px }
.columns { display: grid; grid-template-columns: minmax(0, 1fr) 66px 72px 14px; text-align: center; align-items: center; gap: 2px; padding: 6px 4px; color: var(--muted); font-size: 12px }
.columns > :first-child { text-align: left }
.columns.meta { margin-top: 7px }
.records { max-height: 264px; overflow: auto; border-block: 1px solid var(--edge); scrollbar-width: thin }
.record { width: 100%; height: 52px; font-weight: 470 }
.record + .record { border-top: 1px solid var(--edge) }
.record:hover, .record:focus-visible { background: #eff5ff; box-shadow: inset 3px 0 var(--blue); outline: 0 }
.name b { font-size: 13px; font-weight: 600; color: var(--ink) }
.record span { color: var(--color, var(--muted)) }
.route { justify-self: center; background: var(--bg, #eef2f7); padding: 2px 8px; border-radius: 14px }
.mixed { --bg: #fff2da; --color: #925300 }
.records .hint { text-align: center; padding: 20px }
.requests .note { margin-top: 6px; font-size: 11.5px }
.requests .link { font-size: 12px; color: var(--teal) }
.history { margin: 14px 0; padding: 11px 0; border-block: 1px solid var(--edge) }
.history .line { justify-content: space-between; margin: 6px 0 }
.history p { margin-top: 6px }
.entire { cursor: pointer; margin: 12px 0 4px; font-size: 13px; color: var(--ink) }
.entire input { width: 15px; height: 15px }
strong + .choices { margin-top: 9px }
@media (max-width: 330px) {
  section { padding: 15px }
  footer { padding: 9px 6px }
  footer button { font-size: 12px; padding: 6px }
}
</style>
