// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's windows: the start page ("start"), the TDoA page ("tdoa")
//! and the receivers' ("rx-<id>", further ones of the same receiver
//! "rx-<id>-<n>"), with the menu that gives what a browser's address bar
//! and tabs do (the page's address, another window, zoom).

use crate::pages;
use crate::receivers::Receivers;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem, SubmenuBuilder};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, State, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Wry};
use tauri_plugin_opener::OpenerExt;

pub const START: &str = "start";
pub const TDOA: &str = "tdoa";

/// The languages the app's own texts are in beside English (ui/i18n; the
/// pages' own come from web888-ng's catalogues).
const TEXTS: [(&str, &str); 3] = [
    ("fi", include_str!("../../ui/i18n/fi.json")),
    ("sv", include_str!("../../ui/i18n/sv.json")),
    ("de", include_str!("../../ui/i18n/de.json")),
];

/// What the windows share (the app's managed state).
#[derive(Default)]
pub struct Windows {
    lang: Mutex<String>,
    /// Each window's zoom.
    zoom: Mutex<HashMap<String, f64>>,
}

/// The receiver a window shows.
pub fn receiver_of(label: &str) -> Option<u32> {
    let id = label.strip_prefix("rx-")?;
    id.split('-').next()?.parse().ok()
}

/// A text in a language, English without one.
fn text(lang: &str, msg: &str) -> String {
    let known = TEXTS.iter().find(|(l, _)| *l == lang).map(|(_, j)| *j);
    known
        .and_then(|j| serde_json::from_str::<HashMap<String, String>>(j).ok())
        .and_then(|mut m| m.remove(msg))
        .unwrap_or_else(|| msg.to_string())
}

fn menu(app: &AppHandle, label: &str) -> tauri::Result<Menu<Wry>> {
    let lang = app.state::<Windows>().lang.lock().unwrap().clone();
    let t = |m: &str| text(&lang, m);
    // which window's: an event tells only the item
    let item = |id: &str, m: &str| MenuItemBuilder::with_id(format!("{id}@{label}"), t(m));
    let sep = || PredefinedMenuItem::separator(app);
    let rx = receiver_of(label).is_some();

    let receivers = item("start", "Receivers…")
        .accelerator("CmdOrCtrl+O")
        .build(app)?;
    let tdoa = item("tdoa", "TDoA").build(app)?;
    let mut first = SubmenuBuilder::new(app, t("Receiver"));
    if rx {
        first = first
            .item(
                &item("again", "Another window")
                    .accelerator("CmdOrCtrl+N")
                    .build(app)?,
            )
            .item(
                &item("link", "Copy link")
                    .accelerator("CmdOrCtrl+Shift+C")
                    .build(app)?,
            )
            .item(&item("browser", "Open in the browser").build(app)?)
            .item(&sep()?);
    }
    let first = first
        .item(&receivers)
        .item(&tdoa)
        .item(&sep()?)
        .item(
            &item("close", "Close window")
                .accelerator("CmdOrCtrl+W")
                .build(app)?,
        )
        .item(&item("quit", "Quit").accelerator("CmdOrCtrl+Q").build(app)?)
        .build()?;
    let view = SubmenuBuilder::new(app, t("View"))
        .item(
            &item("reload", "Reload")
                .accelerator("CmdOrCtrl+R")
                .build(app)?,
        )
        .item(&sep()?)
        .item(&item("in", "Larger").accelerator("CmdOrCtrl+=").build(app)?)
        .item(
            &item("out", "Smaller")
                .accelerator("CmdOrCtrl+-")
                .build(app)?,
        )
        .item(
            &item("one", "Normal size")
                .accelerator("CmdOrCtrl+0")
                .build(app)?,
        )
        .item(&sep()?)
        .item(&item("full", "Full screen").accelerator("F11").build(app)?)
        .build()?;
    let mut m = MenuBuilder::new(app);
    #[cfg(target_os = "macos")]
    {
        // the first menu is the app's; copy and paste work through the
        // menu's items there
        let about = SubmenuBuilder::new(app, "web888")
            .about(None)
            .separator()
            .hide()
            .quit()
            .build()?;
        m = m.item(&about);
    }
    m = m.item(&first);
    #[cfg(target_os = "macos")]
    {
        let edit = SubmenuBuilder::new(app, t("Edit"))
            .undo()
            .redo()
            .separator()
            .cut()
            .copy()
            .paste()
            .select_all()
            .build()?;
        m = m.item(&edit);
    }
    m.item(&view).build()
}

/// Sets a window's menu: on macOS the app's one, the focused window's.
fn set_menu(app: &AppHandle, label: &str) {
    let Ok(m) = menu(app, label) else { return };
    #[cfg(target_os = "macos")]
    let _ = app.set_menu(m);
    #[cfg(not(target_os = "macos"))]
    if let Some(w) = app.get_webview_window(label) {
        let _ = w.set_menu(m);
    }
}

