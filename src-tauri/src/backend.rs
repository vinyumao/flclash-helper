use crate::{
    connections::{self, History},
    extension, integration, ipc, lifecycle,
    rules::{Rule, Store},
    shortcut::Binding,
    windows,
};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

pub type Shared = Mutex<Backend>;
const TRAY_STYLE: &str = "tray-icon.txt";

pub struct Backend {
    root: PathBuf,
    bundled: PathBuf,
    store: Store,
    history: History,
    shortcut: Binding,
    pub monochrome_tray: bool,
    extension_error: Option<String>,
    last_browser: [Option<Instant>; 2],
    pub closing: bool,
}

#[derive(Clone, Copy)]
pub enum Source<'a> {
    Window(&'a str),
    Native,
}

impl Backend {
    pub fn new(root: &Path, bundled: PathBuf) -> Result<Self, String> {
        let store = Store::open(&root.join("rules.sqlite3"))?;
        Ok(Self {
            root: root.into(),
            bundled,
            store,
            history: History::default(),
            shortcut: Binding::default(),
            monochrome_tray: matches!(
                std::fs::read_to_string(root.join(TRAY_STYLE)).as_deref(),
                Ok("mono")
            ),
            extension_error: None,
            last_browser: [None; 2],
            closing: false,
        })
    }

    pub fn initialize(&mut self, app: &AppHandle) -> Result<(), String> {
        self.shortcut.load(app, &self.root);
        self.extension_error = extension::prepare(&self.root, &self.bundled).err();
        if self.store.dirty()? {
            self.publish();
        }
        Ok(())
    }

    // Called under the same mutex as change(), including on recovery. Never
    // report a failed save once the local transaction has been committed.
    fn publish(&self) -> Value {
        self.publish_with(|rules| integration::publish(&self.root, rules))
    }

    fn publish_with(&self, publish: impl FnOnce(&[Rule]) -> Result<Value, String>) -> Value {
        let result = self.store.snapshot().and_then(|rules| publish(&rules));
        match result {
            Ok(reply) if reply["state"] == "partial" => reply,
            Ok(reply)
                if matches!(
                    reply["state"].as_str(),
                    Some("local" | "pending" | "applied")
                ) && self.store.mark_clean().is_ok() =>
            {
                reply
            }
            _ => {
                json!({"state":"partial","detail":"本机规则已保存，分发未完成，请在桌面助手中重试"})
            }
        }
    }

    pub fn needs_retry(&self) -> bool {
        self.store.dirty().unwrap_or(true)
    }

    fn change_tray_icon(
        &mut self,
        monochrome: bool,
        apply: impl Fn(bool) -> Result<(), String>,
    ) -> Result<(), String> {
        if monochrome == self.monochrome_tray {
            return Ok(());
        }
        const ERROR: &str = "无法保存图标设置，请检查本机数据目录权限";
        let mut file = tempfile::NamedTempFile::new_in(&self.root).map_err(|_| ERROR)?;
        let style = if monochrome { "mono" } else { "color" };
        file.write_all(style.as_bytes()).map_err(|_| ERROR)?;
        apply(monochrome)?;
        if file.persist(self.root.join(TRAY_STYLE)).is_err() {
            apply(self.monochrome_tray)?;
            return Err(ERROR.into());
        }
        self.monochrome_tray = monochrome;
        Ok(())
    }

    fn setup_result(&self, result: Result<String, String>) -> Result<Value, String> {
        // FH05 returns a committed mapping with a partial distribution as a
        // detail string. A later restart failure can also carry that detail.
        let detail = match &result {
            Ok(detail) | Err(detail) => detail,
        };
        if detail.contains("分发尚未完成") {
            self.store
                .mark_dirty()
                .map_err(|_| format!("{detail}无法记录重试状态，请检查助手数据目录的写入权限。"))?;
            return Err(detail.clone());
        }
        result.map(|detail| json!({"detail":detail}))
    }

