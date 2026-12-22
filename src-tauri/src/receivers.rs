// SPDX-License-Identifier: GPL-3.0-or-later
//! The receivers the app knows: address, name, login and trusted
//! certificate, kept in `receivers.json` in the app's configuration folder
//! (readable by the user only: a login is a session's cookie, as a browser
//! keeps it; passwords aren't kept).
//!
//! A receiver is found at the address as typed: with a scheme, that; bare
//! ("rx.example.org", "192.0.2.5:8073"), the usual places, asked at the
//! same time, HTTPS with a good certificate first. A certificate nobody
//! vouches for (a unit makes its own on first start) needs the user's
//! word: its SHA-256 is kept, and only that certificate is taken from then
//! on, as a browser's exception.

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Manager, State, Url};

/// How long finding a receiver, or its answer for the list, may take.
const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
/// ... an answer for a program (mcp.rs) ...
const ASK_TIMEOUT: Duration = Duration::from_secs(20);
/// ... and a page's request (an update check asks GitHub meanwhile).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// The largest answer to a probe that is read.
const PROBE_MAX: usize = 256 << 10;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Receiver {
    pub id: u32,
    /// Ends with "/": what the page's relative addresses are added to.
    pub url: Url,
    pub name: String,
    /// The login's cookies, by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cookies: BTreeMap<String, String>,
    /// SHA-256 (hex) of the certificate the user trusts though nobody
    /// vouches for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cert: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    /// The next receiver's id (ids aren't used again).
    next: u32,
    receivers: Vec<Receiver>,
}

struct Inner {
    path: PathBuf,
    file: Mutex<File>,
    clients: Mutex<HashMap<u32, reqwest::Client>>,
}

/// The known receivers (the app's managed state).
#[derive(Clone)]
pub struct Receivers(Arc<Inner>);

/// What the start page shows of a receiver.
#[derive(Serialize)]
pub struct Listed {
    id: u32,
    url: String,
    name: String,
    /// It has a login kept.
    login: bool,
}

/// A receiver's answer for the list.
#[derive(Serialize)]
pub struct Answer {
    version: String,
    /// Sessions now, when it tells.
    sessions: Option<u64>,
}

/// Why a receiver couldn't be reached or added.
#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Fault {
    /// Not an address.
    Address,
    /// Its certificate is vouched for by nobody, or isn't the trusted one.
    Cert {
        sha256: String,
        url: String,
        changed: bool,
    },
    /// Something answers, but not a web888 receiver.
    Other,
    Unreachable {
        why: String,
    },
}

