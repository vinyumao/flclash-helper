//! Offline v27 setup and file-only publication for FlClash 0.9.6 / 0.9.7.
//! The desktop backend serializes all entry points, including status probes.
mod database;
mod files;
mod platform;
mod policy;
mod publish;
mod scripts;
#[cfg(test)]
mod tests;

use crate::{
    connections::{Controller, ControllerIssue},
    rules::Rule,
};
use database::{Checked, Profile};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, String>;
const ALIAS: &str = "FlClash Helper Proxy";
const PROVIDERS: [&str; 9] = [
    "fh-v1-exact-reject",
    "fh-v1-exact-proxy",
    "fh-v1-exact-direct",
    "fh-v1-suffix-reject",
    "fh-v1-suffix-proxy",
    "fh-v1-suffix-direct",
    "fh-v1-ip-reject",
    "fh-v1-ip-proxy",
    "fh-v1-ip-direct",
];
const RECOVER: &str = "接入变更尚未完成，请完全退出 FlClash 后重试接入或解除，勿手动删除助手文件。";
const MAPPING: &str =
    "代理出口已失效，重新加载配置时助手将拒绝指定代理的请求。请选择其他出口并重新接入。";
const UNKNOWN: &str = "订阅已删除或标识改变，请检查原接入记录并为新订阅重新接入。";
const INPUT: &str = "请选择有效订阅和可用代理出口后重试。";
const CACHE: &str = "助手规则集缺失，请重试规则分发。";

#[derive(Clone, Serialize, Deserialize)]
struct Binding {
    sid: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original: Option<scripts::Original>,
    stamp: i64,
    target: String,
    rules: [i64; 9],
    order: [String; 9],
    hashes: [String; 9],
    pending: Option<[String; 9]>,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    active: BTreeMap<i64, Binding>,
    // Prior state remains intact until SQLite commit has been observed.
    staged: BTreeMap<i64, Option<Binding>>,
    #[serde(skip)]
    path: PathBuf,
    #[serde(skip)]
    digest: Option<String>,
}

impl State {
    fn load(root: &Path) -> Result<Self> {
        let path = root.join("connections-v1.json");
        let mut state = if files::exists(&path)? {
            let bytes = files::read(&path)?;
            let mut saved: Self =
                serde_json::from_slice(&bytes).map_err(|_| "接入记录损坏，请检查助手备份。")?;
            saved.digest = Some(files::hash(&bytes));
            saved
        } else {
            Self::default()
        };
        state.path = path;
        Ok(state)
    }

    fn save(&mut self) -> Result<()> {
        let bytes = serde_json::to_vec(self).map_err(|_| files::IO)?;
        files::replace(&self.path, self.digest.as_deref(), &bytes)?;
        self.digest = Some(files::hash(&bytes));
        Ok(())
    }

    // Called exclusively under the client instance lock. Every newly mapped
    // script has a fresh ID, so a crash cannot make a remap ambiguous.
    fn recover(&mut self, home: &Path, c: &Connection, profiles: &[Profile]) -> Result<()> {
        if self.staged.is_empty() {
            return Ok(());
        }
        let mut outcome = None;
        let mut cleanup = Vec::new();
        for (&id, next) in &self.staged {
            let p = profile(profiles, id)?;
            let old = self.active.get(&id);
            // Outside the helper, a scripted profile still has a script ID.
            let original = old.or(next.as_ref()).and_then(Binding::original_id);
            let committed = if p.script == next.as_ref().map(|b| b.sid).or(original) {
                true
            } else if p.script == old.map(|b| b.sid).or(original) {
                false
            } else {
                return Err(database::MODIFIED.into());
            };
            if outcome
                .replace(committed)
                .is_some_and(|seen| seen != committed)
            {
                return Err(database::MODIFIED.into());
            }
            let (keep, drop) = if committed {
                (next.as_ref(), old)
            } else {
                (old, next.as_ref())
            };
            if let Some(b) = keep {
                database::verify(c, p, b, false)?;
                check_script(home, b)?;
            } else {
                database::available(c, p)?;
            }
            if let Some(b) = drop {
                if !database::unused(c, b.sid)? {
                    return Err(database::MODIFIED.into());
                }
                cleanup.push((id, b, keep.is_none()));
            }
        }
        // Check every row before deleting anything, even after an interrupted batch.
        for (id, b, providers) in cleanup {
            files::remove(&files::script(home, b.sid), &b.script_hash())?;
            if providers {
                for (i, hash) in b.hashes.iter().enumerate() {
                    files::remove(&files::provider(home, id, i), hash)?;
                }
            }
        }
        for (id, next) in std::mem::take(&mut self.staged) {
            if outcome == Some(true) {
                if let Some(b) = next {
                    self.active.insert(id, b);
                } else {
                    self.active.remove(&id);
                }
            }
        }
        self.save()
    }
}