    // Extension messages are short-lived. A manual check reads the recent
    // handshake without querying FlClash or extending the handshake lifetime.
    fn connection_status(&self) -> Value {
        let error = self
            .extension_error
            .clone()
            .or_else(|| extension::check(&self.root).err());
        let [chrome, edge] = self.last_browser.map(|last| {
            last.filter(|_| error.is_none())
                .map(|time| {
                    Duration::from_secs(120)
                        .saturating_sub(time.elapsed())
                        .as_millis() as u64
                })
                .unwrap_or_default()
        });
        json!({
            "extensionError": error,
            "browserConnected": chrome > 0 || edge > 0,
            "browsers": {"chrome":chrome > 0, "edge":edge > 0},
            "browserTtlMs": {"chrome":chrome, "edge":edge},
        })
    }

    fn status(&self, native: bool) -> Result<Value, String> {
        let profiles = integration::status(&self.root).unwrap_or_else(|reason| json!({
            "connected":0,"total":0,"profiles":[],"running":false,"supported":false,"reason":reason
        }));
        let connection = self.connection_status();
        let mut result = json!({
            "count":self.store.count()?,
            "connected":profiles["connected"], "total":profiles["total"],
            "running":profiles["running"], "supported":profiles["supported"],
            "browserConnected": connection["browserConnected"], "profiles":[],
        });
        if native {
            // Legacy popups interpret "version" as a strict equality check.
            // Never trigger a reload if local file preparation failed.
            result["protocol"] = json!(ipc::PROTOCOL);
            if connection["extensionError"].is_null() {
                result["extensionVersion"] = json!(extension::VERSION);
            }
        } else {
            result["version"] = json!(env!("CARGO_PKG_VERSION"));
            result["ruleMode"] = profiles["ruleMode"].clone();
            result["profiles"] = profiles["profiles"].clone();
            result["reason"] = profiles["reason"].clone();
            result["shortcut"] = json!(self.shortcut.value);
            result["shortcutError"] = json!(self.shortcut.error);
            result["monochromeTray"] = json!(self.monochrome_tray);
            result["extensionPath"] = json!(self.root.join("extension").to_string_lossy());
            for key in ["extensionError", "browsers", "browserTtlMs"] {
                result[key] = connection[key].clone();
            }
            let mut reasons = Vec::new();
            if let Some(reason) = profiles["reason"].as_str() {
                reasons.push(reason.to_owned());
            }
            if let Some(target) = self.store.suspended_target()? {
                reasons.push(format!(
                    "旧规则 {target} 的匹配范围已失效，已暂停分发，请在管理规则中移除。"
                ));
            }
            if profiles["needsRetry"] == true && !self.store.dirty()? {
                self.store.mark_dirty()?;
            }
            let dirty = self.store.dirty()?;
            result["needsRetry"] = json!(dirty);
            if dirty {
                reasons.push(
                    "上次分发未完成，请检查接入状态后在托盘菜单中选择「重试规则分发」。".into(),
                );
            }
            if !reasons.is_empty() {
                result["reason"] = json!(reasons.join(" "));
            }
        }
        Ok(result)
    }

    fn prepare(&mut self, msg: &Value, open: bool) -> Result<(), String> {
        let prepare = extension::prepare(&self.root, &self.bundled);
        self.extension_error = prepare.clone().err();
        prepare?;
        if !open || msg.get("browser").is_some() {
            let browser = msg["browser"].as_str().ok_or("请选择 Chrome 或 Edge")?;
            extension::register(&self.root, browser)?;
        }
        if open {
            open_folder(&self.root.join("extension"))?;
        }
        Ok(())
    }