impl Receivers {
    pub fn load(path: PathBuf) -> Self {
        let file = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                // not overwritten by the next change: the user may want it
                eprintln!("{}: {e}; kept as .bad", path.display());
                let _ = std::fs::rename(&path, path.with_extension("json.bad"));
                File::default()
            }),
            Err(_) => File::default(),
        };
        Self(Arc::new(Inner {
            path,
            file: Mutex::new(file),
            clients: Mutex::default(),
        }))
    }

    pub fn get(&self, id: u32) -> Option<Receiver> {
        let f = self.0.file.lock().unwrap();
        f.receivers.iter().find(|r| r.id == id).cloned()
    }

    /// The one whose WebSocket this is.
    pub fn at(&self, ws: &str) -> Option<Receiver> {
        self.all().into_iter().find(|r| r.ws() == ws)
    }

    /// A receiver's answer to a GET of its API, with the app's login.
    pub async fn ask(
        &self,
        r: &Receiver,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<serde_json::Value, String> {
        let mut u = r.url.join(path).map_err(|e| e.to_string())?;
        if !query.is_empty() {
            u.query_pairs_mut().extend_pairs(query);
        }
        let mut req = self.client(r).get(u).timeout(ASK_TIMEOUT);
        if let Some(c) = r.cookie() {
            req = req.header("cookie", c);
        }
        let a = req.send().await.map_err(|e| causes(&e))?;
        let status = a.status();
        if status.as_u16() == 401 {
            return Err("the receiver asks for a password: log in in the app's window".into());
        }
        let b = a.bytes().await.map_err(|e| causes(&e))?;
        if !status.is_success() {
            return Err(format!("the receiver answered {status}"));
        }
        serde_json::from_slice(&b).map_err(|_| "not an answer of a receiver".into())
    }

    /// The list for the TDoA page (`receivers.json`, doc/m9-tdoa.md §2.4),
    /// each with the position it tells, if any.
    pub async fn for_tdoa(&self) -> serde_json::Value {
        let ask = self.all().into_iter().map(|r| async move {
            let info = match r.url.join("api/info") {
                Ok(u) => json(&client(&tls(r.cert.as_deref()).0, PROBE_TIMEOUT), u)
                    .await
                    .ok()
                    .flatten(),
                Err(_) => None,
            };
            let pos = info.and_then(|i| i["locator"].as_str().map(str::to_string));
            serde_json::json!({
                "name": r.name,
                "url": r.url.as_str().trim_end_matches('/'),
                "pos": pos.unwrap_or_default(),
            })
        });
        let all = futures_util::future::join_all(ask).await;
        serde_json::json!({ "receivers": all })
    }

    /// The list as the file has it now: the app with windows may have
    /// changed it (the background mode).
    pub fn again(&self) {
        let new = (std::fs::read(&self.0.path).ok()).and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(f) = new {
            *self.0.file.lock().unwrap() = f;
        }
    }

    pub fn all(&self) -> Vec<Receiver> {
        self.0.file.lock().unwrap().receivers.clone()
    }

    /// Changes the list and writes it.
    fn change<T>(&self, f: impl FnOnce(&mut File) -> T) -> T {
        let mut file = self.0.file.lock().unwrap();
        let r = f(&mut file);
        if let Err(e) = write_private(
            &self.0.path,
            &serde_json::to_vec_pretty(&*file).unwrap_or_default(),
        ) {
            eprintln!("{}: {e}", self.0.path.display());
        }
        r
    }

    /// A new receiver, or the one already there at this address.
    fn add(&self, url: Url, cert: Option<String>) -> u32 {
        let id = self.change(|f| {
            if let Some(r) = f.receivers.iter_mut().find(|r| r.url == url) {
                r.cert = cert;
                return r.id;
            }
            f.next += 1;
            f.receivers.push(Receiver {
                id: f.next,
                name: short_name(&url),
                url,
                cookies: BTreeMap::new(),
                cert,
            });
            f.next
        });
        self.0.clients.lock().unwrap().remove(&id); // another certificate
        id
    }

    /// The HTTP client for a receiver (its connections are kept).
    pub fn client(&self, r: &Receiver) -> reqwest::Client {
        let mut c = self.0.clients.lock().unwrap();
        c.entry(r.id)
            .or_insert_with(|| client(&tls(r.cert.as_deref()).0, REQUEST_TIMEOUT))
            .clone()
    }

    /// Takes an answer's cookies (`Set-Cookie` values) for a receiver.
    pub fn cookies(&self, id: u32, set: &[String]) {
        let Some(r) = self.get(id) else { return };
        let mut now = r.cookies.clone();
        for s in set {
            take_cookie(&mut now, s);
        }
        if now != r.cookies {
            self.change(|f| {
                if let Some(r) = f.receivers.iter_mut().find(|r| r.id == id) {
                    r.cookies = now;
                }
            });
        }
    }
}

impl Receiver {
    /// The `Cookie` header's value, if there is a login.
    pub fn cookie(&self) -> Option<String> {
        let c: Vec<String> = self
            .cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        (!c.is_empty()).then(|| c.join("; "))
    }

    /// Its WebSocket's address.
    pub fn ws(&self) -> String {
        // http -> ws, https -> wss
        format!("ws{}ws", &self.url.as_str()["http".len()..])
    }
}

/// One `Set-Cookie` value into the cookies: kept, or removed when expired.
fn take_cookie(jar: &mut BTreeMap<String, String>, set: &str) {
    let mut parts = set.split(';').map(str::trim);
    let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else {
        return;
    };
    let gone = parts.any(|a| {
        a.split_once('=').is_some_and(|(k, v)| {
            k.eq_ignore_ascii_case("max-age") && v.trim().parse::<i64>().is_ok_and(|n| n <= 0)
        })
    });
    if gone || value.is_empty() {
        jar.remove(name);
    } else {
        jar.insert(name.to_string(), value.to_string());
    }
}

