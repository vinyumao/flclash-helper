//! Release metadata stays in Rust. Only the settings page may request a
//! check and confirm the last offer. No updater permissions go to JavaScript.
use crate::backend::Shared;
use semver::Version;
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tauri::{async_runtime, AppHandle, Manager, WebviewWindow};
use tauri_plugin_updater::{Error, Update, UpdaterExt};
use url::Url;

const RELEASES: &str = "https://github.com/vinyumao/flclash-helper/releases/download/";
const RECHECK: &str = "更新信息已失效，请重新检查更新";
const INCOMPATIBLE: &str = "该正式版没有适用于当前系统及架构的更新包";
const INVALID: &str = "更新包来源或版本与正式发布信息不符，已停止更新";
pub type Pending = async_runtime::Mutex<Option<Update>>;

fn platform() -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("darwin-aarch64"),
        ("windows", "x86_64") => Ok("windows-x86_64"),
        _ => Err(INCOMPATIBLE.into()),
    }
}

fn newer(current: &Version, remote: &Version) -> bool {
    remote.pre.is_empty() && remote.build.is_empty() && remote.cmp_precedence(current).is_gt()
}

fn asset_url(target: &str, version: &str) -> Result<String, String> {
    let suffix = match target {
        "darwin-aarch64" => "aarch64.app.tar.gz",
        "windows-x86_64" => "x64-setup.exe",
        _ => return Err(INCOMPATIBLE.into()),
    };
    Ok(format!(
        "{RELEASES}v{version}/FlClash-Helper_{version}_{suffix}"
    ))
}

fn redirect_allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && (url.as_str().starts_with(RELEASES)
            || matches!(
                url.host_str(),
                Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            ))
}

fn update_error(error: Error) -> String {
    match error {
        Error::TargetNotFound(_)
        | Error::TargetsNotFound(_)
        | Error::UnsupportedArch
        | Error::UnsupportedOs => INCOMPATIBLE,
        Error::ReleaseNotFound => "GitHub 暂未提供可用的正式版更新清单，请稍后重试",
        Error::Reqwest(e) if e.is_timeout() => "连接 GitHub 超时，请检查网络后重试",
        Error::Reqwest(e) if e.is_decode() => "更新清单格式错误，请稍后重新检查",
        Error::Reqwest(_) | Error::Network(_) => "无法从 GitHub 获取更新，请检查网络后重试",
        Error::Serialization(_) | Error::Semver(_) => "更新清单无效，请稍后重新检查",
        Error::Minisign(_)
        | Error::SignatureUtf8(_)
        | Error::Base64(_)
        | Error::MissingSignedVersion
        | Error::SignedVersionMismatch { .. } => {
            "更新签名或签署版本验证失败，已阻止安装，请重新检查更新"
        }
        Error::PreviousAppNotRestored(_) => {
            "安装及旧版恢复未完成，请从项目 GitHub Releases 重新安装助手"
        }
        Error::Io(_) | Error::TempDirNotFound | Error::TempDirNotOnSameMountPoint => {
            "无法安装更新，请检查应用目录权限、磁盘空间和文件占用后重试"
        }
        _ => "更新未完成，请重新检查更新或从项目 GitHub Releases 安装",
    }
    .to_owned()
}

fn validate_request(label: &str, message: &Value) -> Result<(), String> {
    let install = message["action"] == "installUpdate";
    if label != "settings"
        || (!install && message["action"] != "checkUpdate")
        || !message.as_object().is_some_and(|obj| {
            obj.keys().all(|key| {
                key == "action" || (install && key == "version" && message[key].is_string())
            })
        })
    {
        return Err("请从「扩展与设置」检查和安装更新".into());
    }
    Ok(())
}

