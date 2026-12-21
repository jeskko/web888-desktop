// SPDX-License-Identifier: GPL-3.0-or-later
//! web888 desktop: the receivers' TDoA page (from web888-ng's UI) in a
//! window of its own, with what a browser can't do done here: the
//! WebSockets (any receiver, `ws://` too: ws.rs) and the TDoA engine
//! natively (engine.rs).

pub mod engine;
mod kiwi;
mod sky;
mod smoke;
pub mod ws;

pub fn run() {
    // the one TLS provider, for the wss:// receivers: ring (rustls marks
    // it deprecated for lacking post-quantum key exchange; aws-lc-rs has
    // it but needs more to build on Windows)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    tauri::Builder::default()
        .manage(ws::Sockets::default())
        .on_page_load(|w, p| {
            if p.event() == tauri::webview::PageLoadEvent::Finished {
                smoke::on_load(w);
            }
        })
        .invoke_handler(tauri::generate_handler![
            ws::ws_page,
            ws::ws_open,
            ws::ws_send,
            ws::ws_close,
            engine::tdoa_run,
            sky::sky_modes,
            smoke::smoke_report
        ])
        .run(tauri::generate_context!())
        .expect("the app didn't start");
}
