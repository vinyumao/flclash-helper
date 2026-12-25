use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const ID: &str = env!("FH_EXTENSION_ID");
pub const VERSION: &str = env!("FH_EXTENSION_VERSION");
const HOST: &str = "io.github.flclash_helper";
const RECEIPT: &str = ".flclash-helper.json";
const IO_ERROR: &str = "无法准备扩展文件，请检查目录权限和磁盘空间后重试";
const CONFLICT: &str = "扩展目录含有额外或已修改的文件，请将该目录移走后重试";
const HOST_ERROR: &str = "无法注册本机通信组件，请检查当前用户的写入权限后重试";
const HOST_CONFLICT: &str = "已有同名本机通信配置，未覆盖，请检查后重试";

pub fn origin() -> String {
    format!("chrome-extension://{ID}/")
}

fn extension_id(key: &str) -> Option<String> {
    let bytes = STANDARD.decode(key).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(
        Sha256::digest(bytes)[..16]
            .iter()
            .flat_map(|&n| [n >> 4, n & 15])
            .map(|n| char::from(b'a' + n))
            .collect(),
    )
}

// Reject junctions as well as symlinks. NotFound is the only safe indication
// that a destination is free.
fn inspect(path: &Path) -> io::Result<Option<fs::Metadata>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if !meta.is_dir() && !meta.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(meta))
}

fn read_json(path: &Path) -> Option<Value> {
    let meta = inspect(path).ok()??;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    serde_json::from_reader(fs::File::open(path).ok()?).ok()
}

type Files = BTreeMap<PathBuf, String>;

fn inventory(base: &Path, rel: &Path, files: &mut Files) -> io::Result<()> {
    for entry in fs::read_dir(base.join(rel))? {
        let name = rel.join(entry?.file_name());
        let path = base.join(&name);
        let meta = inspect(&path)?.ok_or(io::ErrorKind::NotFound)?;
        if name == Path::new(RECEIPT) || (meta.is_file() && name == Path::new(".DS_Store")) {
            continue;
        }
        if meta.is_dir() {
            inventory(base, &name, files)?;
            files.insert(name, String::new());
        } else {
            let mut hash = Sha256::new();
            io::copy(&mut fs::File::open(path)?, &mut hash)?;
            files.insert(name, format!("{:x}", hash.finalize()));
        }
    }
    Ok(())
}

fn contents(dir: &Path) -> Result<Files, String> {
    if !inspect(dir)
        .map_err(|_| CONFLICT)?
        .is_some_and(|m| m.is_dir())
    {
        return Err(CONFLICT.into());
    }
    let mut files = Files::new();
    inventory(dir, Path::new(""), &mut files).map_err(|_| IO_ERROR)?;
    Ok(files)
}

fn installed(dir: &Path, id: &str) -> Result<Option<Files>, String> {
    if inspect(dir).map_err(|_| CONFLICT)?.is_none() {
        return Ok(None);
    }
    let manifest = read_json(&dir.join("manifest.json")).ok_or(CONFLICT)?;
    if manifest["key"].as_str().and_then(extension_id).as_deref() != Some(id) {
        return Err(CONFLICT.into());
    }
    let receipt = read_json(&dir.join(RECEIPT)).ok_or(CONFLICT)?;
    let files = contents(dir)?;
    if receipt != serde_json::to_value(&files).map_err(|_| CONFLICT)? {
        return Err(CONFLICT.into());
    }
    Ok(Some(files))
}

// A recent handshake does not imply the directory is still installed.
pub fn check(root: &Path) -> Result<(), String> {
    check_for(root, ID)
}

fn valid_bundle(dir: &Path, manifest: &Value, id: &str) -> bool {
    manifest["manifest_version"] == 3
        && manifest["version"] == VERSION
        && manifest["key"].as_str().and_then(extension_id).as_deref() == Some(id)
        && manifest["background"]["service_worker"] == "reload.js"
        && manifest["action"]["default_popup"] == "index.html"
        && ["reload.js", "index.html"].iter().all(|name| {
            matches!(inspect(&dir.join(name)), Ok(Some(file)) if file.is_file() && file.len() > 0)
        })
}

fn check_for(root: &Path, id: &str) -> Result<(), String> {
    let path = root.join("extension");
    let missing = "扩展目录或文件缺失，请重新准备扩展";
    if !inspect(&path)
        .map_err(|_| CONFLICT)?
        .is_some_and(|m| m.is_dir())
    {
        return Err(missing.into());
    }
    let manifest = read_json(&path.join("manifest.json")).ok_or(missing)?;
    if !valid_bundle(&path, &manifest, id) {
        return Err("本地扩展文件不匹配，请重新准备扩展".into());
    }
    Ok(())
}

// Call from the desktop's single writer. The receipt travels with the tree
// so a failed upgrade cannot mark an old directory as the new version.
pub fn prepare(root: &Path, bundled: &Path) -> Result<(), String> {
    prepare_for(root, bundled, ID)
}

