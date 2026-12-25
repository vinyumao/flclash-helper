//! One confirmed setup request runs under Backend's writer mutex. The adapter
//! is the only owner of the actual offline lock and database transaction.
use crate::{integration, rules::Rule};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

type Result<T> = std::result::Result<T, String>;
const CHANGED: &str = "FlClash 状态、订阅或代理组已变化，请重新检查并确认。";
const CONFIRM: &str = "请在接入窗口核对影响范围并明确确认本次操作。";
const MANUAL: &str = "请从菜单栏或系统托盘正常退出 FlClash，再重新检查并确认。";
const OLD_GUIDANCE: &str =
    "接入、修改映射或解除前，请从菜单栏或托盘完全退出 FlClash。日常增删规则无需退出。";

pub fn guidance(reason: &str) -> &str {
    if reason != OLD_GUIDANCE {
        return reason;
    }
    if cfg!(target_os = "macos") {
        "接入、更改映射或解除时，需确认重启 FlClash。日常增删规则无需重启。"
    } else {
        "日常增删规则无需退出 FlClash。"
    }
}

trait Client {
    fn quit_and_wait(&mut self) -> Result<()>;
    fn ensure_offline(&self) -> Result<()>;
    fn reopen(&self) -> Result<()>;
}

// No OS lifecycle API is compiled into the test executable.
#[cfg(any(test, not(target_os = "macos")))]
mod platform {
    use super::*;
    pub(super) struct Desktop;
    impl Desktop {
        pub(super) fn new(_: &Path) -> Self {
            Self
        }
    }
    impl Client for Desktop {
        fn quit_and_wait(&mut self) -> Result<()> {
            Err(MANUAL.into())
        }
        fn ensure_offline(&self) -> Result<()> {
            Ok(())
        }
        fn reopen(&self) -> Result<()> {
            Err(MANUAL.into())
        }
    }
}

fn confirmed(msg: &Value) -> Result<bool> {
    let running = msg["expectedRunning"].as_bool().ok_or(CONFIRM)?;
    if msg["confirmed"] != true || msg["allowRestart"].as_bool() != Some(running) {
        return Err(CONFIRM.into());
    }
    Ok(running)
}

pub(crate) fn preflight(msg: &Value, status: &Value, running: bool) -> Result<()> {
    if status["supported"] != true {
        return Err(status["reason"].as_str().unwrap_or(CHANGED).into());
    }
    if status["running"].as_bool() != Some(running) {
        return Err(CHANGED.into());
    }
    let attach = match msg["action"].as_str() {
        Some("connect") => true,
        Some("disconnect") => false,
        _ => return Err(CONFIRM.into()),
    };
    let requests = msg[if attach { "profiles" } else { "ids" }]
        .as_array()
        .ok_or(CONFIRM)?;
    let expected = msg["expectedProfiles"].as_array().ok_or(CONFIRM)?;
    let available = status["profiles"].as_array().ok_or(CHANGED)?;
    if requests.is_empty() || requests.len() != expected.len() {
        return Err(CONFIRM.into());
    }
    let mut seen = HashSet::new();
    for (req, original) in requests.iter().zip(expected) {
        let id = if attach { &req["id"] } else { req };
        let key = id.as_str().ok_or(CONFIRM)?;
        if !key
            .parse::<i64>()
            .is_ok_and(|n| n > 0 && n.to_string() == key)
            || !seen.insert(key)
            || original["id"] != *id
        {
            return Err(CONFIRM.into());
        }
        let mut matches = available.iter().filter(|p| p["id"] == *id);
        if matches.next() != Some(original) || matches.next().is_some() {
            return Err(CHANGED.into());
        }
        if attach {
            let target = &req["target"];
            if !target
                .as_str()
                .is_some_and(|s| !s.is_empty() && s.len() <= 512)
                || !["options", "nodes"].iter().any(|key| {
                    original[*key]
                        .as_array()
                        .is_some_and(|options| options.contains(target))
                })
                || (original["connected"] == true && original["target"] == *target)
            {
                return Err(CHANGED.into());
            }
        } else if original["connected"] != true {
            return Err(CHANGED.into());
        }
        // Recovery and conflicted records need manual shutdown. The offline
        // adapter can then decide which changes are safe to recover.
        if running && !original["reason"].is_null() {
            return Err(MANUAL.into());
        }
    }
    if running && recovering(status) {
        return Err(MANUAL.into());
    }
    Ok(())
}

