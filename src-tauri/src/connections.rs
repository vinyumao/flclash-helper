//! The resident desktop process samples FlClash independently of popup lifetimes.
//! Only coarse route classes for requested hosts leave the desktop process.
use reqwest::{header::HeaderValue, redirect, Client};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Debug, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ControllerIssue {
    Disabled,
    Stopped,
    Unreadable,
    Unavailable,
}

#[derive(PartialEq, Eq)]
pub struct Controller {
    port: u16,
    auth: HeaderValue,
}

impl Controller {
    pub fn from_patch(patch: &Value) -> Result<Self, ControllerIssue> {
        use ControllerIssue::{Disabled, Unreadable};
        let address = match patch.get("external-controller") {
            None => return Err(Disabled),
            Some(value) => value.as_str().ok_or(Unreadable)?,
        };
        if address.is_empty() {
            return Err(Disabled);
        }
        let port = address
            .strip_prefix("127.0.0.1:")
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|n| *n != 0)
            .ok_or(Unreadable)?;
        let secret = patch["secret"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 512)
            .ok_or(Unreadable)?;
        let mut auth =
            HeaderValue::from_str(&format!("Bearer {secret}")).map_err(|_| Unreadable)?;
        auth.set_sensitive(true);
        Ok(Self { port, auth })
    }

    async fn read(&self, client: &Client, path: &str) -> Option<Value> {
        let request = client
            .get(format!("http://127.0.0.1:{}/{path}", self.port))
            .header("Authorization", self.auth.clone());
        let mut response = request.send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).ok()
    }

    pub async fn check(&self) -> Result<(), ControllerIssue> {
        let client = local_client().ok_or(ControllerIssue::Unavailable)?;
        self.read(&client, "connections")
            .await
            .filter(|v| v["connections"].is_array())
            .map(|_| ())
            .ok_or(ControllerIssue::Unavailable)
    }
}

fn local_client() -> Option<Client> {
    // Match the updater's rustls-no-provider build even before its first check.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    Client::builder()
        .no_proxy()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_millis(950))
        .build()
        .ok()
}