fn prepare_for(root: &Path, bundled: &Path, id: &str) -> Result<(), String> {
    if !inspect(root)
        .map_err(|_| IO_ERROR)?
        .is_some_and(|m| m.is_dir())
    {
        return Err(IO_ERROR.into());
    }
    let dest = root.join("extension");
    let old = root.join(".extension-previous");
    let mut current = installed(&dest, id)?;
    if let Some(previous) = installed(&old, id)? {
        if current.is_none() {
            fs::rename(&old, &dest).map_err(|_| IO_ERROR)?;
            current = Some(previous);
        } else {
            fs::remove_dir_all(&old).map_err(|_| IO_ERROR)?;
        }
    }

    let source = contents(bundled).map_err(|_| "无法读取随包扩展，请重新安装助手")?;
    let manifest =
        read_json(&bundled.join("manifest.json")).ok_or("缺少有效的扩展清单，请重新安装助手")?;
    if !valid_bundle(bundled, &manifest, id) {
        return Err("扩展标识或版本与助手不符，请重新安装助手".into());
    }
    if current.as_ref() == Some(&source) {
        return Ok(());
    }

    let stage = tempfile::tempdir_in(root).map_err(|_| IO_ERROR)?;
    for (name, hash) in &source {
        let target = stage.path().join(name);
        if hash.is_empty() {
            fs::create_dir(target).map_err(|_| IO_ERROR)?;
        } else {
            fs::copy(bundled.join(name), target).map_err(|_| IO_ERROR)?;
        }
    }
    // Finder may create a view preferences file when the user opens the folder.
    if current.is_some() {
        let finder = dest.join(".DS_Store");
        if inspect(&finder)
            .map_err(|_| CONFLICT)?
            .is_some_and(|m| m.is_file())
        {
            fs::copy(finder, stage.path().join(".DS_Store")).map_err(|_| IO_ERROR)?;
        }
    }
    if contents(stage.path())? != source {
        return Err(IO_ERROR.into());
    }
    let receipt = serde_json::to_vec(&source).map_err(|_| IO_ERROR)?;
    fs::File::create_new(stage.path().join(RECEIPT))
        .and_then(|mut f| f.write_all(&receipt).and_then(|_| f.sync_all()))
        .map_err(|_| IO_ERROR)?;
    if current.is_some() {
        fs::rename(&dest, &old).map_err(|_| IO_ERROR)?;
    }
    if fs::rename(stage.path(), &dest).is_err() {
        if current.is_some() && fs::rename(&old, &dest).is_err() {
            return Err("扩展更新中断，旧目录已保留，请关闭占用文件的程序后重试".into());
        }
        return Err(IO_ERROR.into());
    }
    if current.is_some() {
        // Another application may have written into the old tree during staging.
        if installed(&old, id)? != current {
            return Err(CONFLICT.into());
        }
        fs::remove_dir_all(&old).map_err(|_| IO_ERROR)?;
    }
    Ok(())
}

fn host_manifest(exe: &Path) -> Result<Value, String> {
    if !exe.is_absolute() {
        return Err(HOST_ERROR.into());
    }
    Ok(json!({
        "name": HOST, "description": "FlClash Helper", "type": "stdio",
        "path": exe.to_str().ok_or(HOST_ERROR)?, "allowed_origins": [origin()]
    }))
}

fn write_host(dir: &Path, manifest: &Value) -> Result<(), String> {
    let path = dir.join(format!("{HOST}.json"));
    let exists = inspect(&path).map_err(|_| HOST_CONFLICT)?.is_some();
    if exists {
        let mut previous = read_json(&path).ok_or(HOST_CONFLICT)?;
        if previous == *manifest {
            return Ok(());
        }
        if !previous["path"]
            .as_str()
            .is_some_and(|s| Path::new(s).is_absolute())
        {
            return Err(HOST_CONFLICT.into());
        }
        previous["path"] = manifest["path"].clone();
        if previous != *manifest {
            return Err(HOST_CONFLICT.into());
        }
    }
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| HOST_ERROR)?;
    serde_json::to_writer(&mut file, manifest).map_err(|_| HOST_ERROR)?;
    file.as_file().sync_all().map_err(|_| HOST_ERROR)?;
    if exists {
        file.persist(path).map_err(|_| HOST_ERROR)?;
    } else {
        file.persist_noclobber(path).map_err(|_| HOST_ERROR)?;
    }
    Ok(())
}

// Never called on startup, handshake, or a request from the browser.
pub fn register(root: &Path, browser: &str) -> Result<(), String> {
    if !matches!(browser, "chrome" | "edge") {
        return Err("请选择 Chrome 或 Edge".into());
    }
    if installed(&root.join("extension"), ID)?.is_none() {
        return Err("未找到扩展文件夹，请重新准备扩展".into());
    }
    let manifest = host_manifest(&std::env::current_exe().map_err(|_| HOST_ERROR)?)?;
    register_user(root, browser, &manifest)
}

