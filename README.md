# web888 desktop

A desktop companion for [web888](https://github.com/jeskko/web888-ng)
receivers. Stage 1: the receivers' **TDoA page** (locating a
transmitter from the time differences between GPS-timed receivers) in a
window of its own, doing natively what a browser can't:

* **Any receiver.** The WebSockets are opened by the app, not the web
  view, so plain `ws://` receivers (units on a LAN, and later
  KiwiSDRs) work as well as `wss://` ones, and no receiver has to list
  the app in its `[web] allowed_origins`.
* **KiwiSDRs.** A receiver typed as `kiwi://HOST[:PORT]` (port 8073
  by default) is a KiwiSDR, opened through an adapter
  (`src-tauri/src/kiwi.rs`) that speaks web888's protocol to the page:
  its IQ (about 12 kS/s, ±5 kHz) with times from its GPS stamps, less
  the stamps' usual lateness (1.40 ms, calibrated on RWM; the receiver's
  delay field takes what is left), and audio demodulated from the IQ.
  Frames whose GPS solution is older than 10 s go without a time (the
  status says "GPS stale"), so the engine leaves them out.
  Courtesy to the Kiwis' owners: the session shows as `web888-TDoA` in
  their user list, uses one channel, and connects to a host at most once
  every 20 s; a full Kiwi or one that refuses ends the session as busy.
  Only use Kiwis whose owners allow TDoA.
* **The engine natively.** The server's TDoA engine (`web888-tdoa`)
  runs as compiled code instead of WebAssembly, with the same settings
  and output.

The page itself is web888-ng's (`server/ui/src/tdoa`), unchanged: the
app swaps in its own WebSocket and engine worker before the page loads
(`ui/install.ts`).

Built with [Tauri 2](https://tauri.app): Rust, and the system's web
view (WebKitGTK on Linux, WebView2 on Windows, WKWebView on macOS).

## Downloads

Every CI run builds installers, kept with the run (Actions → the run →
Artifacts): a `.deb` for Linux, an NSIS installer for Windows and a
universal `.dmg` for macOS (Intel and Apple silicon). They are not
signed yet:

* **Windows:** SmartScreen warns about an unknown publisher: *More
  info* → *Run anyway*. The installer fetches WebView2 if the system
  has none (Windows 10 and 11 normally do).
* **macOS** (11 or newer): the app has only an ad-hoc signature, so on
  first open macOS refuses it; right-click the app → *Open*, or remove
  the download's quarantine: `xattr -cr "/Applications/web888 desktop.app"`.
* **Linux:** `sudo apt install ./web888-desktop_*.deb` (needs
  WebKitGTK 4.1: Debian 12, Ubuntu 22.04 or newer).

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

`WEB888_SMOKE_CLICK` takes steps 1 s apart from 3 s in, separated by `|`:
`=VALUE` chooses that option in a select, other text presses that button
(`"=wwv:10000|Calibrate on"`); the calibration panel's text is printed too.

### Debugging

`WEB888_DEBUG=kiwi` prints the KiwiSDR sessions' steps on stderr (connects,
the Kiwi's messages, how each ended).

## Licence

GPL-3.0-or-later (`COPYING`): the app links web888-ng's GPL crates.
On Linux and macOS it also links hfcast's VOACAP port (Apache-2.0,
`NOTICE-hfcast.md`) for the calibration's sky-wave modes.