async fn check(app: &AppHandle, pending: &mut Option<Update>) -> Result<Value, String> {
    *pending = None;
    let target = platform()?;
    let updater = app
        .updater_builder()
        .target(target)
        .version_comparator(|current, release| newer(&current, &release.version))
        .timeout(Duration::from_secs(20))
        // On Windows the default hook tears down the tray before ShellExecute.
        // Keep it usable if launching the installer fails. Success exits the process.
        .on_before_exit(|| {})
        .configure_client(|client| {
            client
                .https_only(true)
                .connect_timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() < 5 && redirect_allowed(attempt.url()) {
                        attempt.follow()
                    } else {
                        attempt.error("unexpected release redirect")
                    }
                }))
        })
        .build()
        .map_err(update_error)?;
    let Some(mut offer) = updater.check().await.map_err(update_error)? else {
        return Ok(json!({"version":null}));
    };
    let asset = &offer.raw_json["platforms"][target];
    if offer.download_url.as_str() != asset_url(target, &offer.version)?
        || asset["url"] != offer.download_url.as_str()
        || offer.signature.trim().is_empty()
        || asset["signature"] != offer.signature
    {
        return Err(INVALID.into());
    }
    let mut body = match target {
        "darwin-aarch64" => "macOS · Apple 芯片",
        _ => "Windows · x64",
    }
    .to_owned();
    if let Some(size) = asset["size"].as_u64().filter(|n| *n > 0) {
        body.push_str(&format!(" · {:.1} MiB", size as f64 / 1_048_576.));
    }
    if let Some(notes) = offer
        .body
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body.push_str("\n\n");
        body.extend(notes.chars().take(4000));
    }
    offer.timeout = Some(Duration::from_secs(180));
    let reply = json!({"version":offer.version,"body":body});
    *pending = Some(offer);
    Ok(reply)
}

fn app_bundle(exe: &Path) -> bool {
    let Some(macos) = exe.parent() else {
        return false;
    };
    let Some(contents) = macos.parent() else {
        return false;
    };
    let Some(bundle) = contents.parent() else {
        return false;
    };
    macos.ends_with("MacOS")
        && contents.ends_with("Contents")
        && bundle.extension().is_some_and(|s| s == "app")
        && !bundle.starts_with("/Volumes")
        && !bundle
            .components()
            .any(|part| part.as_os_str() == "AppTranslocation")
}

// The Windows installer outlives the process. Prevent a browser handshake
// from relaunching the old executable during the NSIS handoff. A failed or
// cancelled external installer must not block the previous version forever.
#[cfg(any(windows, test))]
pub mod handoff {
    use std::{
        fs,
        io::Write,
        path::{Path, PathBuf},
        time::Duration,
    };
    const MARKER: &str = "nsis-update.pending";
    const GRACE: Duration = Duration::from_secs(180);

    pub fn begin(root: &Path, version: &str) -> Result<PathBuf, String> {
        let path = root.join(MARKER);
        let error = "无法记录安装状态，请检查助手数据目录写入权限";
        let mut file = tempfile::NamedTempFile::new_in(root).map_err(|_| error)?;
        file.write_all(version.as_bytes())
            .and_then(|_| file.as_file().sync_all())
            .map_err(|_| error)?;
        file.persist(&path).map_err(|_| error)?;
        Ok(path)
    }

    pub fn ensure_ready(root: &Path, current: &str) -> Result<(), String> {
        let path = root.join(MARKER);
        let Ok(meta) = path.symlink_metadata() else {
            return Ok(());
        };
        if !meta.is_file() || meta.len() > 128 {
            return Err("安装状态异常，请检查助手数据目录".into());
        }
        let version = fs::read_to_string(&path).map_err(|_| "无法读取安装状态，请稍后重试")?;
        if version != current
            && meta
                .modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < GRACE)
        {
            return Err("助手正在安装更新。如安装已取消，请在三分钟后重试".into());
        }
        let _ = fs::remove_file(path);
        Ok(())
    }
}

fn install(app: AppHandle, offer: Update, bytes: Vec<u8>) -> Result<Value, String> {
    // Download and signature checks have finished. Wait for the last writer
    // (including publication), then reject further commands until restart.
    #[cfg(windows)]
    let marker;
    let state = app.state::<Shared>();
    {
        let mut backend = state.lock().map_err(|_| RECHECK)?;
        if backend.closing {
            return Err("助手正在退出".into());
        }
        #[cfg(windows)]
        {
            marker = handoff::begin(&crate::data_root()?, &offer.version)?;
        }
        backend.closing = true;
    }
    // install() verifies the same bytes again, including the signed version.
    if let Err(error) = offer.install(bytes) {
        #[cfg(windows)]
        let _ = std::fs::remove_file(marker);
        state.lock().map_err(|_| RECHECK)?.closing = false;
        return Err(update_error(error));
    }
    // Windows exits from the plugin on a successful NSIS launch. On macOS
    // LaunchServices can start the replacement before this process exits.
    #[cfg(target_os = "macos")]
    {
        let _ = fs2::FileExt::unlock(app.state::<std::fs::File>().inner());
        app.request_restart();
    }
    Ok(json!({}))
}

