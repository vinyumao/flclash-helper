//! Matches FlClash 0.9.6/0.9.7 AppPath and SingleInstanceLock. Never launch,
//! signal or try to close the GUI. The database writer must own its lock.
use std::fs::{self, File, OpenOptions};
use std::path::{Component, Path, PathBuf};

const PATH_ERROR: &str = "无法安全读取 FlClash 目录，请检查安装位置、权限及符号链接。";
const LOCK_ERROR: &str = "无法确认 FlClash 的运行状态，请先正常启动再从菜单完全退出，然后重试。";
#[cfg(all(not(test), any(target_os = "macos", windows)))]
const VERSION_ERROR: &str = "无法确认 FlClash 版本，仅支持正式安装的 0.9.6 和 0.9.7。";

// Do not follow a directory symlink or a Windows junction, even in a parent.
fn check_path(path: &Path, directory: bool) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(PATH_ERROR.into());
    }
    let mut current = PathBuf::new();
    for part in path.components() {
        #[cfg(windows)]
        if let Component::Prefix(prefix) = part {
            if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) {
                return Err(PATH_ERROR.into());
            }
        }
        current.push(part);
        match part {
            Component::Prefix(_) | Component::RootDir => continue,
            Component::Normal(_) => {}
            _ => return Err(PATH_ERROR.into()),
        }
        let meta = fs::symlink_metadata(&current).map_err(|_| PATH_ERROR)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(PATH_ERROR.into());
            }
        }
        let valid = if directory || current != path {
            meta.is_dir()
        } else {
            meta.is_file()
        };
        if !valid {
            return Err(PATH_ERROR.into());
        }
    }
    Ok(())
}

// Never consult live installs, the registry or user directories in unit tests.
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(super) fn discover() -> Result<PathBuf, String> {
    Err("当前环境不支持自动检测 FlClash。".into())
}

#[cfg(all(not(test), target_os = "macos"))]
pub(super) fn discover() -> Result<PathBuf, String> {
    let candidates = [
        PathBuf::from("/Applications/FlClash.app"),
        dirs::home_dir()
            .ok_or(PATH_ERROR)?
            .join("Applications/FlClash.app"),
    ];
    let mut app = None;
    for candidate in candidates {
        match fs::symlink_metadata(&candidate) {
            Ok(_) if app.is_none() => app = Some(candidate),
            Ok(_) => return Err("发现多份 FlClash，请仅保留一个使用中的安装版本。".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(PATH_ERROR.into()),
        }
    }
    let app = app.ok_or("未找到 FlClash，请将应用安装到「应用程序」文件夹后重试。")?;
    let info = app.join("Contents/Info.plist");
    check_path(&info, false)?;
    check_path(&app.join("Contents/MacOS/FlClash"), false)?;
    let value = plist::Value::from_file(info).map_err(|_| VERSION_ERROR)?;
    let dict = value.as_dictionary().ok_or(VERSION_ERROR)?;
    let field = |key: &str| dict.get(key).and_then(plist::Value::as_string);
    if field("CFBundleIdentifier") != Some("com.follow.clash")
        || field("CFBundleExecutable") != Some("FlClash")
        || !matches!(field("CFBundleShortVersionString"), Some("0.9.6" | "0.9.7"))
    {
        return Err(VERSION_ERROR.into());
    }
    let home = dirs::data_dir().ok_or(PATH_ERROR)?.join("com.follow.clash");
    check_path(&home, true)?;
    Ok(home)
}

#[cfg(windows)]
fn install_error(kind: std::io::ErrorKind, home: &Path) -> &'static str {
    if kind != std::io::ErrorKind::NotFound {
        return "无法读取 FlClash 安装记录，请检查注册表访问权限后重试。";
    }
    // A held lock is evidence of a running client, never permission to use its data.
    if running(home) == Ok(true) {
        return "检测到 FlClash 正在运行，但没有安装记录，可能使用了便携版。助手暂不支持便携版，请改用官方安装版（setup.exe）。";
    }
    "未找到 FlClash 安装记录。请使用官方安装程序（setup.exe）安装后重试，暂不支持便携版。"
}

#[cfg(all(not(test), windows))]
pub(super) fn discover() -> Result<PathBuf, String> {
    use winreg::{
        enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY},
        RegKey,
    };
    // path_provider_windows uses RoamingAppData/CompanyName/ProductName
    // from windows/runner/Runner.rc. LocalAppData is the cache.
    let home = dirs::data_dir()
        .ok_or(PATH_ERROR)?
        .join(r"com.follow\clash");
    // Inno Setup's app_id from windows/packaging/exe/make_config.yaml.
    // Require a registered install. A portable copy has no authoritative path.
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\728B3532-C74B-4870-9068-BE70FE12A3E6_is1",
        KEY_READ | KEY_WOW64_64KEY,
    ).map_err(|err| install_error(err.kind(), &home))?;
    let dir: String = key.get_value("InstallLocation").map_err(|_| PATH_ERROR)?;
    let executable = PathBuf::from(dir).join("FlClash.exe");
    check_path(&executable, false)?;
    check_version(&executable)?;
    check_path(&home, true)?;
    Ok(home)
}

