// SPDX-License-Identifier: GPL-3.0-or-later
//! WebSockets for the page, opened here instead of in the web view: a
//! native client has no mixed-content rule (an app page may reach plain
//! `ws://` receivers such as KiwiSDRs) and sends no Origin, so receivers
//! treat it as the program it is. The page's `NativeSocket`
//! (ui/native-socket.ts) stands in for the browser's WebSocket.
//!
//! * `ws_open(url, events)`: connects; returns the socket's id. Events on
//!   the channel: binary messages as raw bytes, the rest as JSON
//!   `{"type":"open"}`, `{"type":"text","data"}`,
//!   `{"type":"close","code","reason","opened"}`.
//! * `ws_send(id, text)`, `ws_close(id, code, reason)`.
//! * `ws_page(token)`: a page announces itself (a random token, once per
//!   load). Sockets belong to the page that opened them: a new page's
//!   token ends the old page's sockets (a browser closes its WebSockets
//!   when it leaves a page), and an open from a page that is gone (a late
//!   call while it unloads) is refused.
//!
//! A `kiwi://HOST[:PORT]` address opens a KiwiSDR through the adapter in
//! kiwi.rs, which speaks web888's protocol to the page.

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

/// How long a connect may take.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The largest message taken from a receiver (a wide IQ frame is far less).
pub(crate) const MAX_MESSAGE: usize = 16 << 20;
/// Close code for a connection that failed or broke (as browsers report it).
pub(crate) const ABNORMAL: u16 = 1006;

/// From the page to a connection.
pub(crate) enum Cmd {
    Text(String),
    Close(u16, String),
}

/// The open sockets (the app's managed state).
#[derive(Default, Clone)]
pub struct Sockets(Arc<Inner>);

#[derive(Default)]
struct Inner {
    next: AtomicU32,
    /// The current page's token.
    page: Mutex<String>,
    /// Each socket: its page's token and its commands.
    open: Mutex<HashMap<u32, (String, mpsc::UnboundedSender<Cmd>)>>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Event<'a> {
    Open,
    Text {
        data: &'a str,
    },
    Close {
        code: u16,
        reason: &'a str,
        opened: bool,
    },
}

fn json(ev: &Event) -> InvokeResponseBody {
    InvokeResponseBody::Json(serde_json::to_string(ev).unwrap_or_default())
}

/// From a KiwiSDR's adapter to the page: opened, a JSON message, a
/// binary frame.
#[derive(Debug, PartialEq)]
pub(crate) enum Out {
    Open,
    Text(String),
    Binary(Vec<u8>),
}

/// Only WebSocket URLs, and KiwiSDRs (`kiwi://`).
pub fn check_url(url: &str) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("ws://") || lower.starts_with("wss://") || lower.starts_with("kiwi://") {
        Ok(())
    } else {
        Err(format!("not a ws://, wss:// or kiwi:// address: {url}"))
    }
}

#[tauri::command]
pub fn ws_page(token: String, sockets: State<'_, Sockets>) {
    sockets.page(&token);
}

