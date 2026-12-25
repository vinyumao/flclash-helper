<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { errorText, request, type Rule, type Kind, type Policy, type Preview, type Result } from './api'
import { extractHost } from './address'
import { policyNames, kindNames, resultText } from './labels'
import Icon from './Icon.vue'

const props = defineProps<{ revision: number; count?: number }>()
const emit = defineEmits<{ add: [] }>()

type RulePage = { items: Rule[]; total: number; page: number }
type Editing = Pick<Rule, 'kind' | 'target'>
type Change = { action: 'set'; policy: Policy } | { action: 'remove' } | { action: 'undo'; token: string }
const policyIcons = { direct: 'arrow-up-right', proxy: 'send', reject: 'ban' } as const
const format = (n: number) => n.toLocaleString('zh-CN')
const grid = ref<HTMLElement>()
const query = ref('')
const kind = ref<Kind | ''>('')
const policy = ref<Policy | ''>('')
const filtered = computed(() => Boolean(query.value.trim() || kind.value || policy.value))
const pageSize = ref(20)
const page = ref(1)
const total = ref(0)
const totalPages = computed(() => Math.max(1, Math.ceil(total.value / pageSize.value)))
const offset = computed(() => (page.value - 1) * pageSize.value)
const items = ref<Rule[]>([])
const listError = ref('')
const loading = ref(true)
const allCount = computed(() => !filtered.value && !listError.value && !loading.value ? total.value : props.count)
let sequence = 0

