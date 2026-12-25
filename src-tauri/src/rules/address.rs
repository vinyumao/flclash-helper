use super::Kind;
use std::net::Ipv6Addr;
use url::Host;

pub(super) struct Address {
    pub host: String,
    pub target: String,
    pub kind: Kind,
    pub alternate: Option<(String, Kind)>,
}

impl Address {
    // Transport accepts the host only. Never reinterpret paths or credentials as a host.
    pub fn parse(input: &str, exact: bool) -> Result<Self, String> {
        if input.is_empty()
            || input.len() > 1024
            || input.contains(['@', '%', '/', '\\', '?', '#'])
            || input.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err("请仅提供一个有效的域名或 IP 地址".into());
        }
        if input.contains(':') {
            let raw = input
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(input);
            let ip = raw
                .parse::<Ipv6Addr>()
                .map_err(|_| "IPv6 地址无效，请勿包含端口或网段")?;
            return Ok(Self::ip(ip.to_string(), Kind::Ipv6));
        }

        // The URL standard accepts shortened, octal and hexadecimal IPv4. Require
        // unambiguous dotted decimal even when the parser could recover a value.
        let name = match Host::parse(input).map_err(|_| "域名或 IP 地址格式无效")? {
            Host::Ipv4(ip) => {
                if ip.to_string() != input.strip_suffix('.').unwrap_or(input) {
                    return Err("IPv4 必须使用四段十进制数字，不能含前导零".into());
                }
                return Ok(Self::ip(ip.to_string(), Kind::Ipv4));
            }
            Host::Domain(name) => name,
            Host::Ipv6(_) => return Err("IPv6 地址格式无效".into()),
        };
        let host = name.strip_suffix('.').unwrap_or(&name);
        if host.len() > 253
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
            })
        {
            return Err("域名格式无效，请检查长度和分隔符".into());
        }
        // psl includes private suffixes, e.g. each site under github.io is independent.
        let base = psl::domain_str(host).ok_or("不能为公共后缀或单段主机名添加规则")?;
        let (target, kind, alternate) = if exact {
            (host, Kind::Exact, (base.to_owned(), Kind::Suffix))
        } else {
            (base, Kind::Suffix, (host.to_owned(), Kind::Exact))
        };
        Ok(Self {
            host: host.to_owned(),
            target: target.to_owned(),
            kind,
            alternate: Some(alternate),
        })
    }

    fn ip(host: String, kind: Kind) -> Self {
        Self {
            target: host.clone(),
            host,
            kind,
            alternate: None,
        }
    }
}

// A search term can be just one IDN label or part of an IP address.
// Do not let URL normalization expand a numeric fragment into an IPv4.
pub(super) fn search_term(query: &str) -> String {
    let query = query.trim();
    if query.contains(':') {
        if let Ok(address) = Address::parse(query, true) {
            return address.host;
        }
    } else if !query.contains('%') {
        if let Ok(Host::Domain(domain)) = Host::parse(query) {
            return domain.strip_suffix('.').unwrap_or(&domain).to_owned();
        }
    }
    query.to_lowercase()
}
