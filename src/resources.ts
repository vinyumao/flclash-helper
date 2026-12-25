import { computed, onBeforeUnmount, ref } from 'vue'
import { extractHost } from './address'
import { request, type ControllerState, type Policy } from './api'

type Match = { policy: Policy | null; inherited?: boolean }
type Route = Policy | 'unknown'
const routeKinds: Route[] = ['direct','proxy','reject','unknown']
const retention = 5 * 60 * 1000
interface Inspection {
  rules: (Match | null)[]
  connection: ControllerState
  recent?: Partial<Record<Route, number>>[]
  // Older resident apps return only the current snapshot.
  routes?: Policy[][]
}
interface Snapshot { counts: [string, number][]; limited: boolean }
export interface Row {
  host: string
  count: number
  rule?: Match | null
  recent: { policy: Route; time: number }[]
}

// Serialized into the top frame's isolated world. Keep this function self-contained.
// Only the popup owns the port. Closing it releases the observer and all counters.
function installObserver(name: string) {
  const timeout = setTimeout(remove, 5000)
  function remove() {
    clearTimeout(timeout)
    chrome.runtime.onConnect.removeListener(connect)
  }
  function connect(port: chrome.runtime.Port) {
    if (port.name !== name || port.sender?.id !== chrome.runtime.id) return
    remove()
    const counts = new Map<string, number>()
    let limited = false
    let timer: number | undefined
    function publish() {
      timer = undefined
      port.postMessage({ counts: Array.from(counts), limited })
    }
    function collect(entries: PerformanceEntry[]) {
      for (const entry of entries) {
        if (!/^https?:\/\//i.test(entry.name)) continue
        try {
          const host = new URL(entry.name).hostname.replace(/\.$/, '').replace(/^\[|\]$/g, '')
          if (!counts.has(host) && counts.size >= 512) { limited = true; continue }
          counts.set(host, (counts.get(host) || 0) + 1)
        } catch { /* Ignore entries without a valid HTTP(S) host. */ }
      }
    }
    const observer = new PerformanceObserver(list => {
      collect(list.getEntries())
      if (timer === undefined) timer = window.setTimeout(publish, 200)
    })
    function stop() {
      observer.disconnect()
      clearTimeout(timer)
      window.removeEventListener('pagehide', stop)
      port.disconnect()
    }
    port.onDisconnect.addListener(stop)
    window.addEventListener('pagehide', stop)
    collect(performance.getEntriesByType('resource'))
    observer.observe({ entryTypes: ['resource'] })
    publish()
  }
  chrome.runtime.onConnect.addListener(connect)
}

export function useRequests() {
  const rows = ref<Row[]>([])
  const search = ref('')
  const filtered = computed(() => {
    const term = search.value.trim().toLowerCase()
    return rows.value.filter(row => row.host.includes(term))
  })
  const listening = ref(false)
  const limited = ref(false)
  const issue = ref('')
  const connection = ref<ControllerState>()
  const busy = ref(false)
  const offline = ref(false)
  const now = ref(Date.now())
  let session = 0
  let port: chrome.runtime.Port | undefined
  let timer: ReturnType<typeof setTimeout>
  let clock: ReturnType<typeof setInterval>
  let pending = false

  function stop() {
    ++session
    clearTimeout(timer)
    clearInterval(clock)
    port?.disconnect()
    port = undefined
    busy.value = pending = listening.value = limited.value = offline.value = false
    search.value = issue.value = ''
    connection.value = undefined
    rows.value = []
  }
  onBeforeUnmount(stop)

  // Batch by count and encoded length to stay inside the native 16 KiB frame.
  // Serialize polls so slower snapshots never replace newer results.
  async function inspect() {
    if (!rows.value.length) return
    if (busy.value) { pending = true; return }
    clearTimeout(timer)
    busy.value = true
    const id = session
    const current = rows.value.slice()
    try {
      for (let start = 0; start < current.length;) {
        const hosts: string[] = []
        let bytes = 0
        for (const row of current.slice(start, start + 128)) {
          bytes += row.host.length + 3
          if (bytes > 12000) break
          hosts.push(row.host)
        }
        const data = await request<Inspection>({ action: 'inspectHosts', hosts })
        if (id !== session) return
        if (data.rules?.length !== hosts.length) throw new Error()
        connection.value = data.connection
        now.value = Date.now()
        for (const [i, rule] of data.rules.entries()) {
          const row = current[start + i]
          row.rule = rule
          // The desktop owns expiry. Reading a cached record must never
          // stamp it as a new observation or keep it alive across refreshes.
          row.recent = routeKinds.flatMap(policy => {
            const age = data.recent?.[i]?.[policy] ??
              (policy !== 'unknown' && data.routes?.[i]?.includes(policy) ? 0 : undefined)
            return age !== undefined && age >= 0 && age < retention
              ? [{ policy, time: now.value - age }] : []
          }).sort((a,b) => b.time - a.time)
        }
        start += hosts.length
      }
      offline.value = false
    } catch {
      if (id !== session) return
      offline.value = true
      connection.value = undefined
      for (const row of current) { row.rule = undefined; row.recent = [] }
    } finally {
      if (id === session) {
        busy.value = false
        if (listening.value && (pending || connection.value)) {
          timer = setTimeout(inspect, pending ? 200 : connection.value === 'available' ? 3000 : 10000)
        }
        pending = false
      }
    }
  }

  async function start(tabId: number, main: string) {
    stop()
    const id = session
    rows.value = [{ host: main, count: 1, recent: [] }]
    const failed = () => {
      if (id !== session) return
      listening.value = false
      issue.value = '无法监听此页，请检查扩展权限或重新打开网页。'
      clearTimeout(timer)
      clearInterval(clock)
      if (!rows.value[0]?.rule) inspect()
    }
    try {
      const name = 'resources-' + crypto.randomUUID()
      const [frame] = await chrome.scripting.executeScript({ target: { tabId }, func: installObserver, args: [name] })
      if (id !== session) return
      port = chrome.tabs.connect(tabId, frame.documentId ? { name, documentId: frame.documentId } : { name, frameId: 0 })
      port.onDisconnect.addListener(() => { void chrome.runtime.lastError; failed() })
      port.onMessage.addListener(({ counts, limited: capped }: Snapshot) => {
        if (id !== session) return
        const first = !listening.value
        listening.value = true
        limited.value = capped
        const existing = new Map(rows.value.map(row => [row.host, row]))
        for (const [value, count] of counts) {
          let host: string
          try { host = extractHost(value) } catch { continue }
          const row = existing.get(host)
          if (row) row.count = count + Number(host === main)
          else rows.value.push({ host, count, recent: [] })
        }
        if (first || rows.value.length > existing.size) {
          clearTimeout(timer)
          timer = setTimeout(inspect, first ? 0 : 150)
        }
      })
      clock = setInterval(() => {
        now.value = Date.now()
        for (const row of rows.value) {
          if (row.recent.some(item => now.value - item.time >= retention)) {
            row.recent = row.recent.filter(item => now.value - item.time < retention)
          }
        }
      }, 1000)
    } catch {
      failed()
    }
  }

  return { rows, filtered, search, listening, limited, issue, connection, offline, busy, now, inspect, start, stop }
}