fn profile(profiles: &[Profile], id: i64) -> Result<&Profile> {
    profiles
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| UNKNOWN.into())
}

impl Binding {
    fn original_id(&self) -> Option<i64> {
        self.original.as_ref().map(|s| s.sid)
    }

    fn script_hash(&self) -> String {
        match &self.original {
            Some(s) => s.combined_hash.clone(),
            None => files::hash(policy::script(&self.target).as_bytes()),
        }
    }
}

fn check_script(home: &Path, b: &Binding) -> Result<()> {
    if files::digest(&files::script(home, b.sid))? != Some(b.script_hash()) {
        return Err(database::MODIFIED.into());
    }
    Ok(())
}

fn original_script(
    db: &Connection,
    home: &Path,
    p: &Profile,
    binding: Option<&Binding>,
) -> Result<Option<scripts::Source>> {
    let sid = match binding {
        Some(b) => b.original_id(),
        None => p.script,
    };
    sid.map(|id| scripts::Source::load(db, home, id))
        .transpose()
}

fn inspect(home: &Path, id: i64, b: &Binding) -> Result<[Option<String>; 9]> {
    let mut hashes = std::array::from_fn(|_| None);
    for (i, slot) in hashes.iter_mut().enumerate() {
        *slot = files::digest(&files::provider(home, id, i))?;
        if let Some(actual) = slot {
            if actual != &b.hashes[i] && !b.pending.as_ref().is_some_and(|h| h[i] == *actual) {
                return Err(files::CONFLICT.into());
            }
        }
    }
    Ok(hashes)
}

fn clash_patch(home: &Path) -> Option<Value> {
    #[cfg(all(target_os = "macos", not(test)))]
    let raw = {
        let path = home
            .parent()?
            .parent()?
            .join("Preferences/com.follow.clash.plist");
        let plist =
            plist::Value::from_reader(std::io::Cursor::new(files::read(&path).ok()?)).ok()?;
        plist
            .as_dictionary()?
            .get("flutter.config")?
            .as_string()?
            .to_owned()
    };
    #[cfg(any(not(target_os = "macos"), test))]
    let raw =
        serde_json::from_slice::<Value>(&files::read(&home.join("shared_preferences.json")).ok()?)
            .ok()?["flutter.config"]
            .as_str()?
            .to_owned();
    let mut config: Value = serde_json::from_str(&raw).ok()?;
    config
        .as_object_mut()?
        .remove("patchClashConfig")
        .filter(Value::is_object)
}

fn rule_mode(home: &Path) -> Option<bool> {
    match clash_patch(home)?["mode"].as_str()? {
        "rule" => Some(true),
        "global" | "direct" => Some(false),
        _ => None,
    }
}

// Probe under the same mutex as subscription changes. Never reuse an old
// secret across a restart, controller toggle or partial preferences write.
pub fn controller() -> std::result::Result<Controller, ControllerIssue> {
    let home = platform::discover().map_err(|_| ControllerIssue::Unreadable)?;
    let running = platform::running(&home).map_err(|_| ControllerIssue::Unreadable)?;
    controller_at(&home, running)
}

fn controller_at(home: &Path, running: bool) -> std::result::Result<Controller, ControllerIssue> {
    if !running {
        return Err(ControllerIssue::Stopped);
    }
    Controller::from_patch(&clash_patch(home).ok_or(ControllerIssue::Unreadable)?)
}

fn status_at(root: &Path, home: &Path) -> Result<Value> {
    let running = platform::running(home)?;
    let state = State::load(root)?;
    let db = database::open(home, false)?;
    let rows = database::profiles(&db)?;
    snapshot(home, &db, &rows, &state, running)
}