fn recovering(status: &Value) -> bool {
    status["needsRecovery"] == true
        || status["reason"]
            .as_str()
            .is_some_and(|s| s.starts_with("接入变更尚未完成"))
}

pub fn configure(root: &Path, msg: &Value, rules: &[Rule]) -> Result<String> {
    if confirmed(msg)? {
        integration::check_access(msg)?;
    }
    run(
        msg,
        platform::Desktop::new(root),
        || integration::status(root),
        || integration::apply(root, msg, rules),
    )
}

fn run(
    msg: &Value,
    mut client: impl Client,
    mut status: impl FnMut() -> Result<Value>,
    apply: impl FnOnce() -> Result<String>,
) -> Result<String> {
    let running = confirmed(msg)?;
    preflight(msg, &status()?, running)?;
    if !running {
        client.ensure_offline()?;
        return apply().map(|detail| detail.replace("请重新启动 FlClash", "请自行启动 FlClash"));
    }

    client.quit_and_wait()?;
    let result = (|| {
        preflight(msg, &status()?, false)?;
        client.ensure_offline()?;
        // Never retain a probe descriptor across this call. On macOS closing
        // the same inode would release the adapter's POSIX record lock.
        apply()
    })();

    // Reopen even after a rejected transaction if the adapter can confirm
    // that the client is offline and no interrupted change needs recovery.
    let safe =
        status().is_ok_and(|s| s["supported"] == true && s["running"] == false && !recovering(&s));
    let restored = if safe {
        client.reopen()
    } else {
        Err("无法确认配置安全或 FlClash 已被其他程序打开，未自动启动。请重新检查接入状态。".into())
    };
    let result = result.map(|detail| {
        detail
            .replace("请重新启动 FlClash 并确认规则模式，", "")
            .replace("请重新启动 FlClash。", "")
    });
    match (result, restored) {
        (Ok(detail), Ok(())) => Ok(format!(
            "{detail}已重新打开 FlClash，请核对网络和规则模式。"
        )),
        (Err(error), Ok(())) => Err(format!(
            "配置操作未完成。{error}已重新打开 FlClash，请核对原配置和网络。"
        )),
        (Ok(detail), Err(error)) => Err(format!("{detail}{error}")),
        (Err(error), Err(reopen)) => Err(format!("配置操作未完成。{error}{reopen}")),
    }
}

