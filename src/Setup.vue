<script setup lang="ts">
import { computed, onActivated, onDeactivated, ref, watch } from 'vue'
import { errorText, request, windows, type Profile, type Result, type Status } from './api'
import { resultText } from './labels'
import Icon from './Icon.vue'
import ProxyPicker from './ProxyPicker.vue'

const props = defineProps<{ status: Status; loading: boolean; unavailable: boolean }>()
const emit = defineEmits<{ refresh: []; add: [] }>()
const targets = ref(new Map<string, string>())
const dialog = ref<HTMLDialogElement>()
const operation = ref<'connect' | 'disconnect'>('connect')
const pending = ref<{ id: string; name: string; target: string }[]>([])
const expected = ref<Profile[]>([])
const withScript = computed(() => expected.value.some(p => p.scriptRevision))
const wasRunning = ref(false)
const restartConsent = ref(false)
const mustExit = computed(() => windows && wasRunning.value)
const busy = ref(false)
const error = ref('')
const detail = ref('')
const profiles = computed(() => props.status.profiles)
const blocked = computed(() => busy.value || props.loading || props.unavailable || !props.status.supported)
const ready = computed(() => profiles.value.filter(p =>
  targets.value.get(p.id) && (!p.connected || p.target !== targets.value.get(p.id))))
const title = computed(() => operation.value === 'disconnect' ? '确认解除接入'
  : expected.value.every(p => p.connected) ? '确认修改映射' : '确认接入')
const canApply = computed(() => !blocked.value && !mustExit.value && (!wasRunning.value || restartConsent.value))

function refreshOnFocus() {
  // Keep the recheck button from changing into a confirmation under the pointer.
  if (!dialog.value?.open && !busy.value && !props.loading) emit('refresh')
}
onActivated(() => window.addEventListener('focus', refreshOnFocus))
onDeactivated(() => window.removeEventListener('focus', refreshOnFocus))

watch(() => props.status.running, running => {
  if (running) detail.value = ''
  if (!busy.value && dialog.value?.open && wasRunning.value !== running) {
    if (mustExit.value && !running && props.status.supported) {
      wasRunning.value = false
      return
    }
    dialog.value.close()
    error.value = 'FlClash 运行状态已变化，请重新确认。'
  }
})

watch(profiles, (updated, previous) => {
  const next = new Map<string, string>()
  for (const profile of updated) {
    const prior = previous?.find(p => p.id === profile.id)
    const selected = targets.value.get(profile.id)
    const valid = (v?: string | null) => v && (profile.options.includes(v) || profile.nodes.includes(v)) ? v : ''
    if (prior && prior.target === profile.target) {
      // Keep deliberate deselections. A group replaced by a same-name node is a new choice.
      const sameKind = selected && prior.options.includes(selected) === profile.options.includes(selected)
      next.set(profile.id, sameKind ? valid(selected) : '')
    } else {
      const target = valid(profile.target)
      next.set(profile.id, profile.connected || profile.options.includes(target) ? target : '')
    }
  }
  targets.value = next
  if (dialog.value?.open && !busy.value && JSON.stringify(previous) !== JSON.stringify(updated)) {
    dialog.value.close()
    error.value = '订阅信息已变化，请核对后重新确认。'
  }
}, { immediate: true })

function confirm(action: 'connect' | 'disconnect', id?: string) {
  if (blocked.value) return
  error.value = ''
  restartConsent.value = false
  wasRunning.value = props.status.running
  operation.value = action
  const list = id ? profiles.value.filter(p => p.id === id) : ready.value
  expected.value = list.map(p => ({ ...p, options: [...p.options], nodes: [...p.nodes] }))
  pending.value = list.map(p => ({ id: p.id, name: p.name, target: targets.value.get(p.id) || '' }))
  if (pending.value.length) dialog.value?.showModal()
}

async function retryPublish() {
  busy.value = true
  error.value = detail.value = ''
  try {
    detail.value = resultText(await request<Result>({ action: 'retryPublish' }))
  } catch (e) {
    error.value = errorText(e)
  } finally {
    busy.value = false
    emit('refresh')
  }
}

async function apply() {
  if (!canApply.value || !dialog.value?.open || !pending.value.length) return
  const confirmation = {
    confirmed: true,
    expectedRunning: wasRunning.value,
    allowRestart: wasRunning.value && restartConsent.value,
    expectedProfiles: expected.value,
  }
  busy.value = true
  error.value = detail.value = ''
  try {
    const result = await request<{ detail: string }>(operation.value === 'connect'
      ? { ...confirmation, action: 'connect', profiles: pending.value.map(({ id, target }) => ({ id, target })) }
      : { ...confirmation, action: 'disconnect', ids: pending.value.map(p => p.id) })
    detail.value = result.detail
  } catch (e) {
    error.value = errorText(e)
  } finally {
    busy.value = false
    dialog.value?.close()
    emit('refresh')
  }
}
</script>

