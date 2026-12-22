// SPDX-License-Identifier: GPL-3.0-or-later
//! For tests, in debug builds only: with `WEB888_DRIVE=HOST:PORT` (a
//! loopback address) the app takes JavaScript to run in its windows from
//! there, a JSON line each: `{"window": "rx-1", "js": "document.title"}`,
//! answered by a line `{"value": ...}` or `{"error": "..."}`; `{}` answers
//! the windows' labels and `{"menu": "reload@rx-1"}` chooses a menu's
//! item. test/drive.mjs is the other end.

use std::net::ToSocketAddrs;
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub fn start(app: &AppHandle) {
    if !cfg!(debug_assertions) {
        return;
    }
    let Ok(at) = std::env::var("WEB888_DRIVE") else {
        return;
    };
    let Some(at) = at
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .filter(|a| a.ip().is_loopback())
    else {
        eprintln!("WEB888_DRIVE: not a loopback HOST:PORT");
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let l = match tokio::net::TcpListener::bind(at).await {
            Ok(l) => l,
            Err(e) => return eprintln!("WEB888_DRIVE: {e}"),
        };
        while let Ok((c, _)) = l.accept().await {
            tauri::async_runtime::spawn(serve(app.clone(), c));
        }
    });
}

async fn serve(app: AppHandle, c: tokio::net::TcpStream) {
    let (r, mut w) = c.into_split();
    let mut lines = BufReader::new(r).lines();
    while let Ok(Some(l)) = lines.next_line().await {
        let ask: serde_json::Value = serde_json::from_str(&l).unwrap_or_default();
        let mut a = answer(&app, &ask).await.to_string();
        a.push('\n');
        if w.write_all(a.as_bytes()).await.is_err() {
            return;
        }
    }
}

async fn answer(app: &AppHandle, ask: &serde_json::Value) -> serde_json::Value {
    if let Some(item) = ask["menu"].as_str() {
        crate::windows::chosen(app, item);
        return serde_json::json!({ "value": null });
    }
    let Some(label) = ask["window"].as_str() else {
        let mut all: Vec<String> = app.webview_windows().into_keys().collect();
        all.sort();
        return serde_json::json!({ "value": all });
    };
    let Some(w) = app.get_webview_window(label) else {
        return serde_json::json!({ "error": "no such window" });
    };
    // (the engine's own answer to eval isn't awaited: strings and numbers
    // only, so the driver polls for what takes time)
    // (written into the script: the pages' policy forbids eval)
    let js = ask["js"].as_str().unwrap_or_default();
    let js = format!(
        "(() => {{ try {{ return JSON.stringify({{ value: ({js}) ?? null }}); }} catch (e) {{ return JSON.stringify({{ error: String(e) }}); }} }})()"
    );
    let (tx, rx) = tokio::sync::oneshot::channel();
    let tx = std::sync::Mutex::new(Some(tx));
    let sent = w.eval_with_callback(js, move |r| {
        if let Some(tx) = tx.lock().unwrap().take() {
            let _ = tx.send(r);
        }
    });
    if let Err(e) = sent {
        return serde_json::json!({ "error": e.to_string() });
    }
    match tokio::time::timeout(std::time::Duration::from_secs(10), rx).await {
        // the callback's text is JSON of the string the page returned
        Ok(Ok(r)) => serde_json::from_str::<String>(&r)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| serde_json::json!({ "error": format!("no answer: {r}") })),
        _ => serde_json::json!({ "error": "timed out" }),
    }
}
