// Keep the original authority until after URL parsing. URL alone silently
// canonicalizes octal, hexadecimal and short IPv4 addresses.
export function extractHost(text: string): string {
  const raw = text.trim()
  if (!raw || /[\s\u0000-\u001f\u007f]/.test(raw)) {
    throw new Error('一次只能添加一个地址，请去掉空格和换行。')
  }
  const full = /^https?:\/\//i.test(raw)
  const authority = raw.replace(/^https?:\/\//i, '').split(/[/?#]/, 1)[0]
  const bare6 = !full && /^[\da-f.]*:[\da-f.]*:[\da-f.:]*$/i.test(authority)
  if (authority.includes('@')) throw new Error('请移除网址中的用户名和密码。')
  if (!full && !bare6 && /^[a-z][a-z0-9+.-]*:/i.test(raw)
    && !/^[^:]+\.[^:]+:\d+$/.test(authority)) {
    throw new Error('仅支持 HTTP、HTTPS 网址、域名或 IP 地址。')
  }
  const invalid = new Error('地址格式不正确，请检查主机名和端口。')
  if (!authority || /[\\%]/.test(authority) || (!bare6 && authority.endsWith(':'))) throw invalid
  let url: URL
  try {
    url = new URL(full ? raw : 'https://' + (bare6 ? '[' + authority + ']' : raw))
  } catch {
    throw invalid
  }
  const host = url.hostname.replace(/\.$/, '')
  const ipv6 = host.startsWith('[')
  if (ipv6 || /^\d+\.\d+\.\d+\.\d+$/.test(host)) {
    if (!ipv6 && authority.split(':')[0] !== host) {
      throw new Error('请使用完整的四段十进制 IPv4 地址，不要加前导零。')
    }
    if (!full && /^\/\d{1,3}$/.test(raw.slice(authority.length))) {
      throw new Error('只支持单个 IP。若数字是路径，请粘贴含协议的完整网址。')
    }
    return ipv6 ? host.slice(1, -1) : host
  }
  if (!host.includes('.')) throw new Error('请输入完整的网站域名。')
  if (host.length > 253 || !host.split('.').every(s => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(s))) {
    throw invalid
  }
  return host
}