<template>
  <div class="preferences">
    <section class="box">
      <div class="row">
        <div class="line">
          <h2>接入 FlClash</h2>
          <span class="tag" :class="{ ok: status.supported && status.running }">
            {{ !status.supported ? '暂不可用' : status.running ? '运行中' : '未运行' }}
          </span>
        </div>
        <button class="plain" :disabled="loading || busy" @click="emit('refresh')">{{ loading ? '检查中…' : '重新检查' }}</button>
      </div>
      <div v-if="status.reason || status.needsRetry" class="row">
        <p class="caution">{{ status.reason }}</p>
        <button v-if="status.needsRetry" class="plain" :disabled="loading || busy || unavailable" @click="retryPublish">重试规则分发</button>
      </div>
      <p v-if="detail" role="status">{{ detail }}</p>
      <p v-if="error" class="error" role="alert">{{ error }}</p>
      <p>规则模式{{ status.ruleMode == null ? '未检测，请在 FlClash 中确认已开启' : status.ruleMode ? '已开启' : '未开启，请在 FlClash 中切换' }}。日常增删规则只影响经过 FlClash 的新连接，不会主动断开旧连接。</p>
    </section>
    <section class="box">
      <div class="row">
        <div class="line"><h2>订阅与代理组</h2><span class="tag" :class="{ ok: status.connected && status.connected === status.total }">已接入 {{ status.connected }} / {{ status.total }}</span></div>
        <button v-if="ready.length" class="primary" :disabled="blocked" @click="confirm('connect')">接入已选项 ({{ ready.length }})</button>
      </div>
      <p v-if="!profiles.length">暂无可列出的订阅。可以先在本机保存规则，接入后再应用。</p>
      <p v-else>各订阅共享通用规则。选择代理组可跟随组内切换，选择具体节点会固定使用该节点。接入、更改映射和解除接入会修改所选订阅的本机配置。</p>
      <div v-for="profile in profiles" :key="profile.id" class="row profile">
        <div class="name">
          <strong>{{ profile.name }}</strong>
          <p v-if="profile.reason" class="caution">{{ profile.reason }}</p>
          <p v-else-if="profile.connected && profile.target && !profile.options.includes(profile.target) && !profile.nodes.includes(profile.target)" class="caution">已接入 · 原出口疑似订阅提示信息，请重新选择。</p>
          <p v-else>{{ profile.connected ? '已接入' : '未接入' }}{{ profile.connected && profile.target ? ' · ' + profile.target : '' }}</p>
          <p v-if="profile.scriptRevision && !profile.reason" class="success">{{ profile.connected ? '已组合原脚本，解除接入时恢复原绑定' : '可与原脚本一起使用' }}</p>
        </div>
        <div class="line actions">
          <ProxyPicker v-if="profile.options.length || profile.nodes.length"
            :profile="profile" :disabled="blocked" :value="targets.get(profile.id) || ''"
            @choose="targets.set(profile.id, $event)"/>
          <button v-if="!profile.connected || targets.get(profile.id) !== profile.target && targets.get(profile.id)"
            class="plain" :disabled="blocked || !targets.get(profile.id)" @click="confirm('connect', profile.id)">{{ profile.connected ? '修改映射' : '接入' }}</button>
          <button v-if="profile.connected" class="plain" :disabled="blocked" @click="confirm('disconnect', profile.id)">解除接入</button>
        </div>
      </div>
    </section>
    <section class="box">
      <div class="row">
        <div><strong>手动添加规则</strong><p>无需安装扩展。全局快捷键{{ status.shortcut ? ' · ' + status.shortcut : '未设置' }}。</p></div>
        <button class="primary" @click="emit('add')"><Icon name="plus"/>添加规则</button>
      </div>
    </section>
    <dialog ref="dialog" @cancel="busy && $event.preventDefault()">
      <h2>{{ title }}</h2>
      <ul><li v-for="item in pending" :key="item.id">{{ item.name }}{{ operation === 'connect' ? ' → ' + item.target : '' }}</li></ul>
      <p v-if="operation === 'connect'">助手会为以上订阅配置本机规则集和优先匹配入口，持续应用本机最新的通用规则（目前 {{ status.count }} 条）。未命中时仍使用原分流规则。</p>
      <p v-else>移除以上订阅中的助手配置，恢复原订阅分流。保留助手中的本机规则，其他订阅不受影响。</p>
      <p v-if="withScript && operation === 'connect'">已有脚本的订阅将使用组合脚本，先运行原脚本副本，再加载助手规则集。原文件保持不变。如需编辑原脚本，请先解除接入。</p>
      <p v-if="withScript && operation === 'disconnect'">已组合脚本的订阅将重新绑定原脚本，只移除助手创建的脚本和规则。</p>
      <template v-if="mustExit">
        <p class="caution">修改订阅配置前，请从系统托盘退出 FlClash，再点击「重新检查」。仅关闭窗口可能仍在后台运行。</p>
        <p v-if="unavailable" class="error" role="alert">无法确认 FlClash 状态，请重试。</p>
      </template>
      <template v-else-if="wasRunning">
        <p class="caution">助手将正常退出 FlClash，完成配置后重新打开。网络可能短暂中断，请先保存工作。若无法安全退出，将停止操作。</p>
        <label class="consent"><input v-model="restartConsent" type="checkbox" :disabled="busy">我同意本次重启 FlClash</label>
      </template>
      <p v-else>FlClash 当前已退出。配置完成后不会自动启动，请自行打开并确认规则模式。</p>
      <div class="line">
        <button class="plain" :disabled="busy" @click="dialog?.close()">取消</button>
        <button v-if="mustExit" class="primary" :disabled="loading" @click="emit('refresh')">{{ loading ? '检查中…' : '重新检查' }}</button>
        <button v-else class="primary" :disabled="!canApply" @click="apply">{{ busy ? '处理中…' : title }}</button>
      </div>
    </dialog>
  </div>
</template>

<style scoped>
.consent { display: flex; align-items: center; gap: 6px; margin-top: 12px; cursor: pointer }
.profile { border-top: 1px solid var(--edge); padding: 11px 0 3px }
.name { flex: 1 1 170px; min-width: 0; overflow-wrap: anywhere }
.actions { max-width: 100% }
ul { max-height: 30vh; overflow: auto; overflow-wrap: anywhere; padding-left: 20px; line-height: 1.9 }
</style>