#[tauri::command]
pub fn ws_open(
    url: String,
    token: String,
    events: Channel<InvokeResponseBody>,
    sockets: State<'_, Sockets>,
) -> Result<u32, String> {
    check_url(&url)?;
    let inner = sockets.0.clone();
    let rx = {
        // the page check and the insert under one lock: no new page between
        let page = inner.page.lock().unwrap();
        if *page != token {
            return Err("the page is gone".into());
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let id = inner.next.fetch_add(1, Ordering::Relaxed);
        inner.open.lock().unwrap().insert(id, (token, tx));
        (id, rx)
    };
    let (id, rx) = rx;
    tauri::async_runtime::spawn(async move {
        let (code, reason, opened) = if url.to_ascii_lowercase().starts_with("kiwi://") {
            kiwi_bridge(&url, &events, rx).await
        } else {
            run(&url, &events, rx).await
        };
        inner.open.lock().unwrap().remove(&id);
        let _ = events.send(json(&Event::Close {
            code,
            reason: &reason,
            opened,
        }));
    });
    Ok(id)
}

impl Sockets {
    /// A page announces itself: the other pages' sockets end (their tasks
    /// see their command channel end).
    pub fn page(&self, token: &str) {
        let mut page = self.0.page.lock().unwrap();
        *page = token.to_string();
        self.0.open.lock().unwrap().retain(|_, (t, _)| t == token);
    }
}

#[tauri::command]
pub fn ws_send(id: u32, text: String, sockets: State<'_, Sockets>) {
    if let Some((_, tx)) = sockets.0.open.lock().unwrap().get(&id) {
        let _ = tx.send(Cmd::Text(text));
    }
}

#[tauri::command]
pub fn ws_close(id: u32, code: Option<u16>, reason: Option<String>, sockets: State<'_, Sockets>) {
    if let Some((_, tx)) = sockets.0.open.lock().unwrap().get(&id) {
        let _ = tx.send(Cmd::Close(code.unwrap_or(1000), reason.unwrap_or_default()));
    }
}

/// A KiwiSDR through its adapter, its output passed to the page.
async fn kiwi_bridge(
    url: &str,
    events: &Channel<InvokeResponseBody>,
    cmds: mpsc::UnboundedReceiver<Cmd>,
) -> (u16, String, bool) {
    let (tx, mut out) = mpsc::unbounded_channel();
    let forward = async {
        while let Some(o) = out.recv().await {
            let body = match o {
                Out::Open => json(&Event::Open),
                Out::Text(t) => json(&Event::Text { data: &t }),
                Out::Binary(b) => InvokeResponseBody::Raw(b),
            };
            if events.send(body).is_err() {
                break;
            }
        }
    };
    let (end, ()) = tokio::join!(
        async move {
            let end = crate::kiwi::run(url, &tx, cmds).await;
            if std::env::var("WEB888_DEBUG").is_ok_and(|v| v.contains("kiwi")) {
                eprintln!("kiwi: {url} ended: {end:?}");
            }
            drop(tx);
            end
        },
        forward
    );
    end
}

/// One connection, to its end: the close code and reason, and whether it
/// had opened.
async fn run(
    url: &str,
    events: &Channel<InvokeResponseBody>,
    mut cmds: mpsc::UnboundedReceiver<Cmd>,
) -> (u16, String, bool) {
    let mut config = WebSocketConfig::default();
    config.max_message_size = Some(MAX_MESSAGE);
    config.max_frame_size = Some(MAX_MESSAGE);
    let connect = tokio_tungstenite::connect_async_with_config(url, Some(config), false);
    let ws = match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
        Ok(Ok((ws, _))) => ws,
        Ok(Err(e)) => return (ABNORMAL, e.to_string(), false),
        Err(_) => return (ABNORMAL, "timed out".into(), false),
    };
    if events.send(json(&Event::Open)).is_err() {
        return (ABNORMAL, "page gone".into(), true);
    }
    let (mut sink, mut stream) = ws.split();
    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                Some(Cmd::Text(t)) => {
                    if let Err(e) = sink.send(Message::text(t)).await {
                        return (ABNORMAL, e.to_string(), true);
                    }
                }
                Some(Cmd::Close(code, reason)) => {
                    let frame = CloseFrame { code: CloseCode::from(code), reason: reason.clone().into() };
                    let _ = sink.send(Message::Close(Some(frame))).await;
                    return (code, reason, true);
                }
                None => return (ABNORMAL, "page gone".into(), true),
            },
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(t))) => {
                    if events.send(json(&Event::Text { data: t.as_str() })).is_err() {
                        return (ABNORMAL, "page gone".into(), true);
                    }
                }
                Some(Ok(Message::Binary(b))) => {
                    if events.send(InvokeResponseBody::Raw(b.to_vec())).is_err() {
                        return (ABNORMAL, "page gone".into(), true);
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    return match frame {
                        Some(f) => (u16::from(f.code), f.reason.to_string(), true),
                        None => (1005, String::new(), true),
                    };
                }
                Some(Ok(_)) => {} // ping/pong: tungstenite answers pings itself
                Some(Err(e)) => return (ABNORMAL, e.to_string(), true),
                None => return (ABNORMAL, String::new(), true),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_page_ends_the_old_ones_sockets() {
        let s = Sockets::default();
        s.page("one");
        let (tx, mut rx) = mpsc::unbounded_channel();
        s.0.open.lock().unwrap().insert(0, ("one".into(), tx));
        s.page("two");
        assert!(s.0.open.lock().unwrap().is_empty());
        // the task sees its commands end
        assert!(rx.try_recv().is_err() && rx.is_closed());
    }

    #[test]
    fn only_websocket_urls() {
        assert!(check_url("ws://receiver.example.org:8073/ws").is_ok());
        assert!(check_url("WSS://receiver.example.org/ws").is_ok());
        assert!(check_url("kiwi://kiwi.example.org:8073").is_ok());
        for bad in [
            "http://receiver.example.org/",
            "file:///etc/passwd",
            "receiver.example.org",
            "",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }
}