async function load(nextPage = page.value, scrollTop = false): Promise<void> {
  const id = ++sequence
  loading.value = true
  listError.value = ''
  try {
    const text = query.value.trim()
    const search = /[/\\@?#]|^\[|^[^:]+\.[^:]+:\d+$/.test(text) ? extractHost(text) : text.toLowerCase()
    const result = await request<RulePage>({
      action: 'list', query: search, kind: kind.value,
      policy: policy.value, page: nextPage, pageSize: pageSize.value,
    })
    if (id !== sequence) return
    const last = Math.max(1, Math.ceil(result.total / pageSize.value))
    // The last item on a page may have been removed or stopped matching the filter.
    if (result.page > last && nextPage > last) return load(last, true)
    total.value = result.total
    items.value = result.items
    if (grid.value && (scrollTop || page.value !== result.page)) grid.value.scrollTop = 0
    page.value = Math.min(result.page, last)
  } catch (error) {
    if (id === sequence) listError.value = errorText(error)
  } finally {
    if (id === sequence) loading.value = false
  }
}

watch([query, kind, policy, pageSize], () => {
  page.value = 1
  void load(1, true)
}, { immediate: true })

function clearFilters() {
  query.value = kind.value = policy.value = ''
}

function jump(event: Event) {
  const field = event.target as HTMLInputElement
  const value = Math.floor(field.valueAsNumber)
  field.value = String(page.value)
  if (value > 0 && value !== page.value) void load(Math.min(value, totalPages.value), true)
}

const dialog = ref<HTMLDialogElement>()
const editing = ref<Editing>()
const selected = ref<Policy>()
const inherited = ref<Rule | null>(null)
const exception = ref<Rule | null>(null)
const badge = computed(() => selected.value || inherited.value?.policy || 'default')
const writing = ref(false)
const checking = ref(false)
const suspended = ref(false)
const previewError = ref('')
const changeError = ref('')
const failed = ref<Change>()
const result = ref<Result>()
let previewSequence = 0

async function preview() {
  const rule = editing.value
  if (!rule) return
  const id = ++previewSequence
  checking.value = true
  previewError.value = ''
  try {
    const current = await request<Preview>({
      action: 'preview', host: rule.target, exact: rule.kind === 'exact',
    })
    if (id !== previewSequence) return
    if (current.target !== rule.target || current.kind !== rule.kind) {
      throw new Error('匹配范围已变化，请重新添加规则。')
    }
    suspended.value = !!current.suspended
    selected.value = current.rule?.policy
    inherited.value = current.inherited?.kind === 'suffix' ? current.inherited : null
    exception.value = current.inherited?.kind === 'exact' ? current.inherited : null
  } catch (error) {
    if (id === previewSequence) previewError.value = errorText(error)
  } finally {
    if (id === previewSequence) checking.value = false
  }
}

function edit(rule: Rule) {
  editing.value = { target: rule.target, kind: rule.kind }
  suspended.value = false
  selected.value = rule.policy
  inherited.value = exception.value = null
  changeError.value = ''
  result.value = failed.value = undefined
  dialog.value?.showModal()
  void preview()
}

async function change(message: Change) {
  if (!editing.value || writing.value) return
  writing.value = true
  changeError.value = ''
  failed.value = undefined
  try {
    result.value = await request<Result>(message.action === 'undo' ? message : { ...editing.value, ...message })
    void load()
    void preview()
  } catch (error) {
    changeError.value = errorText(error)
    failed.value = message
  } finally {
    writing.value = false
  }
}

watch(() => props.revision, () => {
  if (writing.value) return
  void load()
  if (dialog.value?.open) void preview()
})

onBeforeUnmount(() => {
  sequence++
  previewSequence++
})
</script>

<template>
  <section class="rules">
    <div class="row">
      <h2>通用规则 <small>{{ allCount != null ? format(allCount) + ' 条 · ' : '' }}仅本机</small></h2>
      <button class="add" @click="emit('add')"><Icon name="plus" :size="18" />添加规则</button>
    </div>
    <div class="filters">
      <label class="search">
        <Icon name="search" :size="18" />
        <input v-model="query" type="search" placeholder="搜索全部域名或 IP" autocomplete="off"
          spellcheck="false" aria-label="搜索全部规则" />
      </label>
      <select v-model="kind" aria-label="规则类型">
        <option value="">全部类型</option>
        <option v-for="(name, key) in kindNames" :key="key" :value="key">{{ name }}</option>
      </select>
      <select v-model="policy" aria-label="分流策略">
        <option value="">全部策略</option>
        <option v-for="(name, key) in policyNames" :key="key" :value="key">{{ name }}</option>
      </select>
      <button class="plain" @click="clearFilters">重置</button>
    </div>

    <div ref="grid" class="gridbox" :aria-busy="loading">
      <div v-if="listError" class="empty" role="alert">
        {{ listError }}
        <button class="plain" @click="load()">重试</button>
      </div>
      <table v-else-if="items.length">
        <thead><tr><th>域名 / IP 地址</th><th>匹配范围</th><th>策略</th><th>操作</th></tr></thead>
        <tbody>
          <tr v-for="rule in items" :key="rule.kind + ':' + rule.target">
            <td>
              <button :title="rule.target" :disabled="loading" @click="edit(rule)">{{ rule.target }}</button>
              <small>{{ kindNames[rule.kind] }}</small>
            </td>
            <td>{{ kindNames[rule.kind] }}</td>
            <td><span class="badge" :class="rule.policy">{{ policyNames[rule.policy] }}</span></td>
            <td><button :disabled="loading" @click="edit(rule)">编辑 <Icon name="chevron-right" :size="16" /></button></td>
          </tr>
        </tbody>
      </table>
      <div v-else-if="loading" class="empty">正在读取规则…</div>
      <div v-else-if="filtered" class="empty">
        没有匹配的规则
        <button class="plain" @click="clearFilters">清空筛选</button>
      </div>
      <div v-else class="empty">还没有通用规则，点击「添加规则」开始。</div>
    </div>

    <div v-if="!listError" class="paging">
      <span>{{ format(total ? offset + 1 : 0) }} – {{ format(Math.min(total, offset + pageSize)) }} / 共 {{ format(total) }} 条</span>
      <select v-model="pageSize" aria-label="每页条数">
        <option v-for="size in [20, 50, 100]" :key="size" :value="size">{{ size }} 条 / 页</option>
      </select>
      <div class="tools">
        <button aria-label="上一页" :disabled="loading || page === 1" @click="load(page - 1, true)">
          <Icon name="chevron-left" :size="15" />
        </button>
        <input type="number" min="1" :max="totalPages" :value="page" aria-label="页码"
          @change="jump" @keydown.enter="($event.target as HTMLInputElement).blur()" />
        / {{ totalPages }}
        <button aria-label="下一页" :disabled="loading || page >= totalPages" @click="load(page + 1, true)">
          <Icon name="chevron-right" :size="15" />
        </button>
      </div>
    </div>

    <dialog ref="dialog" aria-label="编辑规则" @cancel="writing && $event.preventDefault()">
      <div class="row head">
        <button aria-label="返回规则列表" :disabled="writing" @click="dialog?.close()">
          <Icon name="chevron-left" :size="15" />
        </button>
        <strong>编辑规则</strong>
        <button aria-label="关闭" :disabled="writing" @click="dialog?.close()"><Icon name="x" :size="15" /></button>
      </div>
      <div v-if="editing" class="body">
        <div class="row">
          <h3>{{ editing.target }}</h3>
          <span v-if="!previewError" class="badge" :class="badge">
            {{ selected ? policyNames[selected] : inherited ? '继承' + policyNames[inherited.policy] : '跟随默认' }}
          </span>
        </div>
        <p v-if="suspended" class="warning">此规则的匹配范围已失效，已暂停分发。请移除后重新添加。</p>
        <p v-else>{{ editing.kind === 'suffix' ? '包含所有子域名' : editing.kind === 'exact' ? '仅此域名' : '单个 IP · 所有端口' }} · 全部已接入订阅</p>
        <p v-if="exception">{{ exception.target }} 单独设为{{ policyNames[exception.policy] }}，优先生效。</p>
        <p v-else-if="editing.kind === 'suffix'">单独设置的域名规则优先生效。</p>
        <p v-else-if="inherited">{{ selected ? '优先于' : '继承自' }} {{ inherited.target }} 的{{ policyNames[inherited.policy] }}规则。</p>
        <div class="choices">
          <button v-for="(icon, key) in policyIcons" :key="key" class="choice" :class="key"
            :disabled="writing || checking || !!previewError || suspended || selected === key" :aria-pressed="selected === key"
            @click="change({ action: 'set', policy: key })">
            <Icon :name="icon" :size="24" />{{ policyNames[key] }}
            <Icon v-if="selected === key" class="mark" name="check" :size="14" />
          </button>
        </div>
        <p v-if="badge === 'proxy'">使用当前订阅的代理组，实际出口取决于组内选择。</p>
        <div v-if="result" class="feedback row" :class="{ warning: result.state === 'partial' }" role="status">
          <span>{{ resultText(result) }}</span>
          <button v-if="result.token" :disabled="writing || checking" @click="change({ action: 'undo', token: result.token })">撤销</button>
        </div>
        <div v-if="previewError" class="feedback warning row" role="alert">
          <span>{{ previewError }}</span><button @click="preview">重试</button>
        </div>
        <div v-if="failed" class="feedback warning row" role="alert">
          <span>{{ changeError }}</span>
          <button :disabled="writing || checking || !!previewError" @click="change(failed)">重试</button>
        </div>
        <div v-if="selected && !previewError" class="remove">
          <button :disabled="writing || checking" @click="change({ action: 'remove' })">
            <Icon name="trash-2" :size="16" />移除规则
          </button>
        </div>
      </div>
      <div class="foot row">
        <button :disabled="writing" @click="dialog?.close(); emit('add')"><Icon name="plus" :size="15" />添加规则</button>
        <button :disabled="writing" @click="dialog?.close()"><Icon name="list" :size="15" />管理规则</button>
      </div>
    </dialog>
  </section>
</template>

<style scoped>
.rules {
  --edge: #e5eaf1;
  --muted: #627389;
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
  padding: 18px 21px 14px;
  background: white;
}
.row, .filters, .paging, .search, .tools, button, .badge { display: flex; align-items: center; gap: 9px; }
.row, .paging { justify-content: space-between; }
button { justify-content: center; gap: 7px; white-space: nowrap; }
h2, h3 { margin: 0; }
h2 { font-size: 21px; letter-spacing: -.3px; }
h2 small { font-size: 13px; color: var(--muted); font-weight: 450; margin-left: 9px; }
.add { padding: 0 15px; height: 35px; background: #14283b; color: white; font-size: 13px; border-radius: 8px; }
.add:hover { background: #233e58; }
.filters { margin: 14px 0 13px; flex-wrap: wrap; }
.search {
  border: 1px solid #d8e1eb;
  border-radius: 8px;
  flex: 1;
  min-width: 119px;
  padding: 0 10px;
  font-size: 13px;
  height: 35px;
  color: #617286;
}
.search input { outline: none; width: 100%; min-width: 0; color: #182c42; }
.search:focus-within { border-color: #29a489; box-shadow: 0 0 0 3px #0e9a7512; }
select, .paging input, .plain, .paging button {
  border: 1px solid #dce4ed;
  background: white;
  height: 34px;
  padding: 0 9px;
  border-radius: 8px;
  color: #35465b;
  font: inherit;
  font-size: 13px;
}
select { cursor: pointer; }
.gridbox { border-block: 1px solid var(--edge); min-height: 0; flex: 1; overflow: auto; }
table { border-collapse: separate; border-spacing: 0; width: 100%; font-size: 13px; table-layout: fixed; }
th, td { text-align: left; padding: 0 10px; height: 43px; border-bottom: 1px solid #edf0f4; }
th {
  background: #f5f7fa;
  font-size: 12px;
  font-weight: 520;
  height: 32px;
  position: sticky;
  top: 0;
  z-index: 1;
  color: #61728b;
}
th:first-child { width: 43%; }
th:nth-child(2) { width: 23%; }
th:nth-child(3) { width: 18%; }
th:last-child, td:last-child { text-align: right; }
td:first-child button { display: block; text-align: left; font-weight: 550; overflow: hidden; text-overflow: ellipsis; max-width: 100%; }
td small { display: none; }
td:nth-child(2), td small { color: var(--muted); font-size: 12px; }
td:last-child button { font-size: 12px; color: #44628a; margin-left: auto; }
tr:hover td { background: #f7fbff; }
.paging { padding-top: 14px; font-size: 12px; flex-wrap: wrap; color: #53677f; }
.paging button, .paging select, .paging input { border-radius: 7px; font-size: 12px; height: 30px; }
.paging button { width: 30px; padding: 0; }
.paging button:hover:not(:disabled), .plain:hover, .foot button:hover, .head button:hover { background: #f0f5f9; }
.paging input { width: 48px; text-align: center; padding: 0; appearance: textfield; }
.paging input::-webkit-inner-spin-button { appearance: none; }
.tools { gap: 6px; }
.empty { text-align: center; color: var(--muted); margin: 55px 0; overflow-wrap: anywhere; }
.empty button { margin: 16px auto; }
.direct { --color: #05785f; --bg: #e3f7ef; }
.proxy { --color: #285acf; --bg: #eaf0ff; }
.reject { --color: #bf4457; --bg: #ffedf0; }
.default { --color: #586b83; --bg: #eef2f7; }
.badge {
  display: inline-flex;
  font-size: 12px;
  font-weight: 530;
  color: var(--color);
  background: var(--bg);
  gap: 6px;
  padding: 5px 10px;
  border-radius: 20px;
  white-space: nowrap;
}
.badge::before { content: ''; width: 6px; height: 6px; background: currentColor; border-radius: 50%; }
td .badge { padding: 3px 10px; }
dialog {
  width: 358px;
  max-width: calc(100% - 24px);
  padding: 0;
  border: 0;
  border-radius: 19px;
  box-shadow: 0 18px 46px -6px #172b4760, 0 3px 9px #13263b16, 0 0 0 1px #1d304712;
  color: inherit;
  overflow-wrap: anywhere;
}
dialog::backdrop { background: #17243a35; }
.head { height: 53px; padding: 0 18px; border-bottom: 1px solid var(--edge); }
.head button { width: 26px; height: 26px; border-radius: 8px; color: #718093; }
.head strong { margin-right: auto; font-weight: 600; }
.body { padding: 20px; }
h3 { font-size: 22px; line-height: 1.28; letter-spacing: -.5px; min-width: 0; }
p { margin: 6px 0 0; color: #63748b; font-size: 13px; }
.choices { display: grid; grid-template-columns: repeat(3, 1fr); gap: 10px; margin-top: 18px; }
.choice {
  height: 78px;
  background: var(--bg);
  color: var(--color);
  font-size: 15px;
  font-weight: 600;
  flex-direction: column;
  border-radius: 13px;
  gap: 6px;
  position: relative;
}
.choice:hover:not(:disabled) { box-shadow: inset 0 0 0 1.5px currentColor; }
.choice[aria-pressed="true"] { background: var(--color); color: white; opacity: 1; }
.mark { position: absolute; top: 8px; right: 8px; }
.feedback { margin-top: 15px; background: #e9f8f3; color: #006c52; font-size: 13px; border-radius: 11px; padding: 11px 12px; }
.feedback button { font-weight: 600; }
.warning { background: #fff1e6; color: #94472e; }
.remove { border-top: 1px solid var(--edge); padding-top: 13px; margin-top: 14px; }
.remove button { font-size: 12px; color: #05785f; }
.foot { padding: 9px 13px; border-top: 1px solid var(--edge); }
.foot button { padding: 7px; font-size: 13px; font-weight: 480; border-radius: 8px; color: #536882; }

@media (max-width: 650px) {
  .rules { padding: 13px; }
  .filters { gap: 6px; }
  td, th { padding: 0 6px; }
  .tools { gap: 4px; }
}
@media (max-width: 520px) {
  .search { flex: 1 0 100%; }
  h2 { font-size: 17px; }
  h2 small { font-size: 12px; margin-left: 4px; }
  .add { padding: 0 9px; }
  td:nth-child(2), th:nth-child(2) { display: none; }
  td small { display: block; }
  th:first-child { width: 56%; }
  th:nth-child(3) { width: 24%; }
  td .badge { padding: 3px 6px; }
  .tools { margin-left: auto; }
  .paging span { flex: 1 0 100%; }
}
</style>