#[cfg(target_os = "macos")]
fn register_user(_: &Path, browser: &str, manifest: &Value) -> Result<(), String> {
    let mut dir = dirs::data_dir().ok_or(HOST_ERROR)?;
    let components: &[&str] = if browser == "chrome" {
        &["Google", "Chrome", "NativeMessagingHosts"]
    } else {
        &["Microsoft Edge", "NativeMessagingHosts"]
    };
    for component in components {
        dir.push(component);
        match inspect(&dir).map_err(|_| HOST_ERROR)? {
            Some(m) if m.is_dir() => {}
            None => fs::create_dir(&dir).map_err(|_| HOST_ERROR)?,
            _ => return Err(HOST_CONFLICT.into()),
        }
    }
    write_host(&dir, manifest)
}

#[cfg(windows)]
fn register_user(root: &Path, browser: &str, manifest: &Value) -> Result<(), String> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    let vendor = if browser == "chrome" {
        r"Google\Chrome"
    } else {
        r"Microsoft\Edge"
    };
    let key_path = format!(r"Software\{vendor}\NativeMessagingHosts\{HOST}");
    let path = root.join(format!("{HOST}.json"));
    let value = path.to_str().ok_or(HOST_ERROR)?;
    let user = RegKey::predef(HKEY_CURRENT_USER);
    match user.open_subkey(&key_path) {
        Ok(key) => match key.get_value::<String, _>("") {
            Ok(existing) if existing == value => return write_host(root, manifest),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(HOST_CONFLICT.into()),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(HOST_ERROR.into()),
    }
    write_host(root, manifest)?;
    let (key, _) = user.create_subkey(&key_path).map_err(|_| HOST_ERROR)?;
    key.set_value("", &value).map_err(|_| HOST_ERROR.into())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn register_user(_: &Path, _: &str, _: &Value) -> Result<(), String> {
    Err("当前平台暂不支持浏览器通信".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_and_recover_only_managed_files() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let source = root.join("bundled-extension");
        let dest = root.join("extension");
        let id = "lkhibglpipabmpokebebeanofnkocccd";
        fs::create_dir_all(source.join("assets")).unwrap();
        let manifest = json!({"manifest_version":3,"version":VERSION,"key":"YWJj",
            "background":{"service_worker":"reload.js"},"action":{"default_popup":"index.html"}});
        fs::write(source.join("manifest.json"), manifest.to_string()).unwrap();
        fs::write(source.join("index.html"), b"popup").unwrap();
        fs::write(source.join("reload.js"), b"worker").unwrap();
        fs::write(source.join("assets/page.js"), b"first").unwrap();
        assert!(prepare_for(root, &source, "wrong").is_err());
        prepare_for(root, &source, id).unwrap();
        check_for(root, id).unwrap();
        fs::rename(&dest, root.join(".extension-previous")).unwrap();
        assert!(check_for(root, id).is_err());
        prepare_for(root, &source, id).unwrap();
        assert_eq!(fs::read(dest.join("assets/page.js")).unwrap(), b"first");
        fs::write(source.join("assets/page.js"), b"second").unwrap();
        fs::remove_file(source.join("reload.js")).unwrap();
        assert!(prepare_for(root, &source, id).is_err());
        assert_eq!(fs::read(dest.join("assets/page.js")).unwrap(), b"first");
        check_for(root, id).unwrap();
        fs::write(source.join("reload.js"), b"worker").unwrap();
        fs::write(dest.join(".DS_Store"), b"preferences").unwrap();
        prepare_for(root, &source, id).unwrap();
        assert_eq!(fs::read(dest.join("assets/page.js")).unwrap(), b"second");
        assert_eq!(fs::read(dest.join(".DS_Store")).unwrap(), b"preferences");
        fs::write(dest.join("notes"), b"keep").unwrap();
        assert!(prepare_for(root, &source, id).is_err());
        assert_eq!(fs::read(dest.join("notes")).unwrap(), b"keep");
    }

    #[test]
    fn host_is_limited_to_one_origin_and_preserves_conflicts() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(format!("{HOST}.json"));
        let manifest = host_manifest(&root.path().join("test app")).unwrap();
        assert_eq!(
            manifest["allowed_origins"],
            json!([format!("chrome-extension://{ID}/")])
        );
        write_host(root.path(), &manifest).unwrap();
        assert_eq!(read_json(&path), Some(manifest.clone()));
        fs::write(&path, b"{}").unwrap();
        assert!(write_host(root.path(), &manifest).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        #[cfg(unix)]
        {
            fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(root.path().join("missing"), &path).unwrap();
            assert!(write_host(root.path(), &manifest).is_err());
        }
    }
}