    fn execute(
        &mut self,
        app: Option<&AppHandle>,
        source: Source<'_>,
        msg: &Value,
    ) -> Result<Value, String> {
        if self.closing {
            return Err("助手即将退出，请稍后再试".into());
        }
        let action = msg["action"].as_str().ok_or("缺少请求操作")?;
        let native = matches!(source, Source::Native);
        if native {
            ipc::validate(msg)?;
            if let Some(browser) = msg["browser"].as_str() {
                self.last_browser[usize::from(browser == "edge")] = Some(Instant::now());
                if action == "status" {
                    refresh(app);
                }
            }
        }
        let desktop = || app.ok_or("无法访问窗口");
        match action {
            "checkConnection" => return Ok(self.connection_status()),
            "currentView" => {
                let Source::Window(label) = source else {
                    return Err("请从主窗口操作".into());
                };
                return Ok(json!({"view":windows::desktop_page(label).ok_or("请从主窗口操作")?}));
            }
            "status" => {
                let reply = self.status(native)?;
                if let Some(app) = app.filter(|_| !native) {
                    windows::retry_enabled(app, self.needs_retry());
                }
                return Ok(reply);
            }
            "preview" | "list" => return self.store.read(msg),
            "inspectHosts" if native => {
                let rules = msg["hosts"]
                    .as_array()
                    .ok_or("缺少域名")?
                    .iter()
                    .map(|host| self.store.inspect(host.as_str().ok_or("域名无效")?))
                    .collect::<Result<Vec<_>, String>>()?;
                let mut reply = json!({"rules":rules});
                self.history.populate(msg, &mut reply, Instant::now());
                return Ok(reply);
            }
            "checkController" if matches!(source, Source::Window(label) if windows::desktop_page(label) == Some("settings")) =>
            {
                return Ok(json!({}));
            }
            "set" | "remove" | "undo" => {
                let token = self.store.change(msg)?;
                let reply = self.publish();
                if let Some(app) = app {
                    windows::retry_enabled(app, self.needs_retry());
                }
                let mut result = json!({"state":reply["state"]});
                if let Some(token) = token {
                    result["token"] = Value::String(token);
                }
                if !native {
                    result["detail"] = reply["detail"].clone();
                }
                refresh(app);
                return Ok(result);
            }
            "retryPublish" => {
                if !self.store.dirty()? {
                    return Err("当前没有待重试的规则分发".into());
                }
                let reply = self.publish();
                if let Some(app) = app {
                    windows::retry_enabled(app, self.needs_retry());
                }
                refresh(app);
                return Ok(reply);
            }
            "open" => windows::show(desktop()?, msg["view"].as_str().ok_or("未指定窗口")?)?,
            "hide" => {
                if let Source::Window(label) = source {
                    desktop()?
                        .get_webview_window(label)
                        .ok_or("未找到窗口")?
                        .hide()
                        .map_err(|_| "无法隐藏窗口")?;
                }
            }
            "setTrayIcon" => {
                if !matches!(source, Source::Window(label) if windows::desktop_page(label) == Some("settings"))
                {
                    return Err("请在扩展与设置中切换图标".into());
                }
                let monochrome = msg["monochrome"].as_bool().ok_or("图标样式无效")?;
                let app = desktop()?;
                self.change_tray_icon(monochrome, |value| windows::set_tray_icon(app, value))?;
            }
            "shortcut" => {
                self.shortcut.set(
                    desktop()?,
                    &self.root,
                    msg["value"].as_str().ok_or("缺少快捷键")?,
                )?;
                refresh(app);
            }
            "prepare" | "register" | "folder" => {
                self.prepare(msg, action == "folder")?;
                refresh(app);
            }
            "connect" | "disconnect" => {
                if !matches!(source, Source::Window(label) if windows::desktop_page(label) == Some("setup"))
                {
                    return Err("请在接入窗口核对订阅并确认操作。".into());
                }
                let rules = if action == "connect" {
                    self.store.snapshot()?
                } else {
                    Vec::new()
                };
                let result = self.setup_result(lifecycle::configure(&self.root, msg, &rules));
                if let Some(app) = app {
                    windows::retry_enabled(app, self.needs_retry());
                }
                refresh(app);
                return result;
            }
            "quit" => {
                self.closing = true;
                desktop()?.exit(0);
            }
            _ => return Err("不支持此操作".into()),
        }
        Ok(json!({}))
    }
}

fn refresh(app: Option<&AppHandle>) {
    if let Some(app) = app {
        let _ = app.emit("refresh", ());
    }
}

// Only the resident app starts this worker. The setup mutex protects
// FlClash.lock probes, but is never held during HTTP, parsing or sleep.
pub fn start_monitor(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("connection-monitor".into())
        .spawn(move || {
            let state = app.state::<Shared>();
            connections::monitor(
                || {
                    let backend = state.lock().ok()?;
                    if backend.closing {
                        return None;
                    }
                    Some(integration::controller())
                },
                |sample| {
                    let Ok(mut backend) = state.lock() else {
                        return false;
                    };
                    if backend.closing {
                        return false;
                    }
                    backend.history.record(sample, Instant::now());
                    true
                },
            )
        })?;
    Ok(())
}

