// SPDX-License-Identifier: GPL-3.0-or-later
// The app starts on this system and its web view can do what the pages
// need: CI runs it on Linux, Windows and macOS. The receiver is a stand-in
// that only says who it is and takes the page's WebSocket; what the app
// does with a real one is test/app.mjs's.
//
//   node test/smoke.mjs     (Linux: under xvfb-run)
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { App } from "./drive.mjs";

let failed = 0;
function check(what, ok, more = "") {
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${more === "" ? "" : `: ${more}`}`);
}

// the stand-in, and how its WebSocket was asked for
let upgrade;
const http = createServer((q, a) => {
  if (q.url.startsWith("/api/version")) {
    a.setHeader("Content-Type", "application/json");
    return a.end(JSON.stringify({ server: "web888d", version: "0.0.0" }));
  }
  a.statusCode = 404;
  a.end();
});
http.on("upgrade", (q, sock) => {
  upgrade = { url: q.url, origin: q.headers.origin };
  sock.on("error", () => {});
  const key = createHash("sha1").update(`${q.headers["sec-websocket-key"]}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest("base64");
  sock.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${key}\r\n\r\n`);
});
await new Promise((r) => http.listen(0, "127.0.0.1", r));
const address = `http://127.0.0.1:${http.address().port}/`;

const app = await App.start();
let done = false;
setTimeout(() => {
  if (!done) console.log("FAIL not done in 100 s");
  if (!done) process.exit(1);
}, 100_000).unref();
try {
  await app.until("start", `!!document.querySelector(".start-add input")`, 40_000);
  check("the start page", true, await app.js("start", "location.href + ' ' + navigator.userAgent"));

  await app.fill("start", ".start-add input", address);
  await app.until("start", `!document.querySelector(".start-add button").disabled`);
  await app.js("start", `(document.querySelector(".start-add button").click(), 1)`);
  await app.until("rx-1", `document.readyState === "complete" && !!document.querySelector("#app, body > *")`, 30_000);
  const at = await app.js("rx-1", "location.pathname");
  check("a receiver's window", at === "/rx/1/", at);
  for (const what of ["isSecureContext", "!!window.AudioWorkletNode", "!!window.WebAssembly", `!!document.createElement("canvas").getContext("2d")`]) check(what, (await app.js("rx-1", what)) === true);
  await app.js("rx-1", `(fetch("api/version").then((r) => r.json()).then((v) => (window.ver = v.version), (e) => (window.ver = String(e))), 1)`);
  const ver = await app.until("rx-1", "window.ver");
  check("the receiver's API through the app", ver === "0.0.0", ver);
  for (let k = 0; k < 50 && !upgrade; k++) await new Promise((r) => setTimeout(r, 200));
  check("the page's WebSocket through the app", upgrade?.url.startsWith("/ws") && upgrade.origin === undefined, JSON.stringify(upgrade));
  await app.js("rx-1", `(window.wk = "", (() => { const w = new Worker("cw-worker.js", { type: "module" }); w.onerror = (e) => (wk = "error: " + e.message); })(), fetch("cw.wasm").then((r) => WebAssembly.compileStreaming(r)).then(() => (window.wasm = "compiled"), (e) => (window.wasm = String(e))), 1)`);
  const wasm = await app.until("rx-1", "window.wasm");
  check("a decoder's WebAssembly", wasm === "compiled", wasm);
  check("... and its worker", (await app.js("rx-1", "wk")) === "", await app.js("rx-1", "wk"));

  await app.js("start", `(document.querySelector(".start-mcp input").click(), 1)`);
  const url = await app.until("start", `document.querySelector(".start-mcp code")?.textContent`);
  // the page doesn't show the token, it copies it
  await app.js("start", `(Object.defineProperty(navigator.clipboard, "writeText", { value: async (x) => void (window.copied = x) }), [...document.querySelectorAll(".start-mcp button")][1].click(), 1)`);
  const token = await app.until("start", "window.copied");
  const ask = (auth) =>
    fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json, text/event-stream", ...auth },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "smoke", version: "1" } } }),
    }).then((r) => r.status);
  check("the MCP endpoint, with its token", (await ask({ Authorization: `Bearer ${token}` })) === 200);
  check("... and not without", (await ask({})) === 401);
  await app.js("start", `(document.querySelector(".start-mcp input").click(), 1)`);
} catch (e) {
  check("the test ran to its end", false, String(e));
} finally {
  done = true;
  await app.stop().catch((e) => console.log(`(stopping: ${e.message})`));
  http.close();
}

// the MCP endpoint alone, without a display (on Linux with folders of its
// own; it needs its port free elsewhere)
const home = await mkdtemp(join(tmpdir(), "web888-alone-"));
const env = { ...process.env };
if (process.platform === "linux") Object.assign(env, { HOME: home, XDG_CONFIG_HOME: join(home, "config") });
for (const k of ["DISPLAY", "WAYLAND_DISPLAY"]) delete env[k];
const alone = spawn(process.env.WEB888_APP ?? "target/debug/web888-desktop", ["--background"], { env, stdio: ["ignore", "ignore", "pipe"] });
const over = new Promise((r) => alone.on("exit", r));
const said = await new Promise((r) => {
  let s = "";
  alone.stderr.on("data", (d) => /mcp\.json/.test((s += d)) && r(s));
  alone.on("exit", () => r(`it ended: ${s}`));
  setTimeout(() => r(`nothing in 20 s: ${s}`), 20_000).unref();
});
const where = /http:\S+/.exec(said)?.[0];
const status = where && (await fetch(where, { method: "POST" }).then((r) => r.status, String));
check("--background: the endpoint alone", status === 401, `${said.trim()} ${status}`);
alone.kill();
await over;
await rm(home, { recursive: true, force: true });
console.log(failed ? `${failed} failed` : "all passed");
process.exit(failed ? 1 : 0);
