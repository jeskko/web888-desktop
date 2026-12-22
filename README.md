# web888 desktop

A desktop companion for [web888](https://github.com/jeskko/web888-ng)
receivers: everything their web page does, for all your receivers in one
app, and what a browser can't do.

* **The whole receiver page**, each receiver in a window of its own:
  waterfall, audio, recording, every decoder, spots, map, propagation,
  and the owner's admin pages after logging in. It is web888-ng's own UI
  (`server/ui`), at the version the app was built with, not the
  receiver's: an older or newer receiver may lack something it shows.
* **A list of receivers** on the start page, with their state. Type an
  address as you would in a browser (`sdr.local`, `192.0.2.7:8073`,
  `https://rx.example.org/#f=7074`), or paste a link with a frequency.
  Logins are kept per receiver.
* **Certificates.** A receiver whose certificate nobody vouches for
  (its own, on a LAN) is asked about once, with the fingerprint; the app
  then accepts that certificate from that receiver only, and asks again
  if it changes.
* **Files** (recordings, pictures, logs, backups) go to the Downloads
  folder, never over an existing one.
* **Menus** for reloading, zoom, copying a link to what is tuned, and
  opening the same in the browser. The app is in English, Finnish,
  Swedish and German, as the receiver's page is set.
* **An MCP endpoint**, off by default, for AI programs (below).

And the **TDoA page** (locating a transmitter from the time differences
between GPS-timed receivers), which gains the most:

* **Any receiver.** The WebSockets are opened by the app, not the web
  view, so plain `ws://` receivers (units on a LAN) and KiwiSDRs work as
  well as `wss://` ones, and no receiver has to list the app in its
  `[web] allowed_origins`. Your receivers are offered from the list.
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

The pages are web888-ng's, unchanged: the app swaps in its own
WebSocket, engine worker and downloads before a page loads
(`ui/install.ts`), and passes the page's API requests to the receiver
(`src-tauri/src/pages.rs`). No page or script is ever loaded from a
receiver.

Built with [Tauri 2](https://tauri.app): Rust, and the system's web
view (WebKitGTK on Linux, WebView2 on Windows, WKWebView on macOS).

## MCP endpoint

The start page's *MCP endpoint* switch lets programs with a language
model on the same computer use the receivers through the
[Model Context Protocol](https://modelcontextprotocol.io) (Streamable
HTTP). For Claude Code, *Copy the command for Claude Code* gives:

```sh
claude mcp add --transport http web888 http://127.0.0.1:18889/mcp --header "Authorization: Bearer TOKEN"
```

| Tool | |
| --- | --- |
| `list_receivers`, `receiver_info` | the app's receivers and their state |
| `get_spots`, `get_labels`, `get_propagation` | what is heard, known stations, band conditions |
| `get_state`, `tune` | what a window is tuned to; frequency, mode, width of the view |
| `find_signals`, `get_waterfall` | the strongest signals in view; the waterfall as a picture |
| `set_decoder`, `get_decodes` | the page's decoders on and off, and their text |
| `record_audio` | a WAV file of what is heard, to the Downloads folder |

They act in the receiver's window (opened if it isn't), where you see
it, with your login there. There are no tools for the admin pages.
What stations send and spots say is other people's text: treat what a
program does with it accordingly.

It listens on this computer's loopback address only, needs the token,
and refuses requests from web pages. *New token* shuts the programs with
the old one out. Another port: `"port"` in `mcp.json` in the app's
configuration folder (Linux: `~/.config/io.github.jeskko.web888desktop`),
read when the app starts.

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
(cd server && scripts/build-wasm.sh)   # the decoders; Rust's wasm32-unknown-unknown target, or podman/docker
(cd server/ui && pnpm install)
cd web888-desktop
pnpm install
pnpm build:ui          # the pages into dist/
cargo run              # the app (debug)
pnpm tauri build       # installers in target/release/bundle/
```

Linux needs WebKitGTK 4.1 and GTK 3 development files (Debian/Ubuntu:
`libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev libsoup-3.0-dev`;
Arch: `webkit2gtk-4.1`).

### Tests

```sh
cargo test && pnpm check && pnpm test
cargo build            # the tests below run the debug build
xvfb-run -a -s "-screen 0 1600x1100x24" node test/smoke.mjs
WEB888D=../server/target/release/web888d \
  xvfb-run -a -s "-screen 0 1600x1100x24" node test/app.mjs [listen|owner|links|mcp]
```

`test/smoke.mjs` checks that the app starts and that the system's web
view can do what the pages need (CI: on all three systems).
`test/app.mjs` (Linux) starts receivers of its own with a generated
signal and uses the app as a listener and an owner would. Both drive the
windows through a debug build's `WEB888_DRIVE` (`src-tauri/src/drive.rs`),
on Linux with folders of their own and without sound.

### Debugging

`WEB888_DEBUG=kiwi` prints the KiwiSDR sessions' steps on stderr (connects,
the Kiwi's messages, how each ended).

## Licence

GPL-3.0-or-later (`COPYING`): the app links web888-ng's GPL crates.
On Linux and macOS it also links hfcast's VOACAP port (Apache-2.0,
`NOTICE-hfcast.md`) for the calibration's sky-wave modes.
