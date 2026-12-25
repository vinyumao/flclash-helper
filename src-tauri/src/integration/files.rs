use super::{Result, PROVIDERS};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(super) const IO: &str = "无法安全读写文件，请检查目录、权限和磁盘空间后重试。";
pub(super) const CONFLICT: &str = "助手文件与记录不符，请先备份并检查外部改动，未覆盖冲突文件。";
const UNSAFE: &str = "检测到链接或异常文件，请恢复普通本地文件和目录后重试。";
const LIMIT: u64 = 32 * 1024 * 1024;

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

// Paths below these roots are exclusively static names, decimal IDs and provider hashes.
pub(super) fn directory(path: &Path, create: bool) -> Result<()> {
    if !path.is_absolute() {
        return Err(UNSAFE.into());
    }
    let parents: Vec<_> = path.ancestors().collect();
    for dir in parents.into_iter().rev() {
        let meta = match fs::symlink_metadata(dir) {
            Ok(m) => m,
            Err(e) if create && e.kind() == ErrorKind::NotFound => {
                fs::create_dir(dir).map_err(|_| IO)?;
                fs::symlink_metadata(dir).map_err(|_| IO)?
            }
            Err(e) if !create && e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(IO.into()),
        };
        if linked(&meta) || !meta.is_dir() {
            return Err(UNSAFE.into());
        }
    }
    Ok(())
}

pub(super) fn exists(path: &Path) -> Result<bool> {
    directory(path.parent().ok_or(UNSAFE)?, false)?;
    match fs::symlink_metadata(path) {
        Ok(m) => {
            if linked(&m) || !m.is_file() {
                return Err(UNSAFE.into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if m.nlink() != 1 {
                    return Err(UNSAFE.into());
                }
            }
            #[cfg(windows)]
            {
                use std::os::windows::io::AsRawHandle;
                use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
                let file = File::open(path).map_err(|_| IO)?;
                let mut info = std::mem::MaybeUninit::uninit();
                // SAFETY: the file handle stays open until the API initializes the output.
                if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) }
                    == 0
                    || unsafe { info.assume_init() }.nNumberOfLinks != 1
                {
                    return Err(UNSAFE.into());
                }
            }
            Ok(true)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(IO.into()),
    }
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    if !exists(path)? {
        return Err("缺少配置文件，请刷新订阅或检查接入状态。".into());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|_| IO)?;
    if bytes.len() as u64 > LIMIT {
        return Err("配置文件过大，请精简后重试。".into());
    }
    Ok(bytes)
}

pub(super) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn digest(path: &Path) -> Result<Option<String>> {
    exists(path)?
        .then(|| read(path).map(|v| hash(&v)))
        .transpose()
}

pub(super) fn sync_parent(path: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(path.parent().ok_or(IO)?)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| IO)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) fn replace(path: &Path, expected: Option<&str>, bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 > LIMIT {
        return Err(IO.into());
    }
    let parent = path.parent().ok_or(IO)?;
    directory(parent, true)?;
    let mut tmp = NamedTempFile::new_in(parent).map_err(|_| IO)?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| IO)?;
    if digest(path)?.as_deref() != expected {
        return Err(CONFLICT.into());
    }
    if expected.is_some() {
        tmp.persist(path).map_err(|_| IO)?;
    } else {
        tmp.persist_noclobber(path).map_err(|_| IO)?;
    }
    sync_parent(path)
}

pub(super) fn remove(path: &Path, expected: &str) -> Result<()> {
    if let Some(actual) = digest(path)? {
        if actual != expected {
            return Err(CONFLICT.into());
        }
        fs::remove_file(path).map_err(|_| IO)?;
        sync_parent(path)?;
    }
    Ok(())
}

pub(super) fn script(home: &Path, sid: i64) -> PathBuf {
    home.join("scripts").join(format!("{sid}.js"))
}

pub(super) fn provider(home: &Path, id: i64, index: usize) -> PathBuf {
    // FlClash's file-provider cache key (compatibility only).
    let key = md5::compute(format!("rule-providers/{}", PROVIDERS[index]));
    home.join("profiles/providers")
        .join(id.to_string())
        .join("rules")
        .join(format!("{key:x}"))
}

pub(super) fn source(home: &Path, id: i64) -> PathBuf {
    home.join("profiles").join(format!("{id}.yaml"))
}

// No temporary file or writable DB handle before consent and normal shutdown.
pub(super) fn writable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| IO)?;
        // SAFETY: name is a NUL-terminated path valid throughout the call.
        if unsafe { libc::access(name.as_ptr(), libc::W_OK) } != 0 {
            return Err(IO.into());
        }
    }
    #[cfg(not(unix))]
    if fs::metadata(path).map_err(|_| IO)?.permissions().readonly() {
        return Err(IO.into());
    }
    Ok(())
}
