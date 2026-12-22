// SPDX-License-Identifier: GPL-3.0-or-later
//! web888 desktop: the receivers' pages (from web888-ng's UI) in windows
//! of their own, with what a browser can't do done here: the connections
//! (any receiver, `ws://` too: ws.rs, pages.rs, receivers.rs), the TDoA
//! engine natively (engine.rs), KiwiSDRs (kiwi.rs), and an MCP endpoint
//! for programs with a language model (mcp.rs).

mod drive;
pub mod engine;
mod files;
mod kiwi;
mod mcp;
mod pages;
mod receivers;
mod sky;
mod windows;
pub mod ws;

use tauri::Manager;

pub fn run() {
    // the one TLS provider, for the https:// and wss:// receivers: ring
    // (rustls marks it deprecated for lacking post-quantum key exchange;
    // aws-lc-rs has it but needs more to build on Windows)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(ws::Sockets::default())
        .manage(windows::Windows::default())
        .manage(files::Saves::default())
        .manage(mcp::Pages::default())
        .register_asynchronous_uri_scheme_protocol(pages::SCHEME, |ctx, req, done| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn(async move {
                done.respond(pages::answer(app, req).await);
            });
        })
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            app.manage(receivers::Receivers::load(dir.join("receivers.json")));
            app.manage(mcp::Mcp::load(dir.join("mcp.json")));
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                handle.state::<mcp::Mcp>().apply(&handle).await;
            });
            windows::start(app.handle())?;
            drive::start(app.handle());
            Ok(())
        })
        .on_menu_event(|app, e| windows::chosen(app, e.id().as_ref()))
        .on_window_event(windows::event)
        .invoke_handler(tauri::generate_handler![
            ws::ws_page,
            ws::ws_open,
            ws::ws_send,
            ws::ws_close,
            engine::tdoa_run,
            sky::sky_modes,
            receivers::rx_list,
            receivers::rx_add,
            receivers::rx_rename,
            receivers::rx_remove,
            receivers::rx_status,
            windows::open_window,
            windows::open_link,
            windows::set_lang,
            mcp::mcp_state,
            mcp::mcp_set,
            mcp::page_ready,
            mcp::page_reply,
            files::save_open,
            files::save_write,
            files::save_close,
            files::save_show,
        ])
        .run(tauri::generate_context!())
        .expect("the app didn't start");
}
