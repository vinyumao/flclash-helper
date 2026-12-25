//! One sendNativeMessage frame per host process. The browser never connects
//! directly to the resident process. The latter owns the only rule writer.
use crate::extension;
use fs2::FileExt;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const MAX_FRAME: usize = 16 * 1024;
const ENDPOINT: &str = "session.json";
const UNAVAILABLE: &str = "本机助手未响应，请启动桌面助手后重试";
const UNKNOWN_RESULT: &str = "未收到操作结果，请先核对规则，再决定是否重试";
const INVALID: &str = "无法识别扩展消息，请检查扩展并重新加载";
pub const PROTOCOL: u64 = 1;

fn read_frame(reader: &mut impl Read) -> io::Result<Value> {
    let mut length = [0; 4];
    reader.read_exact(&mut length)?;
    let n = u32::from_ne_bytes(length) as usize;
    if !(1..=MAX_FRAME).contains(&n) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; n];
    reader.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn write_frame(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    if bytes.len() > MAX_FRAME {
        return Err(io::ErrorKind::InvalidData.into());
    }
    writer.write_all(&(bytes.len() as u32).to_ne_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

pub fn validate(msg: &Value) -> Result<(), String> {
    // Before 0.1.3 the popup only sent its manifest version. Local desktop
    // forwarding (e.g. a second launch) has no browser or version fields.
    match (msg.get("protocol"), msg.get("version")) {
        (Some(protocol), Some(version)) if protocol.as_u64() == Some(PROTOCOL) => {
            let version = version.as_str().ok_or(INVALID)?;
            if !semver::Version::parse(version)
                .is_ok_and(|v| v.pre.is_empty() && v.build.is_empty())
            {
                return Err(INVALID.into());
            }
        }
        (None, Some(version)) if matches!(version.as_str(), Some("0.1.0" | "0.1.1" | "0.1.2")) => {}
        (None, None) if msg.get("browser").is_none() => {}
        _ => return Err("扩展通信协议不兼容，请更新助手并重新加载扩展".into()),
    }
    if msg
        .get("browser")
        .is_some_and(|b| b != "chrome" && b != "edge")
    {
        return Err(INVALID.into());
    }
    let keys: &[&str] = match msg["action"].as_str() {
        Some("status") => &[],
        Some("preview") => &["host", "exact"],
        Some("inspectHosts") => {
            let hosts = msg["hosts"].as_array().ok_or(INVALID)?;
            if msg.get("browser").is_none()
                || !(1..=128).contains(&hosts.len())
                || hosts.iter().any(|value| {
                    !value.as_str().is_some_and(|host| {
                        (1..=253).contains(&host.len())
                            && (host.parse::<std::net::Ipv6Addr>().is_ok()
                                || (host.contains('.')
                                    && host.bytes().all(|b| {
                                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')
                                    })))
                    })
                })
            {
                return Err(INVALID.into());
            }
            &["hosts"]
        }
        Some("set") => &["target", "kind", "policy"],
        Some("remove") => &["target", "kind"],
        Some("undo") => &["token"],
        Some("open") => &["view"],
        _ => return Err("请在桌面助手中完成此操作".into()),
    };
    let fields = msg.as_object().ok_or(INVALID)?;
    if fields.keys().any(|k| {
        !matches!(k.as_str(), "action" | "browser" | "version" | "protocol")
            && !keys.contains(&k.as_str())
    }) || ["host", "target"].iter().any(|k| {
        msg[k]
            .as_str()
            .is_some_and(|h| h.contains(['/', '?', '#', '@', '\\']))
    }) {
        return Err(INVALID.into());
    }
    Ok(())
}

pub fn native(origin: &str) {
    let result = (|| -> Result<Value, String> {
        if origin != extension::origin() {
            return Err("无法验证扩展来源".into());
        }
        let msg = read_frame(&mut io::stdin().lock()).map_err(|_| INVALID)?;
        validate(&msg)?;
        let root = crate::data_root()?;
        forward(&root, &msg, true)
    })();
    let reply = result.unwrap_or_else(|error| json!({ "error": error }));
    let _ = write_frame(&mut io::stdout().lock(), &reply);
}

pub fn instance(root: &Path) -> io::Result<Option<File>> {
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("instance.lock"))?;
    match FileExt::try_lock_exclusive(&lock) {
        Ok(()) => Ok(Some(lock)),
        Err(e)
            if e.kind() == io::ErrorKind::WouldBlock
                || e.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    secret: [u8; 16],
}

fn proof(key: &[u8], role: u8, challenges: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC key");
    mac.update(&[role]);
    mac.update(challenges);
    mac
}

// Both sides prove they have read the same per-launch secret. In particular,
// a stale session file and reused loopback port cannot receive a hostname.
fn authenticate(stream: &mut TcpStream, endpoint: &Endpoint, server: bool) -> io::Result<()> {
    let timeout = Some(Duration::from_secs(2));
    stream.set_read_timeout(timeout)?;
    stream.set_write_timeout(timeout)?;
    stream.set_nodelay(true)?;
    let nonce = Uuid::new_v4().into_bytes();
    let mut challenges = [0; 32];
    let (local, remote) = if server {
        (0..16, 16..32)
    } else {
        (16..32, 0..16)
    };
    challenges[local].copy_from_slice(&nonce);
    stream.write_all(&nonce)?;
    stream.read_exact(&mut challenges[remote])?;
    let role = u8::from(server);
    stream.write_all(
        &proof(&endpoint.secret, role, &challenges)
            .finalize()
            .into_bytes(),
    )?;
    let mut tag = [0; 32];
    stream.read_exact(&mut tag)?;
    proof(&endpoint.secret, 1 - role, &challenges)
        .verify_slice(&tag)
        .map_err(|_| io::ErrorKind::PermissionDenied.into())
}

pub fn listen(
    root: &Path,
    handle: impl Fn(Value) -> Value + Send + Sync + 'static,
) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let endpoint = Arc::new(Endpoint {
        port: listener.local_addr()?.port(),
        secret: Uuid::new_v4().into_bytes(),
    });
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(&mut file, endpoint.as_ref())?;
    file.persist(root.join(ENDPOINT))?;
    let handle = Arc::new(handle);
    let active = Arc::new(AtomicUsize::new(0));
    thread::Builder::new()
        .name("host-listener".into())
        .spawn(move || {
            for mut stream in listener.incoming().flatten() {
                if active.load(Ordering::Relaxed) >= 16 {
                    continue;
                }
                let endpoint = endpoint.clone();
                let handle = handle.clone();
                let count = active.clone();
                count.fetch_add(1, Ordering::Relaxed);
                if thread::Builder::new()
                    .spawn(move || {
                        let _ = serve(&mut stream, &endpoint, handle.as_ref());
                        count.fetch_sub(1, Ordering::Relaxed);
                    })
                    .is_err()
                {
                    active.fetch_sub(1, Ordering::Relaxed);
                }
            }
        })?;
    Ok(())
}

fn serve(
    stream: &mut TcpStream,
    endpoint: &Endpoint,
    handle: impl FnOnce(Value) -> Value,
) -> io::Result<()> {
    authenticate(stream, endpoint, true)?;
    let message = read_frame(stream)?;
    let response = match validate(&message) {
        Err(error) => json!({ "error": error }),
        Ok(()) => handle(message),
    };
    write_frame(stream, &response)
}

fn connect(root: &Path) -> io::Result<TcpStream> {
    let endpoint: Endpoint = serde_json::from_slice(&fs::read(root.join(ENDPOINT))?)?;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(300))?;
    authenticate(&mut stream, &endpoint, false)?;
    stream.set_read_timeout(Some(Duration::from_secs(45)))?;
    Ok(stream)
}