pub async fn request(window: &WebviewWindow, message: &Value) -> Result<Value, String> {
    validate_request(
        crate::windows::desktop_page(window.label()).unwrap_or_default(),
        message,
    )?;
    let app = window.app_handle();
    let state = app.state::<Pending>();
    let mut pending = state
        .try_lock()
        .map_err(|_| "已有更新操作进行中，请稍后重试")?;
    if message["action"] == "checkUpdate" {
        return check(app, &mut pending).await;
    }
    let offer = pending.as_ref().ok_or(RECHECK)?;
    if message.get("version").is_some_and(|v| v != &offer.version) {
        return Err(RECHECK.into());
    }
    if tauri::is_dev()
        || (cfg!(target_os = "macos") && !std::env::current_exe().is_ok_and(|p| app_bundle(&p)))
    {
        return Err("请先安装正式版助手，再从应用目录执行更新".into());
    }
    let bytes = offer
        .download(|_, _| {}, || {})
        .await
        .map_err(update_error)?;
    let offer = offer.clone();
    let handle = app.clone();
    let result = async_runtime::spawn_blocking(move || install(handle, offer, bytes))
        .await
        .map_err(|_| "安装中断，请重新启动助手")?;
    if result.is_ok() {
        *pending = None;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_stable_releases_from_the_expected_project() {
        let current = Version::parse("1.0.0").unwrap();
        for version in ["0.9.9", "1.0.0", "1.0.0+build", "2.0.0-beta.1"] {
            assert!(!newer(&current, &Version::parse(version).unwrap()));
        }
        assert!(newer(&current, &Version::parse("1.0.1").unwrap()));
        let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let plugin: tauri_plugin_updater::Config =
            serde_json::from_value(config["plugins"]["updater"].clone()).unwrap();
        assert!(plugin.require_signed_version && !plugin.allow_downgrades);
        assert_eq!(plugin.endpoints.len(), 1);
        assert_eq!(
            plugin.endpoints[0].as_str(),
            format!(
                "{}latest/download/latest.json",
                RELEASES.strip_suffix("download/").unwrap()
            )
        );
        for target in ["darwin-aarch64", "windows-x86_64"] {
            let asset = asset_url(target, "1.0.1").unwrap();
            assert!(redirect_allowed(&Url::parse(&asset).unwrap()));
            let manifest = json!({"version":"v1.0.1","platforms":{(target):{"url":asset,"signature":"fixture"}}});
            let release: tauri_plugin_updater::RemoteRelease =
                serde_json::from_value(manifest).unwrap();
            assert_eq!(release.download_url(target).unwrap().as_str(), asset);
            assert!(release.download_url("darwin-x86_64").is_err());
        }
        for url in [
            "https://example.org/update",
            "https://github.com/other/example/releases/download/v1.0.1/package",
            "http://release-assets.githubusercontent.com/example",
        ] {
            assert!(!redirect_allowed(&Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn windows_handoff_prevents_relaunch_of_old_version_until_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        handoff::begin(root, "1.2.0").unwrap();
        assert!(handoff::ensure_ready(root, "1.0.0").is_err());
        handoff::ensure_ready(root, "1.2.0").unwrap();
        let marker = handoff::begin(root, "1.3.0").unwrap();
        std::fs::File::options()
            .write(true)
            .open(marker)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
            .unwrap();
        handoff::ensure_ready(root, "1.2.0").unwrap();
    }

    #[test]
    fn settings_only_and_no_external_install_arguments() {
        for action in ["checkUpdate", "installUpdate"] {
            let request = json!({"action":action});
            assert!(crate::ipc::validate(&request).is_err());
            assert!(validate_request("quick", &request).is_err());
            assert!(validate_request("settings", &request).is_ok());
            assert!(validate_request(
                "settings",
                &json!({"action":action,"url":"https://example.org"})
            )
            .is_err());
        }
        assert!(!app_bundle(Path::new("/tmp/debug/helper")));
        assert!(!app_bundle(Path::new(
            "/Volumes/Example/Helper.app/Contents/MacOS/helper"
        )));
        assert!(app_bundle(Path::new(
            "/Applications/Helper.app/Contents/MacOS/helper"
        )));
    }
}
