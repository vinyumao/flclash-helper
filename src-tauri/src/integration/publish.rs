use super::{check_script, database, files, inspect, policy, profile, Result, State, RECOVER};
use crate::rules::{Kind, Policy, Rule};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

type Sets = [BTreeSet<String>; 9];

fn encode(set: &BTreeSet<String>) -> String {
    if set.is_empty() {
        return "payload: []\n".into();
    }
    let mut out = String::from("payload:\n");
    for value in set {
        out.push_str("  - ");
        out.push_str(value);
        out.push('\n');
    }
    out
}

pub(super) fn payloads(rules: &[Rule]) -> Result<[String; 9]> {
    let mut sets: Sets = Default::default();
    for r in rules {
        let policy = match r.policy {
            Policy::Reject => 0,
            Policy::Proxy => 1,
            Policy::Direct => 2,
        };
        let host = &r.target;
        let invalid = "检测到无效规则，请在管理规则中检查。";
        let (offset, entry) = match r.kind {
            Kind::Exact | Kind::Suffix => {
                if host.is_empty()
                    || host.len() > 253
                    || !host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                {
                    return Err(invalid.into());
                }
                if r.kind == Kind::Exact {
                    (0, host.clone())
                } else {
                    (3, format!("+.{host}"))
                }
            }
            Kind::Ipv4 => (
                6,
                format!(
                    "{}/32",
                    host.parse::<std::net::Ipv4Addr>().map_err(|_| invalid)?
                ),
            ),
            Kind::Ipv6 => (
                6,
                format!(
                    "{}/128",
                    host.parse::<std::net::Ipv6Addr>().map_err(|_| invalid)?
                ),
            ),
        };
        sets[offset + policy].insert(entry);
    }
    Ok(sets.each_ref().map(encode))
}

// Add destinations first. On a policy move, leave the previous match intact
// until the new file has been published. The core still reloads independently.
fn union(old: &str, new: &str) -> String {
    let members = old
        .lines()
        .chain(new.lines())
        .filter_map(|line| line.strip_prefix("  - "))
        .map(str::to_owned)
        .collect();
    encode(&members)
}

fn update(home: &Path, state: &mut State, id: i64, desired: &[String; 9]) -> Result<()> {
    let b = state.active.get(&id).ok_or(super::UNKNOWN)?;
    let mut actual = inspect(home, id, b)?;
    let mut combined = desired.clone();
    for (i, h) in actual.iter().enumerate() {
        if let Some(hash) = h {
            if *hash != files::hash(desired[i].as_bytes()) {
                let bytes = files::read(&files::provider(home, id, i))?;
                if files::hash(&bytes) != *hash {
                    return Err(files::CONFLICT.into());
                }
                combined[i] = union(
                    std::str::from_utf8(&bytes).map_err(|_| files::CONFLICT)?,
                    &desired[i],
                );
            }
        }
    }
    for phase in [&combined, desired] {
        let hashes = phase.each_ref().map(|v| files::hash(v.as_bytes()));
        let b = state.active.get_mut(&id).ok_or(super::UNKNOWN)?;
        for (i, h) in actual.iter().enumerate() {
            if let Some(h) = h {
                b.hashes[i] = h.clone();
            }
        }
        if actual
            .iter()
            .zip(&hashes)
            .all(|(a, h)| a.as_ref() == Some(h))
        {
            if b.pending.take().is_some() {
                state.save()?;
            }
            continue;
        }
        // Both checksums remain valid if the app exits between two renames.
        b.pending = Some(hashes.clone());
        state.save()?;
        for (i, h) in hashes.iter().enumerate() {
            if actual[i].as_ref() != Some(h) {
                files::replace(
                    &files::provider(home, id, i),
                    actual[i].as_deref(),
                    phase[i].as_bytes(),
                )?;
                actual[i] = Some(h.clone());
            }
        }
        let b = state.active.get_mut(&id).ok_or(super::UNKNOWN)?;
        b.hashes = hashes;
        b.pending = None;
        state.save()?;
    }
    Ok(())
}

pub(super) fn distribute(home: &Path, state: &mut State, rules: &[Rule]) -> Result<Value> {
    if !state.staged.is_empty() {
        return Err(RECOVER.into());
    }
    let db = database::open(home, false)?;
    let rows = database::profiles(&db)?;
    let payloads = payloads(rules)?;
    let mut failures = 0;
    for id in state.active.keys().copied().collect::<Vec<_>>() {
        let attempt = (|| -> Result<()> {
            let p = profile(&rows, id)?;
            let b = &state.active[&id];
            database::verify(&db, p, b, true)?;
            check_script(home, b)?;
            if let Some(original) = &b.original {
                super::scripts::Source::load(&db, home, original.sid)?.verify(original)?;
            }
            // A renamed group is protected by the generated REJECT alias.
            // Keep sending removals and updated rules; never switch to DIRECT.
            let valid = policy::mapping_valid(&files::read(&files::source(home, id))?, &b.target)?;
            update(home, state, id, &payloads)?;
            if !valid {
                return Err(super::MAPPING.into());
            }
            Ok(())
        })();
        if attempt.is_err() {
            failures += 1;
        }
    }
    if failures > 0 {
        Ok(
            json!({"state":"partial","detail":format!("已保存到本机，{failures} 个接入需要检查。请在桌面助手中处理后重试分发。")}),
        )
    } else {
        Ok(
            json!({"state":"pending","detail":"已更新接入订阅的规则集，等待 FlClash 在规则模式下读取。仅影响新连接。"}),
        )
    }
}