// Use the same view for confirmation and for the transaction. Opening another
// descriptor for FlClash.lock here could release our process-wide POSIX lock.
fn snapshot(
    home: &Path,
    db: &Connection,
    rows: &[Profile],
    state: &State,
    running: bool,
) -> Result<Value> {
    let mut profiles = Vec::new();
    let mut connected = 0;
    let mut needs_retry = false;
    for p in rows {
        let source = files::read(&files::source(home, p.id));
        let revision = source.as_ref().ok().map(|v| files::hash(v));
        let options_for_profile = || policy::analyze(source.as_deref().map_err(Clone::clone)?);
        let binding = state.active.get(&p.id);
        let staged = state.staged.get(&p.id);
        let prior = original_script(
            db,
            home,
            p,
            binding.or_else(|| staged.and_then(Option::as_ref)),
        );
        let script_revision = prior
            .as_ref()
            .ok()
            .and_then(|s| s.as_ref())
            .map(|s| s.revision.clone());
        // A staged transaction must still offer an action after a crash, including
        // when no previous mapping existed and some provider files are present.
        if let Some(next) = staged {
            let mut options = options_for_profile().unwrap_or_default();
            let target = next
                .as_ref()
                .filter(|b| options.contains(&b.target))
                .map(|b| b.target.clone());
            if next.is_none() {
                options = policy::Choices::default();
            }
            let bound = binding.is_some()
                || next.as_ref().is_some_and(|b| p.script == Some(b.sid))
                || next.is_none()
                || options.is_empty();
            profiles.push(
                json!({"id":p.id.to_string(),"name":p.name,"revision":revision,"origin":p.origin,"kind":p.kind,"connected":bound,
                "options":options.groups,"nodes":options.nodes,"target":if bound {None}else{target},"scriptRevision":script_revision,
                "reason":"上次操作中断。重新确认接入，或点「解除接入」清理助手记录。"}),
            );
            continue;
        }
        let mut options = policy::Choices::default();
        let mut target = binding.map(|b| b.target.clone());
        let result = (|| -> Result<()> {
            if let Some(b) = binding {
                database::verify(db, p, b, true)?;
                check_script(home, b)?;
                if let Some(original) = &b.original {
                    prior?.ok_or(scripts::CHANGED)?.verify(original)?;
                }
                let hashes = inspect(home, p.id, b)?;
                options = options_for_profile()?;
                if !options.supports_binding(&b.target) {
                    return Err(MAPPING.into());
                }
                if hashes.iter().any(Option::is_none) {
                    needs_retry = true;
                    return Err(CACHE.into());
                }
            } else {
                database::available(db, p)?;
                if let Some(script) = prior? {
                    script.compatible()?;
                }
                for i in 0..9 {
                    if files::exists(&files::provider(home, p.id, i))? {
                        return Err(files::CONFLICT.into());
                    }
                }
                options = options_for_profile()?;
                if options.is_empty() {
                    return Err("只识别到订阅提示信息，请检查订阅。".into());
                }
                target = options.suggestion.take();
            }
            Ok(())
        })();
        let attached = binding.is_some() && p.script == binding.map(|b| b.sid);
        connected += usize::from(attached && result.is_ok());
        profiles.push(
            json!({"id":p.id.to_string(),"name":p.name,"revision":revision,"origin":p.origin,"kind":p.kind,"connected":attached,
            "options":options.groups,"nodes":options.nodes,"target":target,"scriptRevision":script_revision,"reason":result.err()}),
        );
    }
    let missing: std::collections::BTreeSet<_> = state
        .active
        .keys()
        .chain(state.staged.keys())
        .filter(|id| profile(rows, **id).is_err())
        .collect();
    for id in &missing {
        profiles.push(
            json!({"id":id.to_string(),"name":format!("已失联的接入记录 {id}"),
            "connected":true,"options":[],"nodes":[],"target":null,
            "reason":"原订阅已删除。点「解除接入」只移除助手记录，不删除原文件。"}),
        );
    }
    let reason = if !state.staged.is_empty() {
        Some(RECOVER)
    } else if !missing.is_empty() {
        Some(UNKNOWN)
    } else if connected < state.active.len() {
        Some("部分接入需要处理，请检查下方提示。")
    } else if running && cfg!(target_os = "macos") {
        Some("接入、更改映射或解除时，需确认重启 FlClash。日常增删规则无需重启。")
    } else {
        None
    };
    Ok(
        json!({"total":profiles.len(),"connected":connected,"profiles":profiles,"supported":true,
        "running":running,"needsRetry":needs_retry,"needsRecovery":!state.staged.is_empty(),"reason":reason,"ruleMode":rule_mode(home)}),
    )
}