#[cfg(all(not(test), windows))]
fn check_version(path: &Path) -> Result<(), String> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: NUL-terminated path, no optional handle, buffer sized by the API.
    let size = unsafe { GetFileVersionInfoSizeW(name.as_ptr(), ptr::null_mut()) };
    if size == 0 || size > 1024 * 1024 {
        return Err(VERSION_ERROR.into());
    }
    let mut data = vec![0u32; (size as usize).div_ceil(4)];
    if unsafe { GetFileVersionInfoW(name.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return Err(VERSION_ERROR.into());
    }
    let field = |key: &str| -> Option<String> {
        // The English/1252 resource table is fixed by FlClash's Runner.rc.
        let query: Vec<u16> = format!(r"\StringFileInfo\040904e4\{key}")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut value = ptr::null_mut();
        let mut len = 0;
        // SAFETY: data remains alive and unmodified while reading the returned
        // pointer. Reject any invalid extent before creating a UTF-16 slice.
        let ok =
            unsafe { VerQueryValueW(data.as_ptr().cast(), query.as_ptr(), &mut value, &mut len) };
        let offset = (value as usize).checked_sub(data.as_ptr() as usize)?;
        if ok == 0
            || len == 0
            || len > 128
            || offset % 2 != 0
            || offset.checked_add(2 * len as usize)? > size as usize
        {
            return None;
        }
        let text = unsafe { std::slice::from_raw_parts(value.cast::<u16>(), len as usize) };
        let first_nul = text.iter().position(|c| *c == 0)?;
        if text[first_nul..].iter().any(|c| *c != 0) {
            return None;
        }
        String::from_utf16(&text[..first_nul]).ok()
    };
    let ver = field("ProductVersion").ok_or(VERSION_ERROR)?;
    let release = ver
        .split_once('+')
        .map_or(ver.as_str(), |(version, _)| version);
    if field("CompanyName").as_deref() != Some("com.follow")
        || field("ProductName").as_deref() != Some("clash")
        || field("OriginalFilename").as_deref() != Some("FlClash.exe")
        || !matches!(release, "0.9.6" | "0.9.7")
    {
        return Err(VERSION_ERROR.into());
    }
    Ok(())
}

fn lock_file(home: &Path, write: bool) -> Result<File, String> {
    let path = home.join("FlClash.lock");
    check_path(&path, false).map_err(|_| LOCK_ERROR)?;
    let mut opts = OpenOptions::new();
    opts.read(true).write(write);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    let file = opts.open(&path).map_err(|_| LOCK_ERROR)?;
    let meta = file.metadata().map_err(|_| LOCK_ERROR)?;
    if !meta.is_file() {
        return Err(LOCK_ERROR.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current = fs::symlink_metadata(&path).map_err(|_| LOCK_ERROR)?;
        if meta.nlink() != 1 || meta.dev() != current.dev() || meta.ino() != current.ino() {
            return Err(LOCK_ERROR.into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns this handle, and info is writable until return.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(LOCK_ERROR.into());
        }
    }
    Ok(file)
}

// Dart RandomAccessFile.lock is a POSIX record lock on macOS, not flock.
// Never open another handle while the transaction holds this process lock:
// closing any descriptor for this inode releases its POSIX locks.
#[cfg(unix)]
fn occupied(file: &File, acquire: bool) -> Result<bool, String> {
    use std::os::fd::AsRawFd;
    let op = if acquire { libc::F_TLOCK } else { libc::F_TEST };
    // SAFETY: fresh descriptor at offset zero. A length of zero covers EOF.
    if unsafe { libc::lockf(file.as_raw_fd(), op, 0) } == 0 {
        return Ok(false);
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::EACCES | libc::EAGAIN) => Ok(true),
        _ => Err(LOCK_ERROR.into()),
    }
}

#[cfg(windows)]
fn occupied(file: &File, _: bool) -> Result<bool, String> {
    // LockFileEx, nonblocking. Closing the status probe releases the lock.
    match fs2::FileExt::try_lock_exclusive(file) {
        Ok(()) => Ok(false),
        Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(true),
        Err(_) => Err(LOCK_ERROR.into()),
    }
}

pub(super) fn running(home: &Path) -> Result<bool, String> {
    occupied(&lock_file(home, false)?, false)
}

pub(super) fn offline(home: &Path) -> Result<File, String> {
    let file = lock_file(home, true)?;
    if occupied(&file, true)? {
        return Err(
            "请先从菜单栏或托盘完全退出 FlClash，再重试。仅关闭窗口可能仍会在后台运行。".into(),
        );
    }
    Ok(file)
}

#[cfg(all(test, windows))]
#[test]
fn missing_install_distinguishes_running_client_from_stale_lock() {
    use std::io::ErrorKind::{NotFound, PermissionDenied};

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let missing = install_error(NotFound, home);
    assert!(missing.starts_with("未找到"));
    fs::write(home.join("FlClash.lock"), "").unwrap();
    assert_eq!(install_error(NotFound, home), missing);
    let lock = offline(home).unwrap();
    assert!(install_error(NotFound, home).contains("可能使用了便携版"));
    assert!(install_error(PermissionDenied, home).contains("权限"));
    drop(lock);
    assert_eq!(install_error(NotFound, home), missing);
}