#[cfg(all(target_os = "macos", not(test)))]
mod platform {
    use super::*;
    use block2::RcBlock;
    use objc2::rc::{autoreleasepool, Retained};
    use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
    use objc2_foundation::{NSError, NSString, NSURL};
    use std::{
        fs::{self, OpenOptions},
        os::{
            fd::AsRawFd,
            unix::{
                ffi::OsStrExt,
                fs::{MetadataExt, OpenOptionsExt},
            },
        },
        path::PathBuf,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    const BUNDLE_ID: &str = "com.follow.clash";
    const IDENTITY: &str =
        "无法确认 FlClash 安装版本、进程和单实例锁一致。请从菜单栏正常退出 FlClash，再重新检查。";
    const START: &str =
        "未能确认原 FlClash 已重新启动。请检查菜单栏，必要时手动打开原应用并核对网络。";
    const TIMEOUT: Duration = Duration::from_secs(15);

    #[derive(PartialEq, Eq)]
    struct Installation {
        bundle: PathBuf,
        executable: PathBuf,
        version: String,
        // Device, inode and change time of the bundle, plist and executable.
        stamps: [(u64, u64, i64, i64); 3],
        home: (u64, u64),
    }

    fn meta(path: &Path, directory: bool) -> Result<fs::Metadata> {
        if !path.is_absolute()
            || path
                .ancestors()
                .skip(1)
                .any(|p| !p.symlink_metadata().is_ok_and(|m| m.is_dir()))
        {
            return Err(IDENTITY.into());
        }
        let m = path.symlink_metadata().map_err(|_| IDENTITY)?;
        if (directory && m.is_dir()) || (!directory && m.is_file() && m.nlink() == 1) {
            Ok(m)
        } else {
            Err(IDENTITY.into())
        }
    }

    fn home() -> Result<PathBuf> {
        Ok(dirs::data_dir().ok_or(IDENTITY)?.join(BUNDLE_ID))
    }

    impl Installation {
        fn discover() -> Result<Self> {
            let mut found = None;
            for bundle in [
                PathBuf::from("/Applications/FlClash.app"),
                dirs::home_dir()
                    .ok_or(IDENTITY)?
                    .join("Applications/FlClash.app"),
            ] {
                match bundle.symlink_metadata() {
                    Ok(_) if found.is_none() => found = Some(bundle),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    _ => return Err(IDENTITY.into()),
                }
            }
            let bundle = found.ok_or(IDENTITY)?;
            let info = bundle.join("Contents/Info.plist");
            let executable = bundle.join("Contents/MacOS/FlClash");
            let stamp = |m: fs::Metadata| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
            let stamps = [
                stamp(meta(&bundle, true)?),
                stamp(meta(&info, false)?),
                stamp(meta(&executable, false)?),
            ];
            let plist = plist::Value::from_file(info).map_err(|_| IDENTITY)?;
            let dict = plist.as_dictionary().ok_or(IDENTITY)?;
            let field = |key: &str| dict.get(key).and_then(plist::Value::as_string);
            let version = field("CFBundleShortVersionString").ok_or(IDENTITY)?;
            if !matches!(version, "0.9.6" | "0.9.7")
                || field("CFBundleIdentifier") != Some(BUNDLE_ID)
                || field("CFBundleExecutable") != Some("FlClash")
            {
                return Err(IDENTITY.into());
            }
            let data = meta(&home()?, true)?;
            Ok(Self {
                bundle,
                executable,
                version: version.into(),
                stamps,
                home: (data.dev(), data.ino()),
            })
        }

        fn unchanged(&self) -> Result<()> {
            if Self::discover()? != *self {
                return Err(IDENTITY.into());
            }
            Ok(())
        }
    }

    // The Dart client holds a POSIX write lock from offset zero to EOF.
    // Merely observing a process named FlClash is never sufficient.
    fn owner() -> Result<Option<i32>> {
        let path = home()?.join("FlClash.lock");
        let expected = meta(&path, false)?;
        // Require exactly the access the adapter will need, without taking
        // a lock, creating the file or writing to it during preflight.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|_| IDENTITY)?;
        let actual = file.metadata().map_err(|_| IDENTITY)?;
        if actual.dev() != expected.dev() || actual.ino() != expected.ino() || !actual.is_file() {
            return Err(IDENTITY.into());
        }
        let mut lock = libc::flock {
            l_start: 0,
            l_len: 0,
            l_pid: 0,
            l_type: libc::F_WRLCK,
            l_whence: libc::SEEK_SET as _,
        };
        // SAFETY: descriptor remains live and F_GETLK only fills this flock.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) } != 0 {
            return Err(IDENTITY.into());
        }
        match lock.l_type {
            libc::F_UNLCK => Ok(None),
            libc::F_WRLCK if lock.l_start == 0 && lock.l_len == 0 && lock.l_pid > 1 => {
                Ok(Some(lock.l_pid))
            }
            _ => Err(IDENTITY.into()),
        }
    }