/// Writes a file only the user can read, whole or not at all.
pub fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("json.new");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// The name a new receiver gets: its host, and the port and path if they
/// say something.
fn short_name(u: &Url) -> String {
    let host = u.host_str().unwrap_or_default();
    let port = match u.port() {
        Some(p) if p != 8073 => format!(":{p}"),
        _ => String::new(),
    };
    format!("{host}{port}{}", u.path().trim_end_matches('/'))
}

/// Where a typed address may mean, best first. A page's address works too:
/// its query and fragment are left out, and a file's name at the end.
pub fn places(typed: &str) -> Vec<Url> {
    let typed = typed.trim();
    let clean = |s: &str| -> Option<Url> {
        let mut u = Url::parse(s).ok()?;
        if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(str::is_empty) {
            return None;
        }
        u.set_query(None);
        u.set_fragment(None);
        // the login goes to the page's own form
        let _ = u.set_username("");
        let _ = u.set_password(None);
        let dir = u.path().rfind('/').map_or("/", |i| &u.path()[..=i]);
        let dir = dir.to_string();
        // "/rx" is a folder without its slash; "/index.html" a file
        let last = &u.path()[dir.len()..];
        let path = if last.is_empty() || last.contains('.') {
            dir
        } else {
            format!("{}/", u.path())
        };
        u.set_path(&path);
        Some(u)
    };
    if typed.contains("://") {
        return clean(typed).into_iter().collect();
    }
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return Vec::new();
    }
    let Some(https) = clean(&format!("https://{typed}")) else {
        return Vec::new();
    };
    let http = clean(&format!("http://{typed}"));
    // a port typed, also the scheme's own ("rx:443", which Url drops)
    let host_part = typed.split('/').next().unwrap_or(typed);
    let after = host_part.rsplit_once(']').map_or(host_part, |(_, a)| a);
    if after.contains(':') {
        return std::iter::once(https).chain(http).collect();
    }
    let at = |u: &Url| {
        let mut u = u.clone();
        let _ = u.set_port(Some(8073));
        u
    };
    let mut v = vec![https.clone(), at(&https)];
    if let Some(h) = http {
        v.extend([at(&h), h]);
    }
    v
}

/// What the TLS check saw, for the question to the user.
type Seen = Arc<Mutex<Option<String>>>;

/// The certificate check: the usual one, or the one certificate the user
/// trusts.
#[derive(Debug)]
struct Verifier {
    usual: Arc<WebPkiServerVerifier>,
    trusted: Option<String>,
    /// The certificate refused last.
    seen: Seen,
}

fn sha256(d: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, d)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let sha = sha256(cert);
        if self.trusted.as_ref() == Some(&sha) {
            // the handshake's signature is still checked below: the other
            // end has this certificate's key
            return Ok(ServerCertVerified::assertion());
        }
        self.usual
            .verify_server_cert(cert, chain, name, ocsp, now)
            .inspect_err(|_| *self.seen.lock().unwrap() = Some(sha))
    }

    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls12_signature(m, c, d)
    }

    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls13_signature(m, c, d)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.usual.supported_verify_schemes()
    }
}

/// TLS for a receiver, trusting this certificate too.
pub fn tls(trusted: Option<&str>) -> (ClientConfig, Seen) {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    #[allow(deprecated)] // ring: see lib.rs
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let usual = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .expect("the built-in roots");
    let seen = Seen::default();
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring has the default protocols")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Verifier {
            usual,
            trusted: trusted.map(str::to_string),
            seen: seen.clone(),
        }))
        .with_no_client_auth();
    (config, seen)
}

