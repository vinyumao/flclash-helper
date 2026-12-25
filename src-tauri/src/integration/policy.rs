use super::{ALIAS, PROVIDERS};
use serde_yaml_ng::Value;
use std::collections::HashSet;

const INVALID: &str = "无法安全识别配置，请刷新订阅或改用普通静态订阅。";
const DYNAMIC: &str = "暂不支持动态代理提供者或自动收集成员，请选择静态订阅。";
const CONFLICT: &str = "出站名称重复、保留名称冲突或规则集同名，请检查订阅。";
const NODES: &[&str] = &[
    "ss",
    "ssr",
    "vmess",
    "vless",
    "trojan",
    "anytls",
    "hysteria2",
    "hysteria",
    "tuic",
    "wireguard",
    "socks5",
    "http",
    "snell",
    "ssh",
    "mieru",
];
const GROUPS: &[&str] = &["select", "url-test", "fallback", "load-balance"];
const BUILTINS: &[&str] = &[
    "DIRECT",
    "REJECT",
    "PASS",
    "PASS-RULE",
    "COMPATIBLE",
    "GLOBAL",
    "DNS",
    "TAILSCALE",
];
const INCLUDES: &[&str] = &[
    "include-all",
    "include-all-proxies",
    "include-all-providers",
];
const FILTERS: &[&str] = &["filter", "exclude-filter", "exclude-type", "empty-fallback"];
const MAX_DEPTH: usize = 32;

fn entries<'a>(config: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match config.get(key) {
        Some(Value::Sequence(items)) => Ok(items),
        None => Ok(&[]),
        _ => Err(INVALID.into()),
    }
}

fn name_of(item: &Value) -> Result<&str, String> {
    let name = item["name"].as_str().ok_or(INVALID)?;
    if name.is_empty()
        || name.len() > 512
        || name.trim() != name
        || name.contains([',', '\u{2028}', '\u{2029}'])
        || name.chars().any(char::is_control)
        || item.get("<<").is_some()
    {
        return Err(INVALID.into());
    }
    let upper = name.to_ascii_uppercase();
    if name == ALIAS || BUILTINS.contains(&upper.as_str()) || upper.starts_with("REJECT-") {
        return Err(CONFLICT.into());
    }
    Ok(name)
}

fn parse(yaml: &[u8]) -> Result<Value, String> {
    let text = std::str::from_utf8(yaml).map_err(|_| INVALID)?;
    // Aliases can expand a small download far beyond the file-size limit. Reject
    // potential alias tokens before the YAML deserializer builds the full tree.
    if text.contains('&')
        && text.match_indices('*').any(|(pos, _)| {
            let before = text[..pos].chars().next_back();
            let after = yaml.get(pos + 1).copied();
            before.is_none_or(|c| c.is_whitespace() || "[{,:?-\u{feff}".contains(c))
                && after.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        })
    {
        return Err("暂不支持 YAML 别名，请选择已展开的静态订阅。".into());
    }
    let config: Value = serde_yaml_ng::from_str(text).map_err(|_| INVALID)?;
    if !config.is_mapping() || config.get("<<").is_some() {
        return Err(INVALID.into());
    }
    if let Some(value) = config.get("rule-providers") {
        let providers = value.as_mapping().ok_or(INVALID)?;
        if providers.contains_key("<<")
            || PROVIDERS.iter().any(|name| providers.contains_key(*name))
        {
            return Err(CONFLICT.into());
        }
    }
    Ok(config)
}

#[derive(Default)]
pub(super) struct Choices {
    pub groups: Vec<String>,
    pub nodes: Vec<String>,
    pub suggestion: Option<String>,
    // Keep legacy bindings valid even when a name is no longer offered.
    hidden: HashSet<String>,
}

impl Choices {
    pub fn contains(&self, target: &str) -> bool {
        self.groups
            .iter()
            .chain(&self.nodes)
            .any(|name| name == target)
    }

    pub fn supports_binding(&self, target: &str) -> bool {
        self.contains(target) || self.hidden.contains(target)
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.nodes.is_empty()
    }
}