    fn gui() -> Result<Option<Retained<NSRunningApplication>>> {
        let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str(BUNDLE_ID),
        );
        match apps.count() {
            0 => Ok(None),
            1 => Ok(apps.firstObject()),
            _ => Err(IDENTITY.into()),
        }
    }

    fn same_process(app: &NSRunningApplication, install: &Installation) -> Result<()> {
        let pid = app.processIdentifier();
        let matches = |url: Option<Retained<NSURL>>, path: &Path| {
            url.filter(|u| u.isFileURL())
                .and_then(|u| u.path())
                .is_some_and(|p| Path::new(&p.to_string()) == path)
        };
        if pid <= 1
            || app.isTerminated()
            || !app.isFinishedLaunching()
            || !matches(app.bundleURL(), &install.bundle)
            || !matches(app.executableURL(), &install.executable)
            || app.bundleIdentifier().as_deref() != Some(&*NSString::from_str(BUNDLE_ID))
        {
            return Err(IDENTITY.into());
        }
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let mut bsd = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let len = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: both Darwin queries write into valid, appropriately sized
        // buffers. Inspect the record only after an exact-size result.
        let info = unsafe {
            let n = libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32);
            if n <= 0
                || path.split(|c| *c == 0).next() != Some(install.executable.as_os_str().as_bytes())
                || libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, bsd.as_mut_ptr().cast(), len)
                    != len
            {
                return Err(IDENTITY.into());
            }
            bsd.assume_init()
        };
        // SAFETY: geteuid has no preconditions.
        let user = unsafe { libc::geteuid() };
        if info.pbi_uid != user
            || info.pbi_ruid != user
            || info.pbi_pid != pid as u32
            || install.stamps[1..].iter().any(|s| {
                (s.2, s.3 / 1000) > (info.pbi_start_tvsec as i64, info.pbi_start_tvusec as i64)
            })
            || owner()? != Some(pid)
            || app.isTerminated()
        {
            return Err(IDENTITY.into());
        }
        Ok(())
    }

    pub(super) struct Desktop<'a> {
        original: Option<Installation>,
        root: &'a Path,
    }
    impl<'a> Desktop<'a> {
        pub(super) fn new(root: &'a Path) -> Self {
            Self {
                original: None,
                root,
            }
        }
    }

    fn writable(dir: &Path) -> Result<()> {
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(|_| IDENTITY)?;
        // SAFETY: access only inspects a valid, NUL-terminated path.
        if unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
            return Err("无法写入助手或 FlClash 的配置目录，未请求退出。请检查目录权限。".into());
        }
        Ok(())
    }

    impl Client for Desktop<'_> {
        fn quit_and_wait(&mut self) -> Result<()> {
            let install = Installation::discover()?;
            writable(self.root)?;
            writable(&home()?)?;
            let app = autoreleasepool(|_| {
                let app = gui()?.ok_or(IDENTITY)?;
                same_process(&app, &install)?;
                install.unchanged()?;
                if !app.terminate() {
                    return Err(MANUAL.to_owned());
                }
                Ok(app)
            })?;
            self.original = Some(install);
            let deadline = Instant::now() + TIMEOUT;
            while Instant::now() < deadline {
                if app.isTerminated() && self.ensure_offline().is_ok() {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(200));
            }
            Err("未能在 15 秒内确认 FlClash 已退出并释放锁。未修改接入，请核对菜单栏和网络状态后重试。".into())
        }

        fn ensure_offline(&self) -> Result<()> {
            if let Some(install) = self.original.as_ref() {
                install.unchanged()?;
            }
            if autoreleasepool(|_| gui())?.is_some() || owner()?.is_some() {
                return Err(MANUAL.into());
            }
            Ok(())
        }

        fn reopen(&self) -> Result<()> {
            let install = self.original.as_ref().ok_or(START)?;
            self.ensure_offline().map_err(|_| START)?;
            let path = install.bundle.to_str().ok_or(START)?;
            let (tx, rx) = mpsc::channel();
            let deadline = Instant::now() + TIMEOUT;
            autoreleasepool(|_| {
                let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(path), true);
                let config = NSWorkspaceOpenConfiguration::configuration();
                config.setActivates(false);
                config.setPromptsUserIfNeeded(false);
                config.setAddsToRecentItems(false);
                config.setAllowsRunningApplicationSubstitution(false);
                let done =
                    RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
                        let _ = tx.send(!app.is_null() && error.is_null());
                    });
                NSWorkspace::sharedWorkspace()
                    .openApplicationAtURL_configuration_completionHandler(
                        &url,
                        &config,
                        Some(&done),
                    );
            });
            if rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) != Ok(true) {
                return Err(START.into());
            }
            while Instant::now() < deadline {
                if autoreleasepool(|_| {
                    gui()?
                        .ok_or_else(|| START.to_owned())
                        .and_then(|app| same_process(&app, install))
                })
                .is_ok()
                {
                    return install.unchanged().map_err(|_| START.into());
                }
                thread::sleep(Duration::from_millis(200));
            }
            Err(START.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    struct Fake<'a> {
        events: &'a RefCell<Vec<&'static str>>,
        stop_error: bool,
        open_error: bool,
    }
    impl Client for Fake<'_> {
        fn quit_and_wait(&mut self) -> Result<()> {
            self.events.borrow_mut().push("quit");
            if self.stop_error {
                Err("timeout".into())
            } else {
                Ok(())
            }
        }
        fn ensure_offline(&self) -> Result<()> {
            self.events.borrow_mut().push("offline");
            Ok(())
        }
        fn reopen(&self) -> Result<()> {
            self.events.borrow_mut().push("reopen");
            if self.open_error {
                Err("restart failed".into())
            } else {
                Ok(())
            }
        }
    }

    fn example(running: bool, attach: bool) -> (Value, Value) {
        let profiles = json!([{"id":"1","name":"Example","connected":!attach,"options":["Test"],"target":"Test","reason":null}]);
        let mut request = json!({"confirmed":true,"expectedRunning":running,"allowRestart":running,"expectedProfiles":profiles});
        if attach {
            request["action"] = json!("connect");
            request["profiles"] = json!([{"id":"1","target":"Test"}]);
        } else {
            request["action"] = json!("disconnect");
            request["ids"] = json!(["1"]);
        }
        (
            request,
            json!({"profiles":profiles,"running":running,"supported":true}),
        )
    }

    #[test]
    fn consent_and_selection_are_checked_before_quit() {
        let (request, status) = example(true, true);
        let events = RefCell::new(Vec::new());
        for key in [
            "confirmed",
            "allowRestart",
            "expectedRunning",
            "expectedProfiles",
            "profiles",
        ] {
            let mut invalid = request.clone();
            invalid[key] = Value::Null;
            assert!(run(
                &invalid,
                Fake::new(&events),
                || Ok(status.clone()),
                || panic!()
            )
            .is_err());
        }
        let mut wrong_target = request.clone();
        wrong_target["profiles"][0]["target"] = json!("Other");
        assert!(run(
            &wrong_target,
            Fake::new(&events),
            || Ok(status.clone()),
            || panic!()
        )
        .is_err());
        let mut changed = status.clone();
        changed["profiles"][0]["name"] = json!("Changed");
        assert!(run(
            &request,
            Fake::new(&events),
            || Ok(changed.clone()),
            || panic!()
        )
        .is_err());
        changed = status;
        changed["running"] = json!(false);
        assert!(run(
            &request,
            Fake::new(&events),
            || Ok(changed.clone()),
            || panic!()
        )
        .is_err());
        assert!(events.borrow().is_empty());
    }

    impl<'a> Fake<'a> {
        fn new(events: &'a RefCell<Vec<&'static str>>) -> Self {
            Self {
                events,
                stop_error: false,
                open_error: false,
            }
        }
    }

    #[test]
    fn closes_only_the_running_client_and_rechecks_before_writing() {
        for attach in [true, false] {
            for running in [true, false] {
                let events = RefCell::new(Vec::new());
                let (msg, mut status) = example(running, attach);
                let result = run(
                    &msg,
                    Fake::new(&events),
                    || {
                        let current = status.clone();
                        status["running"] = json!(false);
                        Ok(current)
                    },
                    || {
                        events.borrow_mut().push("apply");
                        Ok("请重新启动 FlClash。".into())
                    },
                )
                .unwrap();
                if running {
                    assert_eq!(*events.borrow(), ["quit", "offline", "apply", "reopen"]);
                    assert!(result.contains("已重新打开"));
                } else {
                    assert_eq!(*events.borrow(), ["offline", "apply"]);
                    assert!(result.contains("请自行启动"));
                }
            }
        }
    }

    #[test]
    fn timeout_stale_profile_recovery_and_reopen_failures_are_not_success() {
        let (msg, active) = example(true, true);
        let (_, offline) = example(false, true);
        for case in ["timeout", "stale", "rollback", "interrupted", "restart"] {
            let events = RefCell::new(Vec::new());
            let mut client = Fake::new(&events);
            client.stop_error = case == "timeout";
            client.open_error = case == "restart";
            let mut before = offline.clone();
            if case == "stale" {
                before["profiles"][0]["options"] = json!([]);
            }
            let mut after = offline.clone();
            if case == "interrupted" {
                after["needsRecovery"] = json!(true);
            }
            let mut states = [active.clone(), before, after].into_iter();
            let result = run(
                &msg,
                client,
                || Ok(states.next().unwrap()),
                || {
                    events.borrow_mut().push("apply");
                    if case == "restart" {
                        Ok("已配置。".into())
                    } else {
                        Err("rejected".into())
                    }
                },
            );
            let message = result.unwrap_err();
            let calls = events.borrow();
            match case {
                "timeout" => assert_eq!(*calls, ["quit"]),
                "stale" => assert_eq!(*calls, ["quit", "reopen"]),
                "interrupted" => assert_eq!(*calls, ["quit", "offline", "apply"]),
                _ => assert_eq!(*calls, ["quit", "offline", "apply", "reopen"]),
            }
            if case == "restart" {
                assert!(message.contains("restart failed"));
            }
        }
    }
}
