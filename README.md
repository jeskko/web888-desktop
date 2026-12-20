# web888 desktop

A desktop companion for [web888](https://github.com/jeskko/web888-ng)
receivers. Stage 1: the receivers' **TDoA page** (locating a
transmitter from the time differences between GPS-timed receivers) in a
window of its own, doing natively what a browser can't:

* **Any receiver.** The WebSockets are opened by the app, not the web
  view, so plain `ws://` receivers (units on a LAN, and later
  KiwiSDRs) work as well as `wss://` ones, and no receiver has to list
  the app in its `[web] allowed_origins`.
* **The engine natively.** The server's TDoA engine (`web888-tdoa`)
  runs as compiled code instead of WebAssembly, with the same settings
  and output.

The page itself is web888-ng's (`server/ui/src/tdoa`), unchanged: the
app swaps in its own WebSocket and engine worker before the page loads
(`ui/install.ts`).

Built with [Tauri 2](https://tauri.app): Rust, and the system's web
view (WebKitGTK on Linux, WebView2 on Windows, WKWebView on macOS).

## Building

The app builds against a checkout of web888-ng next to this one, at
the commit in `server.rev` (inside web888-ng-dev both are submodules, so
`../server` is already there):

```sh
git clone https://github.com/jeskko/web888-ng server
git -C server checkout $(cat web888-desktop/server.rev)
(cd server/ui && pnpm install)
cd web888-desktop
pnpm install
pnpm build:ui          # the page into dist/
cargo run              # the app (debug)
pnpm tauri build       # installers in target/release/bundle/
```

Linux needs WebKitGTK 4.1 and GTK 3 development files (Debian/Ubuntu:
`libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libsoup-3.0-dev`;
Arch: `webkit2gtk-4.1`).

### Smoke test

Debug builds can be started against live receivers with the TDoA page's
settings, printing what the page shows every 5 s and exiting
(`src-tauri/src/smoke.rs`):

```sh
WEB888_SMOKE_CONF='{"hz":7200000,"mode":"am","windowS":10,"receivers":[
  {"id":"a","addr":"ws://rx-a.example.org:8073","pos":"FN42aa","on":true},
  {"id":"b","addr":"https://rx-b.example.org","pos":"FN43bb","on":true}]}' \
WEB888_SMOKE_SECS=40 xvfb-run -a ./target/debug/web888-desktop
```

## Licence

GPL-3.0-or-later (`COPYING`): the app links web888-ng's GPL crates.