// Some providers encode account messages as ordinary proxies. Restrict the
// heuristic to leading labels, so e.g. "香港 · 流量优化" remains selectable.
#[rustfmt::skip]
const NOTICE_PREFIXES: &[&str] = &[
    "剩余流量", "剩餘流量", "流量剩余", "流量剩餘", "已用流量", "总流量", "總流量",
    "流量已用完", "流量已耗尽", "流量已耗盡", "流量用尽", "流量已用尽",
    "套餐到期", "套餐过期", "套餐過期", "套餐已到期", "套餐已过期", "套餐已過期",
    "到期时间", "到期時間", "过期时间", "過期時間", "订阅到期", "訂閱到期",
    "订阅已过期", "訂閱已過期", "订阅已到期", "訂閱已到期", "有效期至",
    "距离下次重置", "距離下次重置", "流量重置", "下次重置", "重置时间", "重置時間",
    "剩余天数", "剩餘天數", "官网地址", "官網地址", "remainingtraffic",
    "trafficleft", "trafficremaining", "expirydate", "expirationdate", "expireson",
    "expiredate", "nextreset",
];
#[rustfmt::skip]
const NOTICE_LABELS: &[&str] = &[
    "官网", "官網", "有效期", "到期", "过期", "過期", "剩余", "剩餘",
    "expire", "expires", "expiry", "remaining", "traffic", "reset",
];

fn is_notice(name: &str) -> bool {
    let text: String = name
        .trim_start_matches(|c: char| !c.is_alphanumeric())
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    NOTICE_PREFIXES
        .iter()
        .any(|prefix| text.starts_with(prefix))
        || NOTICE_LABELS.iter().any(|label| {
            text.strip_prefix(label)
                .is_some_and(|rest| rest.starts_with([':', '：']))
        })
}

pub(super) fn analyze(yaml: &[u8]) -> Result<Choices, String> {
    choices(&parse(yaml)?)
}

// Loss of all proxy targets does not revoke ownership of the nine files.
// A provider name collision or an unreadable source still blocks publication.
pub(super) fn mapping_valid(yaml: &[u8], target: &str) -> Result<bool, String> {
    let config = parse(yaml)?;
    // Hiding an account label must not rewrite or revoke an existing binding.
    Ok(choices(&config).is_ok_and(|options| options.supports_binding(target)))
}

fn choices(config: &Value) -> Result<Choices, String> {
    if let Some(value) = config.get("proxy-providers") {
        if !value.as_mapping().ok_or(INVALID)?.is_empty() {
            return Err(DYNAMIC.into());
        }
    }
    let nodes = entries(config, "proxies")?;
    let groups = entries(config, "proxy-groups")?;
    let mut names = HashSet::new();
    let mut safe = HashSet::new();
    let mut visible = HashSet::new();
    let mut leaves = Vec::new();
    for node in nodes {
        let name = name_of(node)?;
        if !names.insert(name) {
            return Err(CONFLICT.into());
        }
        if NODES.contains(&node["type"].as_str().ok_or(INVALID)?) {
            safe.insert(name);
            if !is_notice(name) {
                visible.insert(name);
                leaves.push(name);
            }
        }
    }
    let mut candidates = Vec::new();
    for group in groups {
        let name = name_of(group)?;
        if !names.insert(name) {
            return Err(CONFLICT.into());
        }
        if group.get("use").is_some()
            || INCLUDES
                .iter()
                .any(|key| group.get(*key).is_some_and(|v| v.as_bool() != Some(false)))
        {
            return Err(DYNAMIC.into());
        }
        let members = entries(group, "proxies")?;
        if GROUPS.contains(&group["type"].as_str().ok_or(INVALID)?)
            && !members.is_empty()
            && !FILTERS.iter().any(|key| group.get(*key).is_some())
            && group
                .get("default-selected")
                .is_none_or(|value| members.contains(value))
        {
            candidates.push((name, members));
        }
    }

    // Only promote a group after every member is trusted. Cycles never qualify.
    let mut children = HashSet::new();
    for _ in 0..MAX_DEPTH {
        let next: Vec<_> = candidates
            .iter()
            .filter(|(name, members)| {
                !safe.contains(name)
                    && members
                        .iter()
                        .all(|v| v.as_str().is_some_and(|n| safe.contains(n)))
            })
            .collect();
        if next.is_empty() {
            break;
        }
        for &(name, members) in next {
            safe.insert(name);
            // Account messages are often members of the main group. Keep
            // its original safety checks, but require at least one real leaf.
            if !is_notice(name)
                && members
                    .iter()
                    .any(|v| v.as_str().is_some_and(|n| visible.contains(n)))
            {
                visible.insert(name);
                children.extend(members.iter().filter_map(Value::as_str));
            }
        }
    }
    let valid: Vec<_> = candidates
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| visible.contains(n))
        .collect();
    let roots: Vec<_> = valid
        .iter()
        .copied()
        .filter(|n| !children.contains(n))
        .collect();
    let suggestion = match roots.as_slice() {
        [only] => Some((*only).to_owned()),
        _ => None,
    };
    if safe.is_empty() {
        return Err("没有可确认的纯代理组或静态代理节点，请检查订阅。".into());
    }
    Ok(Choices {
        groups: valid.into_iter().map(str::to_owned).collect(),
        nodes: leaves.into_iter().map(str::to_owned).collect(),
        suggestion,
        hidden: safe.difference(&visible).map(|s| (*s).to_owned()).collect(),
    })
}