/// A new window at one of the app's pages, or the one there in front.
fn open(
    app: &AppHandle,
    label: &str,
    title: &str,
    url: Url,
    size: (f64, f64),
    least: (f64, f64),
    front: bool,
) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window(label) {
        let _ = w.unminimize();
        return w.set_focus();
    }
    let name = title.to_string();
    let links = app.clone();
    let links2 = app.clone();
    let mut b = WebviewWindowBuilder::new(app, label, WebviewUrl::CustomProtocol(url))
        .title(title)
        .focused(front)
        .inner_size(size.0, size.1)
        .min_inner_size(least.0, least.1)
        // the pages' own files are dropped on nothing
        .disable_drag_drop_handler()
        // the window stays on the app's pages: a link out goes to the
        // system's browser
        .on_navigation(move |u| {
            let own = pages::ours(u) || u.scheme() == "about";
            if !own {
                link(&links, u);
            }
            own
        })
        .on_new_window(move |u, _| {
            link(&links2, &u);
            NewWindowResponse::Deny
        })
        .on_document_title_changed(move |w, t| {
            // "7074.00 kHz USB - web888d": the receiver's name for the program's
            let t = match t.strip_suffix(" - web888d") {
                Some(dial) => format!("{dial} - {name}"),
                None => name.clone(),
            };
            let _ = w.set_title(&t);
        });
    if cfg!(not(target_os = "macos"))
        && let Ok(m) = menu(app, label)
    {
        b = b.menu(m);
    }
    b.build()?;
    if cfg!(target_os = "macos") {
        set_menu(app, label);
    }
    Ok(())
}

/// A link out of a window: web pages in the system's browser, and the
/// TDoA page (from the map, with the frequency and mode) in its window.
fn link(app: &AppHandle, u: &Url) {
    if pages::ours(u) {
        if u.path().ends_with("/tdoa.html") {
            let _ = tdoa(app, u.query());
        }
    } else if matches!(u.scheme(), "http" | "https") {
        let _ = app.opener().open_url(u.as_str(), None::<&str>);
    }
}

// (async: see open_window)
#[tauri::command]
pub async fn open_link(url: Url, app: AppHandle) {
    link(&app, &url);
}

pub fn start(app: &AppHandle) -> tauri::Result<()> {
    open(
        app,
        START,
        "web888",
        pages::url(""),
        (760.0, 700.0),
        (420.0, 320.0),
        true,
    )
}

fn tdoa(app: &AppHandle, query: Option<&str>) -> tauri::Result<()> {
    let mut url = pages::url("tdoa.html");
    url.set_query(query);
    if let (Some(w), Some(_)) = (app.get_webview_window(TDOA), query) {
        w.navigate(url.clone())?;
    }
    open(
        app,
        TDOA,
        "web888 TDoA",
        url,
        (1500.0, 1000.0),
        (900.0, 600.0),
        true,
    )
}

/// The view in a page's address ("#f=7074&m=usb"), if that is what it is.
fn view_of(address: &str) -> Option<&str> {
    let (_, h) = address.split_once('#')?;
    let ok = h
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "=&.-/".contains(c));
    (ok && !h.is_empty()).then_some(h)
}

/// The receivers with a window.
pub fn open_receivers(app: &AppHandle) -> Vec<u32> {
    let all = app.webview_windows();
    all.keys().filter_map(|l| receiver_of(l)).collect()
}

/// A receiver's window: its first, if there are more.
pub fn of_receiver(app: &AppHandle, id: u32) -> Option<String> {
    let all = app.webview_windows().into_keys();
    all.filter(|l| receiver_of(l) == Some(id))
        .min_by_key(|l| (l.len(), l.clone()))
}

/// Opens a receiver's window; `front`: the user asked for it, it takes the
/// keyboard.
pub fn receiver(
    app: &AppHandle,
    id: u32,
    another: bool,
    view: Option<&str>,
    front: bool,
) -> Result<(), String> {
    let r = app.state::<Receivers>().get(id).ok_or("no such receiver")?;
    let first = format!("rx-{id}");
    let label = if another {
        (2..)
            .map(|n| format!("{first}-{n}"))
            .find(|l| app.get_webview_window(l).is_none())
            .unwrap_or(first)
    } else {
        first
    };
    let mut url = pages::url(&format!("rx/{id}/"));
    url.set_fragment(view);
    if let (Some(w), Some(_)) = (app.get_webview_window(&label), view) {
        // open already: there, afresh (a new fragment alone isn't read)
        let js = format!(
            "location.hash = {}; location.reload()",
            serde_json::json!(view)
        );
        let _ = w.eval(js);
    }
    open(
        app,
        &label,
        &r.name,
        url,
        (1500.0, 950.0),
        (360.0, 480.0),
        front,
    )
    .map_err(|e| e.to_string())
}

#[derive(Deserialize)]
pub struct Open {
    /// A receiver, or (without) the TDoA page.
    id: Option<u32>,
    #[serde(default)]
    another: bool,
    /// The address it was opened by: its view is shown.
    address: Option<String>,
}

// (async: a window built in a synchronous command deadlocks on Windows)
#[tauri::command]
pub async fn open_window(open: Open, app: AppHandle) -> Result<(), String> {
    match open.id {
        Some(id) => receiver(
            &app,
            id,
            open.another,
            open.address.as_deref().and_then(view_of),
            true,
        ),
        None => tdoa(&app, None).map_err(|e| e.to_string()),
    }
}