pub fn status(root: &Path) -> Result<Value> {
    platform::discover().and_then(|home|status_at(root,&home)).or_else(|reason|Ok(json!({
        "total":0,"connected":0,"profiles":[],"running":false,"supported":false,"reason":reason
    })))
}

fn requests(value: &Value, attach: bool) -> Result<BTreeMap<i64, Option<String>>> {
    let mut requests = BTreeMap::new();
    for item in value.as_array().ok_or(INPUT)? {
        let (id, target) = if attach {
            let name = item["target"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 512)
                .ok_or(INPUT)?;
            (&item["id"], Some(name.to_owned()))
        } else {
            (item, None)
        };
        let key = id.as_str().ok_or(INPUT)?;
        let id: i64 = key.parse().map_err(|_| INPUT)?;
        if id <= 0 || id.to_string() != key || requests.insert(id, target).is_some() {
            return Err(INPUT.into());
        }
    }
    if requests.is_empty() {
        return Err(INPUT.into());
    }
    Ok(requests)
}

fn new_id() -> i64 {
    ((uuid::Uuid::new_v4().as_u128() as i64) & i64::MAX).max(1)
}

fn configure(root: &Path, home: &Path, msg: &Value, rules: &[Rule]) -> Result<String> {
    let requests = selection(msg)?;
    let _lock = platform::offline(home)?;
    let mut db = database::open(home, true)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .checked()?;
    database::validate(&tx)?;
    let rows = database::profiles(&tx)?;
    let mut state = State::load(root)?;
    let view = snapshot(home, &tx, &rows, &state, false)?;
    crate::lifecycle::preflight(msg, &view, false)?;
    if requests.len() == 1 {
        if let Some((&id, None)) = requests.first_key_value() {
            if profile(&rows, id).is_err()
                && (state.active.contains_key(&id) || state.staged.contains_key(&id))
            {
                state.active.remove(&id);
                state.staged.remove(&id);
                state.save()?;
                return Ok("已移除失联的接入记录，原客户端文件未改动。".into());
            }
        }
    }
    let interrupted: Vec<_> = state.staged.keys().copied().collect();
    state.recover(home, &tx, &rows)?;
    let payloads = publish::payloads(rules)?;
    let mut sources = BTreeMap::new();
    let mut originals = BTreeMap::new();
    let mut scripts = BTreeMap::new();
    for (&id, choice) in &requests {
        let p = profile(&rows, id)?;
        let mut old = state.active.get(&id).cloned();
        if old.is_none() && choice.is_none() && interrupted.contains(&id) {
            continue;
        }
        if let Some(b) = &mut old {
            database::verify(&tx, p, b, choice.is_some())?;
            check_script(home, b)?;
            for (i, h) in inspect(home, id, b)?.into_iter().enumerate() {
                if let Some(h) = h {
                    b.hashes[i] = h;
                }
            }
            b.pending = None;
            state.active.insert(id, b.clone());
        } else {
            database::available(&tx, p)?;
            for i in 0..9 {
                if files::exists(&files::provider(home, id, i))? {
                    return Err(files::CONFLICT.into());
                }
            }
        }
        if let Some(source) = original_script(&tx, home, p, old.as_ref())? {
            if let Some(original) = old.as_ref().and_then(|b| b.original.as_ref()) {
                source.verify(original)?;
            }
            if !msg["expectedProfiles"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|v| v["id"] == id.to_string() && v["scriptRevision"] == source.revision)
            }) {
                return Err(scripts::CHANGED.into());
            }
            if choice.is_some() {
                source.compatible()?;
            }
            originals.insert(id, source);
        }
        let next = if let Some(target) = choice {
            let source = files::read(&files::source(home, id))?;
            if !policy::analyze(&source)?.contains(target) {
                return Err(MAPPING.into());
            }
            let revision = files::hash(&source);
            let profile_id = id.to_string();
            if !msg["expectedProfiles"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|v| v["id"] == profile_id && v["revision"] == revision)
            }) {
                return Err("订阅已变化，请重新检查并确认。".into());
            }
            sources.insert(id, revision);
            if old.as_ref().is_some_and(|b| b.target == *target) {
                continue;
            }
            let sid = new_id();
            if !database::unused(&tx, sid)? || files::exists(&files::script(home, sid))? {
                return Err(files::CONFLICT.into());
            }
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| files::IO)?
                .as_secs() as i64;
            let mut b = match old {
                Some(b) => b,
                None => Binding {
                    sid,
                    original: None,
                    stamp,
                    target: target.clone(),
                    rules: std::array::from_fn(|_| new_id()),
                    order: database::orders(&tx, id)?,
                    hashes: payloads.each_ref().map(|v| files::hash(v.as_bytes())),
                    pending: None,
                },
            };
            b.sid = sid;
            b.stamp = stamp;
            b.target = target.clone();
            if let Some(source) = originals.get(&id) {
                let (original, script) = source.compose(target);
                b.original = Some(original);
                scripts.insert(id, script);
            } else {
                scripts.insert(id, policy::script(target));
            }
            Some(b)
        } else {
            if old.is_none() {
                return Err("未找到可解除的助手接入，请重新检查。".into());
            }
            None
        };
        state.staged.insert(id, next);
    }

    if !state.staged.is_empty() {
        // The writer lock already excludes other writers. Back up before
        // the first change creates a rollback journal in DELETE mode.
        database::backup(home, root)?;
        for (&id, next) in &state.staged {
            database::change(&tx, id, state.active.get(&id), next.as_ref())?;
        }
        // Re-run the checks against the exact postimage in the uncommitted
        // transaction. A new global or RULE_SET reference must block detach.
        let after = database::profiles(&tx)?;
        for (&id, next) in &state.staged {
            let updated = profile(&after, id)?;
            match next {
                Some(b) => database::verify(&tx, updated, b, true)?,
                None => {
                    if updated.script != state.active[&id].original_id() {
                        return Err(database::MODIFIED.into());
                    }
                    database::available(&tx, updated)?;
                }
            }
        }
        state.save()?;
        let result = (|| -> Result<()> {
            for (&id, next) in &state.staged {
                if let Some(b) = next {
                    files::replace(&files::script(home, b.sid), None, scripts[&id].as_bytes())?;
                    if !state.active.contains_key(&id) {
                        for (i, content) in payloads.iter().enumerate() {
                            files::replace(
                                &files::provider(home, id, i),
                                None,
                                content.as_bytes(),
                            )?;
                        }
                    }
                }
            }
            for (id, digest) in sources {
                if files::digest(&files::source(home, id))? != Some(digest) {
                    return Err("订阅已变化，请重新检查并确认。".into());
                }
            }
            for source in originals.values() {
                source.unchanged(home)?;
            }
            tx.commit().checked()
        })();
        let guard = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .checked()?;
        state
            .recover(home, &guard, &database::profiles(&guard)?)
            .map_err(|_| RECOVER)?;
        result?;
    } else {
        drop(tx);
    }
    if requests.values().all(Option::is_none) {
        return Ok("已解除所选接入，助手本机规则已保留。请重新启动 FlClash。".into());
    }
    drop(db);
    let detail = match publish::distribute(home, &mut state, rules) {
        Ok(v) if v["state"] == "pending" => "请重新启动 FlClash 并确认规则模式，实际出口尚未验证。",
        _ => "分发尚未完成，请检查接入状态并重试规则分发。",
    };
    Ok(format!("已配置所选订阅。{detail}"))
}

