// SPDX-License-Identifier: GPL-3.0-or-later
//! web888 desktop: the receivers' pages (from web888-ng's UI) in windows
//! of their own, with what a browser can't do done here: the connections
//! (any receiver, `ws://` too: ws.rs, pages.rs, receivers.rs), the TDoA
//! engine natively (engine.rs), KiwiSDRs (kiwi.rs), and an MCP endpoint
//! for programs with a language model (mcp.rs), which can also receive in
//! the background (bg/); with `--background` that is all there is.

mod bg;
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

use std::path::PathBuf;
use std::time::Duration;
use tauri::{AppHandle, Manager, RunEvent};

/// The app's name for its folders (tauri.conf.json).
const ID: &str = "io.github.jeskko.web888desktop";
/// Without windows and with nothing to go on for, the app ends after this.
const IDLE: Duration = Duration::from_secs(300);

/// The user's Downloads folder (a Linux desktop may have named none).
fn downloads() -> PathBuf {
    let home = || dirs::home_dir().unwrap_or_default().join("Downloads");
    dirs::download_dir().unwrap_or_else(home)
}

const HELP: &str = "\
web888-desktop               the app
web888-desktop --background  only its MCP endpoint, without windows (and without
                             a display): programs with a language model listen,
                             decode and record in background sessions. Uses the
                             app's receivers; ends with Ctrl+C.";

pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    if has("--help") || has("-h") {
        return println!("{HELP}");
    }
    // the one TLS provider, for the https:// and wss:// receivers: ring
    // (rustls marks it deprecated for lacking post-quantum key exchange;
    // aws-lc-rs has it but needs more to build on Windows)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    if has("--background") {
        return tauri::async_runtime::block_on(background());
    }
    let mut b = tauri::Builder::default();
    // (the tests run several, beside the user's own)
    if !(cfg!(debug_assertions) && std::env::var_os("WEB888_DRIVE").is_some()) {
        b = b.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            let _ = windows::start(app);
        }));
    }
    b.plugin(tauri_plugin_opener::init())
        .manage(ws::Sockets::default())
        .manage(windows::Windows::default())
        .manage(files::Saves::default())
        .manage(mcp::Pages::default())
        .manage(bg::Sessions::new(downloads()))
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
                let host = mcp::Host::of(&handle);
                handle.state::<mcp::Mcp>().apply(host).await;
            });
            tauri::async_runtime::spawn(idle(app.handle().clone()));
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
            bg::bg_list,
            bg::bg_stop,
            files::save_open,
            files::save_write,
            files::save_close,
            files::save_show,
        ])
        .build(tauri::generate_context!())
        .expect("the app didn't start")
        .run(|app, e| match e {
            // the last window was closed (no code: not the menu's Quit)
            RunEvent::ExitRequested {
                code: None, api, ..
            } if goes_on(app) => api.prevent_exit(),
            // recordings are whole, the receivers' channels free
            RunEvent::Exit => {
                let s = app.state::<bg::Sessions>();
                tauri::async_runtime::block_on(s.stop_all());
            }
            #[cfg(target_os = "macos")]
            RunEvent::Reopen {
                has_visible_windows: false,
                ..
            } => drop(windows::start(app)),
            _ => {}
        });
}

/// Whether the app has something to do without windows.
fn goes_on(app: &AppHandle) -> bool {
    app.state::<bg::Sessions>().running() > 0 || app.state::<mcp::Mcp>().stays()
}

/// Ends the app when it has had no windows and nothing to do for a while.
async fn idle(app: AppHandle) {
    let mut since = tokio::time::Instant::now();
    loop {
        tokio::time::sleep(IDLE / 10).await;
        if goes_on(&app) || !app.webview_windows().is_empty() {
            since = tokio::time::Instant::now();
        } else if since.elapsed() > IDLE {
            return app.exit(0);
        }
    }
}

/// The MCP endpoint without the app: until it is told to end.
async fn background() {
    let dir = dirs::config_dir().unwrap_or_default().join(ID);
    let host = mcp::Host {
        receivers: receivers::Receivers::load(dir.join("receivers.json")),
        sessions: bg::Sessions::new(downloads()),
        app: None,
    };
    let sessions = host.sessions.clone();
    let mcp = mcp::Mcp::load(dir.join("mcp.json"));
    match mcp.alone(host).await {
        Ok((url, file)) => eprintln!(
            "MCP endpoint: {url}\nits token: \"token\" in {}",
            file.display()
        ),
        Err(e) => {
            eprintln!("the MCP endpoint doesn't run (is the app open?): {e}");
            std::process::exit(1);
        }
    }
    told_to_end().await;
    sessions.stop_all().await;
}

/// Ctrl+C, or the system's word.
async fn told_to_end() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_apps_name() {
        let c: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(c["identifier"], super::ID);
    }
}
