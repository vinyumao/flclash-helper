import { version as bundledVersion } from '../extension/manifest.json'

const attemptKey = 'extensionReload'
const fallback = '自动更新未完成，请保持开发者模式开启，在扩展管理页点「重新加载」。'

export function needsMigration() {
  const manifest = chrome.runtime.getManifest()
  return !manifest.background && manifest.version !== bundledVersion
}

// Called only on the initial, read-only status response. An open popup must
// never reload in response to a set/remove/undo or replay a rule change.
export function prepareReload(target: string | undefined, onFailure: () => void): string {
  const current = chrome.runtime.getManifest().version
  if (!target) return '请在助手的「扩展与设置」中检查本地扩展文件。'
  if (target === current) {
    try { localStorage.removeItem(attemptKey) } catch { /* No reload needed. */ }
    return ''
  }
  // During a directory swap the popup and host may temporarily see different
  // bundles. Wait for a fresh popup instead of reloading an unknown tree.
  if (target !== bundledVersion) return '扩展文件正在更新，请稍后重新打开扩展。'
  try {
    // Limit automatic retries for this version pair without permanently
    // blocking recovery if Chrome terminates the worker or fails to reload.
    const pair = current + '>' + target
    const previous = JSON.parse(localStorage.getItem(attemptKey) || 'null')
    const count = previous?.pair === pair && Date.now() < previous.until ? previous.count : 0
    if (count >= 2) return fallback
    localStorage.setItem(attemptKey, JSON.stringify({ pair, count: count + 1, until: Date.now() + 60000 }))
    if (needsMigration()) {
      // The manifest loaded by 0.1.0–0.1.2 did not register a worker.
      chrome.runtime.reload()
      return '扩展已更新，请重新点开工具栏图标。'
    }
    const port = chrome.runtime.connect({ name: 'reload-on-close' })
    // An idle MV3 worker may be suspended after 30 s. Send only while this
    // one stale popup is open, never poll the native helper.
    const timer = setInterval(() => port.postMessage('editing'), 20000)
    port.onDisconnect.addListener(() => {
      clearInterval(timer)
      void chrome.runtime.lastError
      onFailure()
    })
    return ''
  } catch {
    return fallback
  }
}
