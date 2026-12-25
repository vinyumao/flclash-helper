import type { Kind, Policy, Result } from './api'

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