fn launch() -> io::Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--background")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Keep the resident process outside the browser's native-host job.
        command.creation_flags(0x01000000 | 0x08000000);
    }
    let mut child = command.spawn()?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn forward(root: &Path, msg: &Value, mut start: bool) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut stream = loop {
        if let Ok(stream) = connect(root) {
            break stream;
        }
        if Instant::now() >= deadline {
            return Err(UNAVAILABLE.into());
        }
        if start && instance(root).map_err(|_| UNAVAILABLE)?.is_some() {
            #[cfg(windows)]
            crate::updater::handoff::ensure_ready(root, env!("CARGO_PKG_VERSION"))?;
            launch().map_err(|_| UNAVAILABLE)?;
            start = false;
        }
        thread::sleep(Duration::from_millis(90));
    };
    // Retry only connection setup. A missing response after a write is
    // ambiguous, especially for undo, so never send that request again.
    write_frame(&mut stream, msg).map_err(|_| UNKNOWN_RESULT)?;
    read_frame(&mut stream).map_err(|_| UNKNOWN_RESULT.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Store;
    use std::sync::Mutex;

    #[test]
    fn native_messages_are_framed_and_restricted() {
        let mut frame = Vec::new();
        let message = json!({"action":"preview","host":"bücher.example","exact":false,"browser":"chrome","version":extension::VERSION,"protocol":PROTOCOL});
        write_frame(&mut frame, &message).unwrap();
        assert_eq!(
            u32::from_ne_bytes(frame[..4].try_into().unwrap()) as usize,
            frame.len() - 4
        );
        assert_eq!(read_frame(&mut frame.as_slice()).unwrap(), message);
        validate(&message).unwrap();
        for version in ["0.1.0", "0.1.1", "0.1.2"] {
            validate(&json!({"action":"status","version":version,"browser":"edge"})).unwrap();
        }
        validate(&json!({"action":"status","version":"1.4.2","protocol":PROTOCOL})).unwrap();
        assert!(read_frame(&mut &frame[..frame.len() - 1]).is_err());
        assert!(read_frame(&mut u32::MAX.to_ne_bytes().as_slice()).is_err());
        for msg in [
            json!({"action":"prepare","browser":"chrome"}),
            json!({"action":"list"}),
            json!({"action":"connect","profiles":[]}),
            json!({"action":"status","version":"0.0.0"}),
            json!({"action":"status","version":"0.1.2","protocol":2}),
            json!({"action":"set","version":"0.1.3","protocol":0}),
            json!({"action":"status","version":"0.1.3"}),
            json!({"action":"status","protocol":PROTOCOL}),
            json!({"action":"status","version":"invalid","protocol":PROTOCOL}),
            json!({"action":"status","browser":"chrome"}),
            json!({"action":"preview","host":"https://example.org","exact":true}),
            json!({"action":"status","extra":true}),
        ] {
            assert!(validate(&msg).is_err());
        }
    }

    #[test]
    fn authenticated_loopback_accepts_only_one_writer_and_serializes_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let _guard = instance(root).unwrap().unwrap();
        assert!(instance(root).unwrap().is_none());
        let db = root.join("test.sqlite3");
        let store = Mutex::new(Store::open(&db).unwrap());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = Endpoint {
            port: listener.local_addr().unwrap().port(),
            secret: Uuid::new_v4().into_bytes(),
        };
        let bad = Endpoint {
            secret: [0u8; 16],
            ..endpoint
        };
        fs::write(root.join(ENDPOINT), serde_json::to_vec(&endpoint).unwrap()).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                let (mut stream, _) = listener.accept().unwrap();
                assert!(serve(&mut stream, &endpoint, |_| panic!()).is_err());
                for _ in 0..4 {
                    let (stream, _) = listener.accept().unwrap();
                    scope.spawn(|| {
                        let mut socket = stream;
                        serve(&mut socket, &endpoint, |msg| {
                            let token = store.lock().unwrap().change(&msg).unwrap();
                            json!({"token":token})
                        })
                        .unwrap();
                    });
                }
            });
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            assert!(authenticate(&mut client, &bad, false).is_err());
            for i in 1..=4 {
                scope.spawn(move || {
                    let msg = json!({"action":"set","target":format!("192.0.2.{i}"),"kind":"ipv4","policy":"direct"});
                    let reply = forward(root,&msg,false).unwrap();
                    assert!(reply["token"].is_string());
                });
            }
        });
        drop(store);
        let store = Store::open(&db).unwrap();
        assert_eq!(store.count().unwrap(), 4);
        assert!(store.dirty().unwrap());
    }
}