pub fn dispatch(app: &AppHandle, source: Source<'_>, message: &Value) -> Value {
    let state = app.state::<Shared>();
    let mut controller = None;
    let result = state
        .lock()
        .map_err(|_| "本机助手遇到错误，请重启".to_owned())
        .and_then(|mut backend| {
            let mut reply = backend.execute(Some(app), source, message)?;
            if message["action"] == "checkController" {
                match integration::controller() {
                    Ok(current) => controller = Some(current),
                    Err(issue) => reply["connection"] = json!(issue),
                }
            }
            Ok(reply)
        });
    // Both callers run on worker threads. Release the rule writer lock before HTTP.
    let mut reply = result.unwrap_or_else(|error| json!({"error":error}));
    if let Some(controller) = controller {
        reply["connection"] = match tauri::async_runtime::block_on(controller.check()) {
            Ok(()) => json!("available"),
            Err(issue) => json!(issue),
        };
    }
    reply
}

fn open_folder(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    let command = "explorer.exe";
    #[cfg(target_os = "macos")]
    let command = "/usr/bin/open";
    #[cfg(not(any(windows, target_os = "macos")))]
    let command = "xdg-open";
    let mut child = Command::new(command)
        .arg(path)
        .spawn()
        .map_err(|_| "无法打开文件夹，请复制路径后手动打开")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspection_is_bounded_read_only_and_prefers_exact_rules() {
        let dir = tempfile::tempdir().unwrap();
        let mut backend = Backend::new(dir.path(), dir.path().join("resources")).unwrap();
        for (target, kind, policy) in [
            ("example.org", "suffix", "direct"),
            ("a.example.org", "exact", "reject"),
            ("192.0.2.1", "ipv4", "proxy"),
        ] {
            backend
                .store
                .change(&json!({"action":"set","target":target,"kind":kind,"policy":policy}))
                .unwrap();
        }
        let mut msg = json!({"action":"inspectHosts","browser":"chrome","protocol":1,"version":"0.1.5",
            "hosts":["a.example.org","b.example.org","192.0.2.1","192.0.2.2"]});
        let reply = backend.execute(None, Source::Native, &msg).unwrap();
        assert_eq!(
            reply["rules"],
            json!([{"policy":"reject","inherited":false},
            {"policy":"direct","inherited":true},{"policy":"proxy","inherited":false},{"policy":null}])
        );
        for hosts in [
            json!(["https://example.org/path"]),
            json!(["example.org:80"]),
            json!([]),
            json!(vec!["example.org"; 129]),
        ] {
            msg["hosts"] = hosts;
            assert!(ipc::validate(&msg).is_err());
        }
        msg["hosts"] = json!(["example.org"]);
        msg["port"] = json!(80);
        assert!(ipc::validate(&msg).is_err());
        assert!(ipc::validate(&json!({"action":"setController","port":80})).is_err());
        assert!(ipc::validate(&json!({"action":"checkController"})).is_err());
        assert!(backend
            .execute(
                None,
                Source::Window("quick"),
                &json!({"action":"setController","port":80})
            )
            .is_err());
        assert_eq!(backend.store.count().unwrap(), 3);
    }

    #[test]
    fn tray_icon_defaults_to_color_and_only_persists_successful_switches() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Backend::new(dir.path(), dir.path().join("resources")).unwrap();
        let mut backend = open();
        assert!(!backend.monochrome_tray);
        backend.change_tray_icon(true, |_| Ok(())).unwrap();
        drop(backend);
        let mut backend = open();
        assert!(backend.monochrome_tray);
        assert!(backend
            .change_tray_icon(false, |_| Err("failed".into()))
            .is_err());
        assert!(backend.monochrome_tray && open().monochrome_tray);
        backend.change_tray_icon(false, |_| Ok(())).unwrap();
        assert!(!open().monochrome_tray);
    }

    #[test]
    fn checking_connection_does_not_create_or_extend_browser_activity() {
        let dir = tempfile::tempdir().unwrap();
        let extension = dir.path().join("extension");
        let mut backend = Backend::new(dir.path(), dir.path().join("resources")).unwrap();
        let check = json!({"action":"checkConnection"});
        let desktop = Source::Window("desktop");
        assert!(backend.execute(None, Source::Native, &check).is_err());
        let missing = backend.execute(None, desktop, &check).unwrap();
        assert!(missing["extensionError"].is_string());
        assert_eq!(missing["browserConnected"], false);
        std::fs::create_dir(&extension).unwrap();
        std::fs::write(
            extension.join("manifest.json"),
            include_bytes!("../../extension/manifest.json"),
        )
        .unwrap();
        std::fs::write(extension.join("reload.js"), b"worker").unwrap();
        std::fs::write(extension.join("index.html"), b"popup").unwrap();
        let before = [
            Some(Instant::now()),
            Instant::now().checked_sub(Duration::from_secs(121)),
        ];
        backend.last_browser = before;
        let status = backend.execute(None, desktop, &check).unwrap();
        assert_eq!(status["browsers"], json!({"chrome":true,"edge":false}));
        assert_eq!(status["browserTtlMs"]["edge"], 0);
        assert!(status["browserTtlMs"]["chrome"].as_u64().unwrap() > 0);
        assert_eq!(backend.last_browser, before);
        assert!(status.get("profiles").is_none());
    }

    #[test]
    fn lifecycle_only_accepts_the_desktop_setup_page() {
        let dir = tempfile::tempdir().unwrap();
        let mut backend = Backend::new(dir.path(), dir.path().join("resources")).unwrap();
        for operation in ["connect", "disconnect"] {
            let request = json!({"action":operation,"confirmed":true,"allowRestart":true,"expectedRunning":true});
            for source in [
                Source::Native,
                Source::Window("setup"),
                Source::Window("rules"),
                Source::Window("settings"),
                Source::Window("quick"),
            ] {
                assert!(backend
                    .execute(None, source, &request)
                    .unwrap_err()
                    .contains("请在"));
            }
        }
    }

    #[test]
    fn lifecycle_partial_distribution_is_retryable_after_relaunch() {
        let dir = tempfile::tempdir().unwrap();
        let open = || Backend::new(dir.path(), dir.path().join("resources")).unwrap();
        let backend = open();
        assert!(!backend.needs_retry());
        let partial = "已配置所选订阅。分发尚未完成，请检查接入状态并重试规则分发。";
        assert!(backend.setup_result(Ok(partial.into())).is_err());
        drop(backend);
        let backend = open();
        assert!(backend.needs_retry());
        backend.publish_with(|_| Ok(json!({"state":"pending"})));
        assert!(!backend.needs_retry());
        assert!(backend
            .setup_result(Err(format!("{partial}未能重新打开。")))
            .is_err());
        assert!(backend.needs_retry());
    }

    #[test]
    fn retry_after_partial_removal_does_not_consume_undo() {
        let dir = tempfile::tempdir().unwrap();
        let mut service = Backend::new(dir.path(), dir.path().join("resources")).unwrap();
        let msg = json!({"action":"set","target":"192.0.2.4","kind":"ipv4","policy":"direct"});
        service.store.change(&msg).unwrap();
        let remove = json!({"action":"remove","target":"192.0.2.4","kind":"ipv4"});
        let token = service.store.change(&remove).unwrap().unwrap();
        let result = service.publish_with(|rules| {
            assert!(rules.is_empty());
            Ok(json!({"state":"partial"}))
        });
        assert_eq!(result["state"], "partial");
        assert!(service.needs_retry());
        assert!(service
            .execute(None, Source::Native, &json!({"action":"retryPublish"}))
            .is_err());
        let result = service.publish_with(|rules| {
            assert!(rules.is_empty());
            Ok(json!({"state":"pending"}))
        });
        assert_eq!(result["state"], "pending");
        assert!(!service.needs_retry());
        service
            .store
            .change(&json!({"action":"undo","token":token}))
            .unwrap();
        assert_eq!(service.store.count().unwrap(), 1);
    }
}
