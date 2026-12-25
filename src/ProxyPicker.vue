<script setup lang="ts">
import { computed, nextTick, onDeactivated, ref, useId, watch } from 'vue'
import type { Profile } from './api'
import Icon from './Icon.vue'

const props = defineProps<{ profile: Profile; value: string; disabled: boolean }>()
const emit = defineEmits<{ choose: [value: string] }>()
const id = useId()
const root = ref<HTMLDivElement>()
const trigger = ref<HTMLButtonElement>()
const menu = ref<HTMLDivElement>()
const open = ref(false)
const expanded = ref(false)
const query = ref('')
const position = ref({})
const fixed = computed(() => props.profile.nodes.includes(props.value))
const nodes = computed(() => {
  const term = query.value.trim().toLowerCase()
  return term ? props.profile.nodes.filter(n => n.toLowerCase().includes(term)) : props.profile.nodes
})

function close() {
  open.value = false
  expanded.value = false
  query.value = ''
}

onDeactivated(close)

function dismiss() {
  close()
  trigger.value?.focus({ preventScroll: true })
}

function choose(value: string) {
  if (props.disabled) return
  emit('choose', value)
  dismiss()
}

async function show() {
  if (props.disabled || !trigger.value || open.value) return
  const rect = trigger.value.getBoundingClientRect()
  const above = rect.top
  const below = window.innerHeight - rect.bottom
  const up = below < 300 && above > below
  const width = Math.min(310, window.innerWidth - 24)
  position.value = {
    left: Math.max(12, Math.min(rect.right - width, window.innerWidth - width - 12)) + 'px',
    width: width + 'px',
    maxHeight: Math.min(344, (up ? above : below) - 16) + 'px',
    ...(up ? { bottom: window.innerHeight - rect.top + 5 + 'px' }
      : { top: rect.bottom + 5 + 'px' }),
  }
  open.value = true
  await nextTick()
  const first = menu.value?.querySelector<HTMLButtonElement>('[aria-pressed="true"]')
    ?? menu.value?.querySelector<HTMLButtonElement>('button')
  first?.focus({ preventScroll: true })
  first?.scrollIntoView({ block: 'nearest' })
}

async function toggleNodes() {
  expanded.value = !expanded.value
  query.value = ''
  await nextTick()
  if (expanded.value) {
    const first = menu.value?.querySelector<HTMLElement>('.fold + input, .fold + button')
    first?.focus({ preventScroll: true })
    first?.scrollIntoView({ block: 'nearest' })
  }
}

function navigate(event: KeyboardEvent) {
  if (!menu.value || !['ArrowDown', 'ArrowUp'].includes(event.key)) return
  event.preventDefault()
  const items = [...menu.value.querySelectorAll<HTMLElement>('button, input')]
  const index = items.indexOf(event.target as HTMLElement)
  items[(index + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length]?.focus()
}

function outside(event: Event) {
  if (!root.value?.contains(event.target as Node)) close()
}

watch(() => props.disabled, disabled => { if (disabled) close() })
watch(open, (visible, _, cleanup) => {
  if (!visible) return
  document.addEventListener('pointerdown', outside, true)
  document.addEventListener('focusin', outside)
  document.addEventListener('scroll', outside, true)
  window.addEventListener('resize', close)
  window.addEventListener('blur', close)
  cleanup(() => {
    document.removeEventListener('pointerdown', outside, true)
    document.removeEventListener('focusin', outside)
    document.removeEventListener('scroll', outside, true)
    window.removeEventListener('resize', close)
    window.removeEventListener('blur', close)
  })
})
</script>

<template>
  <div ref="root" class="picker" @keydown.esc.stop.prevent="dismiss">
    <button ref="trigger" class="plain trigger" :disabled="disabled" :aria-label="profile.name + ' 的代理组'"
      :aria-expanded="open" :aria-controls="open ? id : undefined" :title="value"
      @click="open ? close() : show()" @keydown.down.prevent="show" @keydown.up.prevent="show">
      <span>{{ fixed ? '固定节点 · ' : '' }}{{ value || (profile.options.length ? '选择代理组' : '选择具体节点') }}</span>
      <Icon name="chevron-right" class="down" :size="15"/>
    </button>
    <div v-if="open" :id="id" ref="menu" class="menu" :style="position" role="group"
      :aria-label="profile.name + ' 的代理选项'" @keydown="navigate">
      <button v-if="value" class="clear" @click="choose('')">清除选择</button>
      <button v-for="group in profile.options" :key="group" :aria-pressed="group === value" @click="choose(group)">
        {{ group }}<Icon v-if="group === value" name="check"/>
      </button>
      <p v-if="!profile.options.length">此订阅没有可用的代理组。</p>
      <button v-if="profile.nodes.length" class="fold" :aria-expanded="expanded" @click="toggleNodes">
        <Icon name="chevron-right" :class="{ down: expanded }" :size="14"/>
        {{ expanded ? '收起' : '展开' }}具体节点 ({{ profile.nodes.length }})
      </button>
      <template v-if="expanded">
        <input v-if="profile.nodes.length > 8" v-model="query" placeholder="搜索节点" aria-label="搜索节点">
        <p v-if="!nodes.length">没有匹配的节点</p>
        <button v-for="node in nodes" :key="node" :aria-pressed="node === value" @click="choose(node)">
          {{ node }}<Icon v-if="node === value" name="check"/>
        </button>
      </template>
    </div>
  </div>
</template>

<style scoped>
.picker { width: 215px; max-width: 100%; min-width: 0 }
.trigger { width: 100%; justify-content: space-between }
.trigger span { overflow: hidden; text-overflow: ellipsis }
.down { transform: rotate(90deg) }
.menu {
  position: fixed; z-index: 5; overflow: auto; overscroll-behavior: contain;
  background: white; border: 1px solid var(--edge); border-radius: 11px;
  box-shadow: 0 8px 26px #14283b25; padding: 5px;
}
.menu button, .menu p { padding: 7px 10px }
.menu button {
  display: flex; justify-content: space-between; width: 100%; text-align: left;
  white-space: normal; overflow-wrap: anywhere; border-radius: 6px;
}
.menu button:hover { background: #f2f6fa }
.menu button:focus-visible { outline-offset: -2px }
.menu button[aria-pressed="true"] { color: var(--teal); background: #e3f7ef }
.menu .clear { color: var(--muted) }
.menu .fold { color: var(--teal); justify-content: flex-start }
.menu input { width: 100%; padding: 6px 10px; background: #f2f6fa; border-radius: 6px; outline-offset: -2px }
</style>