fn selection(msg: &Value) -> Result<BTreeMap<i64, Option<String>>> {
    match msg["action"].as_str() {
        Some("connect") => requests(&msg["profiles"], true),
        Some("disconnect") => requests(&msg["ids"], false),
        _ => Err("请重新确认操作。".into()),
    }
}

pub fn check_access(msg: &Value) -> Result<()> {
    let home = platform::discover()?;
    let db = home.join("database.sqlite");
    if !files::exists(&db)? {
        return Err(files::IO.into());
    }
    files::writable(&db)?;
    for id in selection(msg)?.keys() {
        for path in [files::script(&home, 1), files::provider(&home, *id, 0)] {
            let dir = path.parent().ok_or(files::IO)?;
            files::directory(dir, false)?;
            let parent = dir.ancestors().find(|p| p.exists()).ok_or(files::IO)?;
            files::writable(parent)?;
        }
    }
    Ok(())
}

pub fn apply(root: &Path, msg: &Value, rules: &[Rule]) -> Result<String> {
    configure(root, &platform::discover()?, msg, rules)
}

pub fn publish(root: &Path, rules: &[Rule]) -> Result<Value> {
    let mut state = State::load(root)?;
    if state.active.is_empty() && state.staged.is_empty() {
        return Ok(json!({"state":"local","detail":"已保存到本机，接入 FlClash 后分发。"}));
    }
    publish::distribute(&platform::discover()?, &mut state, rules)
}
