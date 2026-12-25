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

pub(super) fn analyze(yaml: &[u8]) -> Result<(Vec<String>, Option<String>), String> {
    choices(&parse(yaml)?)
}

// Loss of all proxy targets does not revoke ownership of the nine files.
// A provider name collision or an unreadable source still blocks publication.
pub(super) fn mapping_valid(yaml: &[u8], target: &str) -> Result<bool, String> {
    let config = parse(yaml)?;
    Ok(choices(&config).is_ok_and(|(options, _)| options.iter().any(|v| v == target)))
}

fn choices(config: &Value) -> Result<(Vec<String>, Option<String>), String> {
    if let Some(value) = config.get("proxy-providers") {
        if !value.as_mapping().ok_or(INVALID)?.is_empty() {
            return Err(DYNAMIC.into());
        }
    }
    let nodes = entries(config, "proxies")?;
    let groups = entries(config, "proxy-groups")?;
    let mut names = HashSet::new();
    let mut safe = HashSet::new();
    let mut leaves = Vec::new();
    for node in nodes {
        let name = name_of(node)?;
        if !names.insert(name) {
            return Err(CONFLICT.into());
        }
        if NODES.contains(&node["type"].as_str().ok_or(INVALID)?) {
            safe.insert(name);
            leaves.push(name);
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
            children.extend(members.iter().filter_map(Value::as_str));
        }
    }
    let valid: Vec<_> = candidates
        .into_iter()
        .map(|(n, _)| n)
        .filter(|n| safe.contains(n))
        .collect();
    let roots: Vec<_> = valid
        .iter()
        .copied()
        .filter(|n| !children.contains(n))
        .collect();
    let suggestion = match roots.as_slice() {
        [only] => Some((*only).to_owned()),
        [] if groups.is_empty() && leaves.len() == 1 => Some(leaves[0].to_owned()),
        _ => None,
    };
    if valid.is_empty() && leaves.is_empty() {
        return Err("没有可确认的纯代理组或静态代理节点，请检查订阅。".into());
    }
    let options = valid.into_iter().chain(leaves).map(str::to_owned).collect();
    Ok((options, suggestion))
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
        let (options, pick) = analyze(config.as_bytes()).unwrap();
        assert_eq!(options, ["outer", "inner", "one"]);
        assert_eq!(pick.as_deref(), Some("outer"));
        let changed = config.replace("proxies: [one]", "proxies: [one, DIRECT]");
        let (options, pick) = analyze(changed.as_bytes()).unwrap();
        assert_eq!(options, ["one"]);
        assert_eq!(pick, None);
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