fn client(tls: &ClientConfig, timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls.clone())
        .http1_only()
        // a redirect would take the login elsewhere
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .user_agent(concat!("web888-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("the HTTP client")
}

/// An error with what caused it: reqwest's own text leaves that out.
pub fn causes(e: &dyn std::error::Error) -> String {
    let mut last = e;
    while let Some(s) = last.source() {
        last = s;
    }
    last.to_string()
}

async fn json(c: &reqwest::Client, url: Url) -> Result<Option<serde_json::Value>, reqwest::Error> {
    let mut r = c.get(url).send().await?;
    if !r.status().is_success() {
        return Ok(None);
    }
    let mut b = Vec::new();
    while let Some(d) = r.chunk().await? {
        b.extend_from_slice(&d);
        if b.len() > PROBE_MAX {
            return Ok(None);
        }
    }
    Ok(serde_json::from_slice(&b).ok())
}

/// Is there a receiver at this address? Its version.
async fn probe(url: &Url, trusted: Option<&str>) -> Result<String, Fault> {
    let (tls, seen) = tls(trusted);
    let c = client(&tls, PROBE_TIMEOUT);
    let at = url.join("api/version").map_err(|_| Fault::Address)?;
    match json(&c, at).await {
        Ok(Some(v)) if v["server"] == "web888d" => {
            Ok(v["version"].as_str().unwrap_or_default().to_string())
        }
        Ok(_) => Err(Fault::Other),
        Err(e) => Err(match seen.lock().unwrap().take() {
            Some(sha256) => Fault::Cert {
                sha256,
                url: url.to_string(),
                changed: trusted.is_some(),
            },
            None => Fault::Unreachable { why: causes(&e) },
        }),
    }
}

/// The receiver a typed address means: its address.
async fn find(typed: &str, trust: Option<&str>) -> Result<Url, Fault> {
    let places = places(typed);
    if places.is_empty() {
        return Err(Fault::Address);
    }
    let asked = places.iter().map(|u| probe(u, trust));
    let mut best = None;
    for (u, r) in places
        .iter()
        .zip(futures_util::future::join_all(asked).await)
    {
        match r {
            Ok(_) => return Ok(u.clone()),
            Err(f) => {
                // the most telling: a certificate, something else there,
                // then the last place's (the plainest) error
                let rank = |f: &Fault| match f {
                    Fault::Cert { .. } => 3,
                    Fault::Other => 2,
                    _ => 1,
                };
                if best.as_ref().is_none_or(|b| rank(&f) > rank(b)) {
                    best = Some(f);
                }
            }
        }
    }
    Err(best.unwrap_or(Fault::Address))
}

#[tauri::command]
pub fn rx_list(rx: State<'_, Receivers>) -> Vec<Listed> {
    rx.all()
        .into_iter()
        .map(|r| Listed {
            id: r.id,
            url: r.url.to_string(),
            name: r.name,
            login: !r.cookies.is_empty(),
        })
        .collect()
}

/// Finds the receiver and adds it; `trust`: the certificate (SHA-256) the
/// user said yes to.
#[tauri::command]
pub async fn rx_add(
    address: String,
    trust: Option<String>,
    rx: State<'_, Receivers>,
) -> Result<u32, Fault> {
    let known = |u: &Url| rx.all().into_iter().find(|r| r.url == *u);
    // one there already (an address pasted to open it): with what it has
    if trust.is_none()
        && let [one] = &places(&address)[..]
        && let Some(r) = known(one)
    {
        return Ok(r.id);
    }
    let url = find(&address, trust.as_deref()).await?;
    let cert = trust.or_else(|| known(&url).and_then(|r| r.cert));
    Ok(rx.add(url, cert))
}

#[tauri::command]
pub fn rx_rename(id: u32, name: String, rx: State<'_, Receivers>) {
    let name = name.trim();
    rx.change(|f| {
        if let Some(r) = f.receivers.iter_mut().find(|r| r.id == id) {
            r.name = if name.is_empty() {
                short_name(&r.url)
            } else {
                name.to_string()
            };
        }
    });
}

/// Forgets a receiver, its login too; its windows close.
#[tauri::command]
pub fn rx_remove(id: u32, app: AppHandle, rx: State<'_, Receivers>) {
    for (label, w) in app.webview_windows() {
        if crate::windows::receiver_of(&label) == Some(id) {
            let _ = w.close();
        }
    }
    app.state::<crate::bg::Sessions>().receiver_gone(id);
    rx.change(|f| f.receivers.retain(|r| r.id != id));
    rx.0.clients.lock().unwrap().remove(&id);
}

/// How a receiver is now, for the list.
#[tauri::command]
pub async fn rx_status(id: u32, rx: State<'_, Receivers>) -> Result<Answer, Fault> {
    let r = rx.get(id).ok_or(Fault::Address)?;
    let version = probe(&r.url, r.cert.as_deref()).await?;
    let c = client(&tls(r.cert.as_deref()).0, PROBE_TIMEOUT);
    let status = match r.url.join("api/status") {
        Ok(u) => json(&c, u).await.ok().flatten(),
        Err(_) => None,
    };
    Ok(Answer {
        version,
        sessions: status.and_then(|s| s["sessions"].as_u64()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Vec<String> {
        places(s).iter().map(Url::to_string).collect()
    }

    #[test]
    fn typed_addresses() {
        assert_eq!(p("https://rx.example.org"), ["https://rx.example.org/"]);
        // a page's address, with its frequency
        assert_eq!(
            p("http://192.0.2.5:8073/index.html?x=1#f=7074&m=usb"),
            ["http://192.0.2.5:8073/"]
        );
        assert_eq!(
            p("https://example.org/rx"),
            ["https://example.org/rx/"],
            "a folder behind a proxy"
        );
        assert_eq!(
            p(" 192.0.2.5:8073 "),
            ["https://192.0.2.5:8073/", "http://192.0.2.5:8073/"]
        );
        assert_eq!(
            p("[2001:db8::1]"),
            [
                "https://[2001:db8::1]/",
                "https://[2001:db8::1]:8073/",
                "http://[2001:db8::1]:8073/",
                "http://[2001:db8::1]/"
            ]
        );
        assert_eq!(p("rx.example.org").len(), 4);
        for bad in [
            "",
            "kiwi://k.example.org",
            "file:///etc/passwd",
            "a b",
            "https://",
        ] {
            assert!(p(bad).is_empty(), "{bad}");
        }
        // no login in the address
        assert_eq!(p("http://u:pw@rx.example.org/"), ["http://rx.example.org/"]);
    }

    #[test]
    fn websocket_address() {
        let r = |u: &str| Receiver {
            id: 1,
            url: Url::parse(u).unwrap(),
            name: String::new(),
            cookies: BTreeMap::new(),
            cert: None,
        };
        assert_eq!(r("http://192.0.2.5:8073/").ws(), "ws://192.0.2.5:8073/ws");
        assert_eq!(r("https://a.example/rx/").ws(), "wss://a.example/rx/ws");
    }

    #[test]
    fn cookies() {
        let mut jar = BTreeMap::new();
        take_cookie(&mut jar, "sid=abc; Path=/; HttpOnly; Max-Age=600");
        assert_eq!(jar["sid"], "abc");
        take_cookie(&mut jar, "nonsense");
        assert_eq!(jar.len(), 1);
        take_cookie(&mut jar, "sid=; Path=/; Max-Age=0");
        assert!(jar.is_empty());
    }

    #[test]
    fn list_is_kept() {
        let d = std::env::temp_dir().join(format!("web888-desktop-test-{}", std::process::id()));
        let path = d.join("receivers.json");
        let u = Url::parse("http://rx.example.org:8073/").unwrap();
        let rx = Receivers::load(path.clone());
        let id = rx.add(u.clone(), None);
        assert_eq!(rx.add(u, None), id, "the same address once");
        rx.cookies(id, &["sid=abc; Path=/".into()]);
        let again = Receivers::load(path.clone());
        let r = again.get(id).unwrap();
        assert_eq!(
            (r.name.as_str(), r.cookie().as_deref()),
            ("rx.example.org", Some("sid=abc"))
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // a broken file is put aside, not lost
        std::fs::write(&path, b"{").unwrap();
        assert!(Receivers::load(path.clone()).all().is_empty());
        assert!(path.with_extension("json.bad").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
