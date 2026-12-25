export type Kind = 'suffix' | 'exact' | 'ipv4' | 'ipv6'
export type Policy = 'direct' | 'proxy' | 'reject'
export type View = 'rules' | 'settings' | 'setup' | 'quick'
export type Browser = 'chrome' | 'edge'
export type ControllerState = 'available' | 'disabled' | 'stopped' | 'unreadable' | 'unavailable'
export interface Rule { target: string; kind: Kind; policy: Policy }
export interface Preview {
  host: string
  target: string
  kind: Kind
  rule: Rule | null
  inherited: Rule | null
  suspended?: boolean
}
export interface Result {
  token?: string
  state: 'local' | 'pending' | 'partial' | 'applied'
  detail?: string
}
export interface Profile {
  id: string
  name: string
  connected: boolean
  scriptRevision?: string | null
  options: string[]
  nodes: string[]
  target: string | null
  reason?: string
}
export interface ConnectionStatus {
  browserTtlMs: Record<Browser, number>
  extensionError?: string | null
}
export interface Status extends ConnectionStatus {
  count: number
  version: string
  extensionVersion?: string
  connected: number
  total: number
  running: boolean
  ruleMode?: boolean | null
  needsRetry?: boolean
  supported: boolean
  reason?: string
  profiles: Profile[]
  monochromeTray: boolean
  extensionPath: string
  shortcut: string
  shortcutError?: string
  browserConnected: boolean
  browsers?: Record<Browser, boolean>
}
export const extension = import.meta.env.MODE === 'extension'
export const windows = /Windows/i.test(navigator.userAgent)
type Message = { action: string; [field: string]: unknown }
const protocol = 1

async function nativeRequest(message: Message) {
  if (!['status', 'preview', 'inspectHosts', 'set', 'remove', 'undo', 'open'].includes(message.action)) {
    throw new Error('请在桌面助手中完成此操作。')
  }
  const version = chrome.runtime.getManifest().version
  const browser: Browser = /\bEdg\//.test(navigator.userAgent) ? 'edge' : 'chrome'
  let reply
  try {
    reply = await chrome.runtime.sendNativeMessage('io.github.flclash_helper', { ...message, version, browser, protocol })
  } catch (error) {
    if (/not found|forbidden|access .* denied/i.test(String(error))) {
      throw new Error('未找到本机宿主或未获授权。请在桌面助手的「扩展与设置」中重新准备扩展。')
    }
    throw new Error('无法连接本机助手。请启动桌面助手，检查扩展是否已启用，再重试。')
  }
  if (message.action === 'status' && !reply?.error && reply?.protocol !== protocol) {
    throw new Error('扩展通信协议不兼容，请更新助手并重新加载扩展。')
  }
  return reply
}

export async function request<T = void>(message: Message): Promise<T> {
  let reply
  try {
    if (extension) reply = await nativeRequest(message)
    else {
      const { invoke } = await import('@tauri-apps/api/core')
      reply = await invoke('request', { message })
    }
  } catch (error) {
    if (error instanceof Error && extension) throw error
    throw new Error(typeof error === 'string' ? error : '无法连接桌面助手，请重新打开后重试。')
  }
  if (!reply || typeof reply !== 'object') throw new Error('未收到有效回应，请重试。')
  if ('error' in reply) throw new Error(String(reply.error))
  return reply as T
}

export function errorText(error: unknown) {
  return error instanceof Error ? error.message : '操作未完成，请重试。'
}