pub(super) fn script(target: &str) -> String {
    // Serialize once. Subscription names cannot inject code or alter template placeholders.
    let settings = serde_json::to_string(&(
        target, ALIAS, PROVIDERS, NODES, GROUPS, BUILTINS, INCLUDES, FILTERS, MAX_DEPTH,
    ))
    .expect("plain strings and integers serialize");
    include_str!("policy.js").replacen("__SETTINGS__", &settings, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pure_groups_are_suggested() {
        let config = "proxies: [{name: one, type: ss}]
proxy-groups:
  - {name: outer, type: select, proxies: [inner]}
  - {name: inner, type: url-test, proxies: [one]}
  - {name: mixed, type: select, proxies: [inner, DIRECT]}
  - {name: loop, type: select, proxies: [loop]}
";
        let options = analyze(config.as_bytes()).unwrap();
        assert_eq!(options.groups, ["outer", "inner"]);
        assert_eq!(options.nodes, ["one"]);
        assert_eq!(options.suggestion.as_deref(), Some("outer"));
        let changed = config.replace("proxies: [one]", "proxies: [one, DIRECT]");
        let options = analyze(changed.as_bytes()).unwrap();
        assert!(options.groups.is_empty());
        assert_eq!(options.nodes, ["one"]);
        assert_eq!(options.suggestion, None);
    }

    #[test]
    fn notices_are_hidden_without_losing_their_parent_group() {
        let yaml = "proxies:
  - {name: '📊 剩余流量：10 GB', type: http}
  - {name: '套餐到期：长期有效', type: ss}
  - {name: 'Expires: 2030', type: ss}
  - {name: '香港 · 流量优化', type: ss}
proxy-groups:
  - {name: '消息', type: select, proxies: ['Expires: 2030']}
  - {name: '自动选择', type: url-test, proxies: ['香港 · 流量优化']}
  - {name: '节点选择', type: select, proxies: ['自动选择', '📊 剩余流量：10 GB', '消息']}
  - {name: '混合', type: select, proxies: ['自动选择', DIRECT]}
";
        let result = analyze(yaml.as_bytes()).unwrap();
        assert_eq!(result.groups, ["自动选择", "节点选择"]);
        assert_eq!(result.suggestion.as_deref(), Some("节点选择"));
        assert_eq!(result.nodes, ["香港 · 流量优化"]);
        assert!(!result.contains("套餐到期：长期有效"));
        let solo = analyze(b"proxies: [{name: one, type: ss}]").unwrap();
        assert_eq!(solo.nodes, ["one"]);
        assert!(solo.groups.is_empty() && solo.suggestion.is_none());
        for label in [
            "到期时间：长期有效",
            "订阅已过期",
            "套餐已到期",
            "流量已用完",
        ] {
            let yaml = format!("proxies: [{{name: '{label}', type: ss}}]\nproxy-groups: [{{name: pool, type: select, proxies: ['{label}']}}]");
            let filtered = analyze(yaml.as_bytes()).unwrap();
            assert!(filtered.is_empty() && filtered.suggestion.is_none());
            assert!(filtered.supports_binding("pool"));
        }
    }

    #[test]
    fn ambiguity_and_provider_collisions_are_blocked() {
        let config = "proxies: [{name: one, type: http}]\n";
        for extra in [
            format!("rule-providers: {{ {}: {{type: inline}} }}", PROVIDERS[0]),
            "proxy-groups: [{name: one, type: select, proxies: [one]}]".into(),
            "proxy-groups: [{name: pool, type: select, use: [remote]}]".into(),
            "extra: [&a one, *a]".into(),
        ] {
            assert!(analyze(format!("{config}{extra}").as_bytes()).is_err());
        }
    }
}