const RETENTION: Duration = Duration::from_secs(300);
const MAX_HOSTS: usize = 16384;
const LABELS: [&str; 4] = ["direct", "proxy", "reject", "unknown"];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Browser {
    Chrome,
    Edge,
    Unspecified,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Route {
    Direct,
    Proxy,
    Reject,
    Unknown,
}

fn builtin(name: &str) -> Option<Route> {
    match name {
        "DIRECT" => Some(Route::Direct),
        "REJECT" | "REJECT-DROP" => Some(Route::Reject),
        _ => None,
    }
}

fn classify(kind: &str) -> Route {
    match kind {
        "Direct" => Route::Direct,
        "Reject" | "RejectDrop" => Route::Reject,
        "Shadowsocks" | "ShadowsocksR" | "Socks5" | "Http" | "Vmess" | "Vless" | "Trojan"
        | "Snell" | "WireGuard" | "Hysteria" | "Hysteria2" | "Tuic" | "AnyTLS" | "Mieru"
        | "SSH" | "ShadowTLS" => Route::Proxy,
        _ => Route::Unknown,
    }
}

fn browser_host(meta: &Value) -> Option<(Browser, String)> {
    let process = ["process", "processPath"]
        .iter()
        .filter_map(|k| meta[k].as_str())
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .rsplit(['/', '\\'])
        .next()?
        .to_ascii_lowercase();
    let browser = match process.as_str() {
        "msedge.exe" | "msedge" | "microsoft edge" | "microsoft edge helper" => Browser::Edge,
        "chrome.exe" | "chrome" | "google chrome" | "google chrome helper" => Browser::Chrome,
        "" => Browser::Unspecified,
        _ => return None,
    };
    let host = meta["host"]
        .as_str()
        .filter(|host| !host.is_empty())
        .or_else(|| {
            meta["destinationIP"]
                .as_str()
                .filter(|ip| ip.parse::<std::net::IpAddr>().is_ok())
        })?;
    let host = host.trim_end_matches('.').trim_matches(['[', ']']);
    if host.is_empty()
        || host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
    {
        return None;
    }
    Some((browser, host.to_ascii_lowercase()))
}

struct Observation {
    browser: Browser,
    host: String,
    route: Route,
}

pub struct Sample {
    at: Instant,
    entries: Vec<Observation>,
}

// Keep the HTTP connection alive. Resolve named outbounds separately, without
// retaining the controller's full proxy definitions or connection objects.
#[derive(Default)]
struct Sampler {
    client: Option<Client>,
    types: HashMap<String, Route>,
    refreshed: Option<Instant>,
}

impl Sampler {
    async fn sample(&mut self, controller: &Controller) -> Result<Sample, ControllerIssue> {
        use ControllerIssue::Unavailable;
        if self.client.is_none() {
            self.client = local_client();
        }
        let client = self.client.as_ref().ok_or(Unavailable)?;
        let snapshot = controller
            .read(client, "connections")
            .await
            .ok_or(Unavailable)?;
        let at = Instant::now();
        let entries = snapshot["connections"].as_array().ok_or(Unavailable)?;
        let hosts: Vec<_> = entries
            .iter()
            .filter_map(|entry| {
                let (browser, host) = browser_host(&entry["metadata"])?;
                Some((browser, host, entry["chains"][0].as_str().unwrap_or("")))
            })
            .collect();
        let mut named = hosts
            .iter()
            .map(|(_, _, name)| *name)
            .filter(|name| !name.is_empty() && builtin(name).is_none())
            .peekable();
        let age = self.refreshed.map_or(Duration::MAX, |t| t.elapsed());
        if named.peek().is_some()
            && (age >= Duration::from_secs(30)
                || (age >= Duration::from_secs(3) && named.any(|n| !self.types.contains_key(n))))
        {
            self.types.clear();
            if let Some(data) = controller.read(client, "proxies").await {
                if let Some(proxies) = data["proxies"].as_object() {
                    for (name, proxy) in proxies {
                        if let Some(kind) = proxy["type"].as_str() {
                            self.types.insert(name.clone(), classify(kind));
                        }
                    }
                }
            }
            self.refreshed = Some(at);
        }
        let entries = hosts
            .into_iter()
            .map(|(browser, host, name)| Observation {
                browser,
                host,
                route: builtin(name)
                    .or_else(|| self.types.get(name).copied())
                    .unwrap_or(Route::Unknown),
            })
            .collect();
        Ok(Sample { at, entries })
    }
}

// The controller may rotate its secret while the helper is in the tray.
// Probe periodically, immediately dropping stale credentials on HTTP failure.
pub fn monitor(
    mut discover: impl FnMut() -> Option<Result<Controller, ControllerIssue>>,
    mut record: impl FnMut(Result<Sample, ControllerIssue>) -> bool,
) {
    let retry = Duration::from_secs(3);
    let mut sampler = Sampler::default();
    let mut controller = None;
    let mut checked = Instant::now();
    loop {
        let start = Instant::now();
        if controller.is_none() || checked.elapsed() >= retry {
            let Some(config) = discover() else { return };
            checked = start;
            match config {
                Ok(next) => {
                    if controller.as_ref() != Some(&next) {
                        sampler = Sampler::default();
                        controller = Some(next);
                    }
                }
                Err(issue) => {
                    controller = None;
                    sampler = Sampler::default();
                    if !record(Err(issue)) {
                        return;
                    }
                    std::thread::sleep(retry);
                    continue;
                }
            }
        }
        let Some(current) = controller.as_ref() else {
            continue;
        };
        let result = tauri::async_runtime::block_on(sampler.sample(current));
        let interval = if result.is_ok() {
            Duration::from_millis(500)
        } else {
            controller = None;
            sampler = Sampler::default();
            retry
        };
        if !record(result) {
            return;
        }
        std::thread::sleep(interval.saturating_sub(start.elapsed()));
    }
}

type LastSeen = [Option<Instant>; 4];

// One timestamp per route class, not a request log. A popup read cannot
// extend the retention period. Never persist or enumerate this map over IPC.
pub struct History {
    records: HashMap<(Browser, String), LastSeen>,
    issue: Option<ControllerIssue>,
}

impl Default for History {
    fn default() -> Self {
        Self {
            records: HashMap::new(),
            issue: Some(ControllerIssue::Unavailable),
        }
    }
}

impl History {
    pub fn record(&mut self, result: Result<Sample, ControllerIssue>, now: Instant) {
        self.records.retain(|_, times| {
            for time in times.iter_mut() {
                if time.is_some_and(|t| now.saturating_duration_since(t) >= RETENTION) {
                    *time = None;
                }
            }
            times.iter().any(Option::is_some)
        });
        let sample = match result {
            Ok(sample) => sample,
            Err(issue) => {
                self.issue = Some(issue);
                return;
            }
        };
        self.issue = None;
        if now.saturating_duration_since(sample.at) >= RETENTION {
            return;
        }
        for entry in sample.entries {
            self.records.entry((entry.browser, entry.host)).or_default()[entry.route as usize] =
                Some(sample.at);
        }
        if self.records.len() > MAX_HOSTS {
            let mut newest: Vec<_> = self.records.drain().collect();
            newest.select_nth_unstable_by_key(MAX_HOSTS, |(_, t)| {
                std::cmp::Reverse(t.iter().max().copied())
            });
            self.records.extend(newest.into_iter().take(MAX_HOSTS));
        }
    }

    pub fn populate(&self, msg: &Value, reply: &mut Value, now: Instant) {
        reply["connection"] = self
            .issue
            .as_ref()
            .map_or_else(|| json!("available"), |issue| json!(issue));
        let browser = if msg["browser"] == "edge" {
            Browser::Edge
        } else {
            Browser::Chrome
        };
        let Some(hosts) = msg["hosts"].as_array() else {
            return;
        };
        let legacy = matches!(msg["version"].as_str(), Some("0.1.5" | "0.1.6"));
        let mut rows = Vec::with_capacity(hosts.len());
        for host in hosts {
            let mut ages = json!({});
            let mut routes = Vec::new();
            let mut times: LastSeen = [None; 4];
            for source in [browser, Browser::Unspecified] {
                if let Some(seen) = self
                    .records
                    .get(&(source, host.as_str().unwrap_or_default().to_owned()))
                {
                    for (latest, time) in times.iter_mut().zip(seen) {
                        *latest = (*latest).max(*time);
                    }
                }
            }
            for (label, time) in LABELS.into_iter().zip(times) {
                let Some(time) = time else { continue };
                let age = now.saturating_duration_since(time);
                if age >= RETENTION {
                    continue;
                }
                if legacy {
                    if label != "unknown" {
                        routes.push(label);
                    }
                } else {
                    ages[label] = json!(age.as_millis() as u64);
                }
            }
            rows.push(if legacy { json!(routes) } else { ages });
        }
        reply[if legacy { "routes" } else { "recent" }] = Value::Array(rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn query(history: &History, now: Instant, browser: &str) -> Value {
        let mut reply = json!({});
        history.populate(&json!({"browser":browser,"version":"0.1.7","hosts":["example.org","empty.example.org"]}), &mut reply,now);
        reply
    }

    #[test]
    fn recent_routes_expire_independently_even_if_polled_or_disconnected() {
        let mut history = History::default();
        let start = Instant::now();
        let record = |offset, browser, route| Sample {
            at: start + Duration::from_secs(offset),
            entries: vec![Observation {
                browser,
                host: "example.org".into(),
                route,
            }],
        };
        let later = start + Duration::from_secs(40);
        history.record(Ok(record(0, Browser::Unspecified, Route::Proxy)), start);
        history.record(Ok(record(40, Browser::Chrome, Route::Direct)), later);
        history.record(Ok(record(40, Browser::Edge, Route::Unknown)), later);
        assert_eq!(
            query(&history, later, "chrome")["recent"],
            json!([{"proxy":40000,"direct":0},{}])
        );
        assert_eq!(
            query(&history, later, "edge")["recent"],
            json!([{"proxy":40000,"unknown":0},{}])
        );
        let expiry = start + RETENTION;
        assert_eq!(
            query(&history, expiry, "chrome")["recent"],
            json!([{"direct":260000},{}])
        );
        history.record(Err(ControllerIssue::Unavailable), expiry);
        assert_eq!(
            query(&history, expiry, "chrome"),
            json!({"connection":"unavailable","recent":[{"direct":260000},{}]})
        );
        history.record(Err(ControllerIssue::Stopped), later + RETENTION);
        assert!(history.records.is_empty());
    }

    #[test]
    fn filters_other_processes_and_preserves_unknown_outbounds() {
        assert!(browser_host(&json!({"process":"other.exe","host":"example.org"})).is_none());
        assert!(browser_host(&json!({"host":"example.org/path?query"})).is_none());
        assert!(
            matches!(browser_host(&json!({"host":"EXAMPLE.org.","processPath":r"C:\test\msedge.exe"})), Some((Browser::Edge,h)) if h == "example.org")
        );
        assert!(
            matches!(browser_host(&json!({"host":"","destinationIP":"192.0.2.8"})), Some((Browser::Unspecified,h)) if h == "192.0.2.8")
        );
        assert!(classify("Selector") == Route::Unknown);
        assert!(classify("Trojan") == Route::Proxy);
    }

    #[test]
    fn largest_history_reply_fits_native_frame() {
        let now = Instant::now();
        let hosts: Vec<_> = (0..128).map(|n| format!("{n}.example.org")).collect();
        let mut history = History::default();
        for host in &hosts {
            history
                .records
                .insert((Browser::Chrome, host.clone()), [Some(now); 4]);
        }
        let mut reply = json!({"rules":vec![json!({"policy":"reject","inherited":false});128]});
        history.populate(
            &json!({"browser":"chrome","hosts":hosts}),
            &mut reply,
            now + Duration::from_secs(299),
        );
        assert!(serde_json::to_vec(&reply).unwrap().len() < 16 * 1024);
        assert_eq!(reply["recent"][127]["unknown"], 299000);
    }

    #[test]
    fn rejects_nonlocal_or_malformed_preferences() {
        for address in [
            "127.0.0.1:0",
            "127.0.0.1:65536",
            "example.org:9090",
            "0.0.0.0:9090",
            "127.0.0.1:9090/other",
            "127.0.0.1:9090@example.org",
        ] {
            assert!(matches!(
                Controller::from_patch(&json!({"external-controller":address,"secret":"sample"})),
                Err(ControllerIssue::Unreadable)
            ));
        }
        for secret in [json!(""), json!("  "), json!("x\r\ny"), json!(null)] {
            assert!(Controller::from_patch(
                &json!({"external-controller":"127.0.0.1:9090","secret":secret})
            )
            .is_err());
        }
    }

    #[test]
    fn background_monitor_retains_closed_connections_without_forwarding_metadata() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let config = json!({"external-controller":format!("127.0.0.1:{port}"),"secret":"sample"});
        let server = std::thread::spawn(move || {
            for (path, response) in [
                (
                    "connections",
                    json!({"connections":[
                        {"metadata":{"host":"example.org","process":"chrome.exe"},"chains":["DIRECT","private"]},
                        {"metadata":{"host":"example.org","process":"msedge.exe"},"chains":["private-node","private"]},
                        {"metadata":{"host":"other.example.org"},"chains":["DIRECT"]},
                    ]}),
                ),
                (
                    "proxies",
                    json!({"proxies":{"private-node":{"type":"Trojan"}}}),
                ),
                ("connections", json!({"connections":[]})),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = vec![];
                while !bytes.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    stream.read_exact(&mut b).unwrap();
                    bytes.push(b[0]);
                }
                let request = String::from_utf8(bytes).unwrap().to_lowercase();
                assert!(
                    request.starts_with(&format!("get /{path} "))
                        && request.contains("authorization: bearer sample")
                );
                assert!(!request.contains("example.org"));
                let body = response.to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let mut history = History::default();
        let mut samples = Vec::new();
        monitor(
            || Some(Controller::from_patch(&config)),
            |result| {
                let sample = result.unwrap();
                samples.push(sample.at);
                if samples.len() == 2 {
                    assert!(sample.entries.is_empty());
                }
                history.record(Ok(sample), Instant::now());
                samples.len() < 2
            },
        );
        server.join().unwrap();
        // No popup existed when the connection was active. After the next
        // empty snapshot, a fresh popup still gets the original observation.
        let later = samples[0] + Duration::from_secs(3);
        assert_eq!(
            query(&history, later, "edge"),
            json!({"connection":"available","recent":[{"proxy":3000},{}]})
        );
        assert_eq!(
            query(&history, later, "chrome"),
            json!({"connection":"available","recent":[{"direct":3000},{}]})
        );
        let mut old = json!({});
        history.populate(
            &json!({"version":"0.1.6","hosts":["example.org"],"browser":"chrome"}),
            &mut old,
            later,
        );
        assert_eq!(old, json!({"connection":"available","routes":[["direct"]]}));
    }
}
