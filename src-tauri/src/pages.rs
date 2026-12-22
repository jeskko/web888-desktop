// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's pages, at `web888://localhost/` (on Windows
//! `http://web888.localhost/`): the start page and the TDoA page at the
//! top, a receiver's pages under `rx/<id>/`. The pages are always the
//! app's own (from dist/); only what a receiver's page asks under `api/`
//! goes to the receiver, natively: no mixed-content rule, no CORS, and the
//! page thinks it's at the receiver, as in a browser.
//!
//! A receiver's answers are data, never pages: they carry a policy that
//! keeps a browser engine from running anything in them, as the app's
//! commands are open to its own pages.

use crate::receivers::{Receivers, causes};
use tauri::http::{HeaderValue, Request, Response, StatusCode, header};
use tauri::{AppHandle, Manager, Url};

pub const SCHEME: &str = "web888";

/// As the server's own policy (crates/web/src/lib.rs CSP), with Tauri's
/// channel to the app.
const CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; \
style-src 'self'; img-src 'self' data: blob:; media-src 'self'; \
connect-src 'self' ipc: http://ipc.localhost; worker-src 'self'; \
object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'none'";

/// ... and of what comes from a receiver.
const CSP_DATA: &str = "default-src 'none'; sandbox";

/// The address of one of the app's pages.
pub fn url(path: &str) -> Url {
    let base = if cfg!(windows) {
        "http://web888.localhost/"
    } else {
        "web888://localhost/"
    };
    Url::parse(&format!("{base}{path}")).expect("a page's address")
}

/// Whether an address is one of the app's pages.
pub fn ours(u: &Url) -> bool {
    let me = url("");
    u.scheme() == me.scheme() && u.host_str() == me.host_str()
}

/// What a path under the scheme asks for.
#[derive(Debug, PartialEq)]
enum Ask<'a> {
    /// A file of the app.
    File(&'a str),
    /// A receiver's API: its id, the path from `api/` on.
    Api(u32, &'a str),
    None,
}

fn ask(path: &str) -> Ask<'_> {
    let path = path.trim_start_matches('/');
    let Some(rest) = path.strip_prefix("rx/") else {
        return match path {
            "" => Ask::File("index.html"),
            p => Ask::File(p),
        };
    };
    let Some((id, rest)) = rest.split_once('/') else {
        return Ask::None;
    };
    let Ok(id) = id.parse() else {
        return Ask::None;
    };
    match rest {
        "" => Ask::File("receiver.html"),
        r if r.starts_with("api/") => Ask::Api(id, r),
        r => Ask::File(r),
    }
}

fn plain(status: StatusCode, text: &str) -> Response<Vec<u8>> {
    let mut r = Response::new(text.as_bytes().to_vec());
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP_DATA),
    );
    r
}

fn file(app: &AppHandle, path: &str) -> Response<Vec<u8>> {
    // (the resolver answers an unknown path with index.html)
    let known = |p: &str| {
        app.asset_resolver()
            .iter()
            .any(|(k, _)| k.trim_start_matches('/') == p)
    };
    let Some(a) = known(path)
        .then(|| app.asset_resolver().get(path.to_string()))
        .flatten()
    else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let mut r = Response::new(a.bytes);
    let h = r.headers_mut();
    if let Ok(m) = HeaderValue::from_str(&a.mime_type) {
        h.insert(header::CONTENT_TYPE, m);
    }
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // a new version of the app has new files
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

/// A receiver page's request, passed on.
async fn api(
    app: &AppHandle,
    id: u32,
    path: &str,
    req: &Request<Vec<u8>>,
) -> Result<Response<Vec<u8>>, String> {
    let rx = app.state::<Receivers>().inner().clone();
    let r = rx.get(id).ok_or("no such receiver")?;
    let mut to = r.url.join(path).map_err(|e| e.to_string())?;
    // "api/../.." stays inside
    let inside = r.url.join("api/").map_err(|e| e.to_string())?;
    if !to.as_str().starts_with(inside.as_str()) {
        return Err("not an API address".into());
    }
    to.set_query(req.uri().query());
    let mut out = rx.client(&r).request(req.method().clone(), to);
    // the page's own headers of any meaning; no Origin (the app is a
    // program to the receiver, not another site's page)
    for k in [header::ACCEPT, header::CONTENT_TYPE] {
        if let Some(v) = req.headers().get(&k) {
            out = out.header(k, v);
        }
    }
    if let Some(c) = r.cookie() {
        out = out.header(header::COOKIE, c);
    }
    if !req.body().is_empty() {
        out = out.body(req.body().clone());
    }
    let got = out.send().await.map_err(|e| causes(&e))?;
    let set: Vec<String> = got
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_string))
        .collect();
    if !set.is_empty() {
        rx.cookies(id, &set);
    }
    let mut r = Response::new(Vec::new());
    *r.status_mut() = got.status();
    for k in [header::CONTENT_TYPE, header::CONTENT_DISPOSITION] {
        if let Some(v) = got.headers().get(&k) {
            r.headers_mut().insert(k, v.clone());
        }
    }
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP_DATA),
    );
    *r.body_mut() = got.bytes().await.map_err(|e| causes(&e))?.to_vec();
    Ok(r)
}

pub async fn answer(app: AppHandle, req: Request<Vec<u8>>) -> Response<Vec<u8>> {
    match ask(req.uri().path()) {
        // the TDoA page asks for the site's receivers: the app's
        Ask::File("receivers.json") => {
            let rx = app.state::<Receivers>().inner().clone();
            let mut r = plain(StatusCode::OK, &rx.for_tdoa().await.to_string());
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            r
        }
        Ask::File(p) => file(&app, p),
        Ask::Api(id, p) => api(&app, id, p, &req)
            .await
            .unwrap_or_else(|e| plain(StatusCode::BAD_GATEWAY, &e)),
        Ask::None => plain(StatusCode::NOT_FOUND, "not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(ask("/"), Ask::File("index.html"));
        assert_eq!(ask("/tdoa.html"), Ask::File("tdoa.html"));
        assert_eq!(ask("/rx/3/"), Ask::File("receiver.html"));
        assert_eq!(ask("/rx/3/cw.wasm"), Ask::File("cw.wasm"));
        assert_eq!(
            ask("/rx/3/map/countries-110m.json"),
            Ask::File("map/countries-110m.json")
        );
        assert_eq!(
            ask("/rx/12/api/admin/config"),
            Ask::Api(12, "api/admin/config")
        );
        assert_eq!(ask("/rx/3"), Ask::None);
        assert_eq!(ask("/rx/x/api/info"), Ask::None);
        // the receiver's own pages aren't shown
        assert_eq!(ask("/rx/3/index.html"), Ask::File("index.html"));
    }

    #[test]
    fn own_addresses() {
        assert!(ours(&url("rx/1/#f=7074")));
        for other in ["https://example.org/", "file:///etc/passwd", "about:blank"] {
            assert!(!ours(&Url::parse(other).unwrap()), "{other}");
        }
    }
}