/// The pages' language, for the menus.
#[tauri::command]
pub fn set_lang(lang: String, app: AppHandle, state: State<'_, Windows>) {
    {
        let mut l = state.lang.lock().unwrap();
        if *l == lang {
            return;
        }
        *l = lang;
    }
    #[cfg(not(target_os = "macos"))]
    for label in app.webview_windows().keys() {
        set_menu(&app, label);
    }
    #[cfg(target_os = "macos")]
    if let Some(l) = (app.webview_windows().into_iter())
        .find(|(_, w)| w.is_focused().unwrap_or(false))
        .map(|(l, _)| l)
    {
        set_menu(&app, &l);
    }
}

/// A window's page at its receiver: the address to share.
fn shared(app: &AppHandle, w: &WebviewWindow) -> Option<Url> {
    let r = app.state::<Receivers>().get(receiver_of(w.label())?)?;
    let mut u = r.url;
    u.set_fragment(w.url().ok()?.fragment());
    Some(u)
}

fn zoom(app: &AppHandle, w: &WebviewWindow, f: impl Fn(f64) -> f64) {
    let state = app.state::<Windows>();
    let mut z = state.zoom.lock().unwrap();
    let z = z.entry(w.label().to_string()).or_insert(1.0);
    *z = f(*z).clamp(0.5, 3.0);
    let _ = w.set_zoom(*z);
}

/// A menu's item ("reload@rx-1"), in the window it was chosen in.
pub fn chosen(app: &AppHandle, item: &str) {
    let Some((what, label)) = item.split_once('@') else {
        return;
    };
    match what {
        "start" => return drop(start(app)),
        "tdoa" => return drop(tdoa(app, None)),
        "quit" => return app.exit(0),
        _ => {}
    }
    let Some(w) = app.get_webview_window(label) else {
        return;
    };
    match what {
        "again" => {
            if let Some(id) = receiver_of(w.label()) {
                let view = w.url().ok().and_then(|u| u.fragment().map(str::to_string));
                let _ = receiver(app, id, true, view.as_deref(), true);
            }
        }
        "link" => {
            // through the page: it has the clipboard, and says it's done
            if let Some(u) = shared(app, &w) {
                let _ = w.eval(format!("web888App.copy({})", serde_json::json!(u.as_str())));
            }
        }
        "browser" => {
            if let Some(u) = shared(app, &w) {
                link(app, &u);
            }
        }
        "close" => drop(w.close()),
        "reload" => drop(w.eval("location.reload()")),
        "in" => zoom(app, &w, |z| z * 1.1),
        "out" => zoom(app, &w, |z| z / 1.1),
        "one" => zoom(app, &w, |_| 1.0),
        "full" => drop(w.set_fullscreen(!w.is_fullscreen().unwrap_or(false))),
        _ => {}
    }
}

/// A window came to the front (macOS: its menu is the app's now) or is
/// gone.
pub fn event(w: &tauri::Window, e: &tauri::WindowEvent) {
    match e {
        #[cfg(target_os = "macos")]
        tauri::WindowEvent::Focused(true) => set_menu(w.app_handle(), w.label()),
        tauri::WindowEvent::Destroyed => {
            let app = w.app_handle();
            app.state::<crate::ws::Sockets>().window_gone(w.label());
            app.state::<crate::mcp::Pages>().gone(w.label());
            app.state::<Windows>()
                .zoom
                .lock()
                .unwrap()
                .remove(w.label());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_receivers() {
        assert_eq!(receiver_of("rx-7"), Some(7));
        assert_eq!(receiver_of("rx-7-2"), Some(7));
        assert_eq!(receiver_of("tdoa"), None);
        assert_eq!(receiver_of("rx-"), None);
    }

    #[test]
    fn views() {
        assert_eq!(
            view_of("http://rx.example.org:8073/#f=7074&m=usb&z=64&c=7100.5"),
            Some("f=7074&m=usb&z=64&c=7100.5")
        );
        assert_eq!(
            view_of("https://rx.example.org/#/admin/update"),
            Some("/admin/update")
        );
        assert_eq!(view_of("rx.example.org"), None);
        assert_eq!(view_of("rx.example.org/#\");alert(1)"), None);
    }

    /// Every language has every text, and no others.
    #[test]
    fn languages() {
        let keys = |j: &str| {
            let m: HashMap<String, String> = serde_json::from_str(j).unwrap();
            assert!(m.values().all(|v| !v.is_empty()));
            m.into_keys().collect::<std::collections::BTreeSet<_>>()
        };
        let first = keys(TEXTS[0].1);
        for (l, j) in TEXTS {
            assert_eq!(keys(j), first, "{l}");
        }
        for m in [
            "Receiver",
            "Receivers…",
            "Another window",
            "Copy link",
            "Close window",
            "Quit",
            "View",
            "Reload",
        ] {
            assert!(first.contains(m), "{m}");
        }
        assert_eq!(text("xx", "Quit"), "Quit");
    }
}
