import type { ControllerState, Kind, Policy, Result } from './api'

export const controllerLabels: Record<ControllerState, string> = {
  available: '控制器已连接',
  disabled: '请在 FlClash「工具 → 常规 → 入站」中开启「外部控制器」。',
  stopped: '等待 FlClash 启动。',
  unreadable: '无法读取控制器配置，请检查 FlClash 安装和设置后重试。',
  unavailable: '控制器连接失败，请确认 FlClash 已启动并开启外部控制器后重试。',
}

export const policyNames: Record<Policy, string> = { direct: '直连', proxy: '代理', reject: '拒绝' }
export const kindNames: Record<Kind, string> = {
  suffix: '含子域名', exact: '仅此域名', ipv4: 'IPv4', ipv6: 'IPv6',
}

const states = {
  local: '已保存到本机，待接入',
  pending: '已保存，等待生效',
  partial: '已保存，部分订阅应用失败',
  applied: '已验证生效',
}

export function resultText(result: Result) {
  return [states[result.state] || '应用状态未知', result.detail].filter(Boolean).join(' · ')
}
