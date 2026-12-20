// SPDX-License-Identifier: GPL-3.0-or-later
//! A smoke test of the app against live receivers, in debug builds only:
//! with `WEB888_SMOKE_CONF` (the TDoA page's settings as JSON, its
//! localStorage `web888.tdoa`) the page starts with those settings, and
//! every 5 s for `WEB888_SMOKE_SECS` (default 40) its receivers' status,
//! the engine's note, the pairs' peaks and the calibration panel are
//! printed; then the app exits. `WEB888_SMOKE_CLICK`: the text of a
//! button to press once, 3 s after the start (e.g. "Calibrate on RWM").
//! Run it under `xvfb-run` for no window.

use tauri::{AppHandle, Webview};

/// The settings, when the smoke test is on.
fn conf() -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var("WEB888_SMOKE_CONF").ok()
    } else {
        None
    }
}

/// On each page load: the first stores the settings and reloads, the
/// second starts reporting.
pub fn on_load(w: &Webview) {
    let Some(conf) = conf() else { return };
    let secs: u32 = std::env::var("WEB888_SMOKE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(40);
    let conf = serde_json::to_string(&conf).unwrap_or_default();
    let click = serde_json::to_string(&std::env::var("WEB888_SMOKE_CLICK").unwrap_or_default())
        .unwrap_or_default();
    let js = format!(
        r#"(() => {{
  if (!sessionStorage.getItem("smoke")) {{
    sessionStorage.setItem("smoke", "1");
    localStorage.setItem("web888.tdoa", {conf});
    location.reload();
    return;
  }}
  const errors = [];
  addEventListener("error", (e) => errors.push(String(e.message)));
  addEventListener("unhandledrejection", (e) => errors.push(String(e.reason)));
  const text = () => [
    [...document.querySelectorAll(".tdoa-rx tbody tr")].map((r) => r.textContent.replace(/\s+/g, " ").trim().slice(0, 120)).filter(Boolean).join(" | "),
    (document.querySelector(".tdoa-results p.warn")?.textContent ?? "") + (document.querySelector(".tdoa-results p.dim")?.textContent ?? "").slice(0, 160),
    [...document.querySelectorAll(".tdoa-pair > div:first-child")].map((d) => d.textContent).join(" / "),
    (document.querySelector(".tdoa-cal")?.innerText ?? "").split("\n").filter((l) => !l.startsWith("Offset:")).join("\n  "),
    errors.length ? "errors: " + errors.join("; ") : "",
  ].filter(Boolean).join("\n  ");
  const click = {click};
  if (click) setTimeout(() => [...document.querySelectorAll("button")].find((b) => b.textContent.includes(click))?.click(), 3000);
  let k = 0;
  const tick = () => {{
    k++;
    const last = k * 5 >= {secs};
    window.__TAURI_INTERNALS__.invoke("smoke_report", {{ text: text(), last }});
    if (!last) setTimeout(tick, 5000);
  }};
  setTimeout(tick, 5000);
}})()"#
    );
    let _ = w.eval(&js);
}

#[tauri::command]
pub fn smoke_report(text: String, last: bool, app: AppHandle) {
    if conf().is_none() {
        return;
    }
    println!("smoke: {text}");
    if last {
        app.exit(0);
    }
}
