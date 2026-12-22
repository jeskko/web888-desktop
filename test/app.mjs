// SPDX-License-Identifier: GPL-3.0-or-later
// The app against two receivers it starts itself: one open, one with
// passwords. What a listener and an owner do in a browser, done here:
// opening by address, listening, every panel and decoder, recordings and
// pictures to the Downloads folder, login, the admin pages, a certificate
// of the receiver's own, several windows, links; and the MCP endpoint.
//
//   WEB888D=../server/target/release/web888d xvfb-run -a -s "-screen 0 1600x1100x24" node test/app.mjs [PART]
//
// PART: listen, owner, links or mcp (default all, one after another; they may
// run at the same time). SHOTS=DIR keeps screenshots (ImageMagick).
// CLAUDE=PATH: Claude Code connects to the MCP endpoint too.
import { execFileSync, spawn } from "node:child_process";
import { mkdtemp, readFile, readdir, rm, stat, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { App, sleep } from "./drive.mjs";
import { CENTRE, RATE, scene } from "./scene.mjs";

const WEB888D = process.env.WEB888D ?? "../server/target/release/web888d";
const ADMIN = "admin password 1";
const LISTENER = "listener password";

const freePort = () =>
  new Promise((done) => {
    const s = createServer().listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => done(port));
    });
  });

const cleanup = [];

/** A receiver of our own: its port. */
async function receiver(passwords) {
  const dir = await mkdtemp(join(tmpdir(), "web888d-"));
  const conf = join(dir, "web888d.toml");
  // nothing asked of others' servers
  await writeFile(conf, "[dxspots]\nenabled = false\n[update]\nenabled = false\n[propagation]\nfetch = false\n");
  if (passwords) {
    execFileSync(WEB888D, ["passwd", "--config", conf], { input: `${ADMIN}\n${ADMIN}\n` });
    execFileSync(WEB888D, ["passwd", "--config", conf, "--listener"], { input: `${LISTENER}\n${LISTENER}\n` });
  }
  const port = await freePort();
  const iq = join(dir, "scene.cs8");
  await scene(iq);
  const source = ["--backend", "iq", "--iq", `file:${iq}`, "--iq-freq", String(CENTRE), "--iq-rate", String(RATE), "--iq-loop"];
  const child = spawn(WEB888D, ["serve", "--config", conf, ...source, "--no-hpsdr", "--http", `127.0.0.1:${port}`, "--state-dir", dir], { stdio: "ignore" });
  process.on("exit", () => child.kill());
  cleanup.push(async () => {
    child.kill();
    await rm(dir, { recursive: true, force: true });
  });
  for (let k = 0; k < 100; k++) {
    if (await fetch(`http://127.0.0.1:${port}/api/version`).then((r) => r.ok, () => false)) return port;
    await sleep(100);
  }
  throw new Error("web888d didn't start");
}

let failed = 0;
let count = 0;
function check(what, ok, more = "") {
  count++;
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${what}${more === "" ? "" : `: ${more}`}`);
}

const shot = (name) => process.env.SHOTS && execFileSync("import", ["-window", "root", join(process.env.SHOTS, `${name}.png`)]);

/** Opens a receiver from the start page by what the user types. */
async function openRx(app, address, window) {
  await app.until("start", `!!document.querySelector(".start-add input")`);
  await app.fill("start", ".start-add input", address);
  await app.until("start", `!document.querySelector(".start-add button").disabled`);
  await app.js("start", `(document.querySelector(".start-add button").click(), 1)`);
  if (!window) return;
  await app.until(window, `document.readyState === "complete"`);
  await app.js(window, `(window.errs = [], addEventListener("error", (e) => errs.push(e.message)), addEventListener("unhandledrejection", (e) => errs.push(String(e.reason))), 1)`);
}

/** The newest download once it's whole. */
async function download(app, like, ms = 10000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const f = (await readdir(app.downloads)).find((n) => like.test(n));
    if (f && (await app.js("rx-1", `[...document.querySelectorAll(".app-toast")].some((t) => t.textContent.includes(${JSON.stringify(f)}))`))) {
      return { name: f, size: (await stat(join(app.downloads, f))).size, data: await readFile(join(app.downloads, f)) };
    }
    await sleep(100);
  }
  const said = await app.js("rx-1", `document.querySelector(".app-toast")?.textContent ?? ""`);
  return { name: `none (${said})`, size: 0, data: Buffer.alloc(0) };
}

async function listen(app) {
  const port = await receiver(false);
  await openRx(app, `http://127.0.0.1:${port}/#f=7018&m=usb&z=256&c=7018`, "rx-1");
  await app.until("rx-1", `!!document.querySelector("button.start")`);
  check("the address's frequency and mode", await app.until("rx-1", `document.title.startsWith("7 018.000 kHz USB")`));
  await app.js("rx-1", `(document.querySelector("button.start").click(), 1)`);
  await sleep(4000);
  const foot = await app.js("rx-1", `document.querySelector("footer").innerText.replace(/\\s+/g, " ")`);
  check("connected, audio in Opus", /open/.test(foot) && /opus \d/.test(foot), foot.slice(-170));
  check("the audio plays in its own thread", await app.js("rx-1", `isSecureContext && !!window.AudioWorkletNode && !document.querySelector(".overlay")`));

  // every panel and decoder: on, no error, off
  await app.js("rx-1", `(document.querySelector("button.decoders").click(), 1)`);
  const decs = await app.until("rx-1", `[...document.querySelectorAll("[data-dec]")].map((x) => x.dataset.dec).join("|")`);
  const all = decs.split("|");
  check("the panels are all there", all.length >= 13, decs);
  const worker = await app.js("rx-1", `(window.wk = {}, window.W0 = Worker, window.Worker = class { constructor(u, o) { const w = new W0(u, o); wk[u] = "started"; w.addEventListener("message", (e) => (wk[u] = e.data?.error ? "error: " + e.data.error : "answers")); w.addEventListener("error", (e) => (wk[u] = "error: " + (e.message ?? "?"))); return w; } }, 1)`);
  check("workers watched", worker === 1);
  for (const d of all) await app.js("rx-1", `(document.querySelector('[data-dec="${d}"]').click(), 1)`);
  await sleep(6000);
  const wk = await app.js("rx-1", "wk");
  // the image and DGPS decoders have nothing to say about this signal
  for (const [w, how] of Object.entries(wk)) check(`${w}`, !how.startsWith("error"), how);
  // (fax, SSTV and time codes wait for a mode or station of theirs: their
  // workers by hand)
  for (const w of ["img", "timecode"]) await app.js("rx-1", `(new Worker("${w}-worker.js", { type: "module" }).postMessage({ reset: true }), 1)`);
  await sleep(1000);
  const more = await app.js("rx-1", "wk");
  check("every decoder's worker started", Object.keys(more).length === 11 && !Object.values(more).some((h) => h.startsWith("error")), JSON.stringify(more));
  shot("panels");
  const got = await app.until("rx-1", `[...document.querySelectorAll("aside.cw td.msg")].map((x) => x.textContent).find((x) => /CQ DE N0CALL/.test(x))`, 35000, "CW text").catch((e) => String(e));
  check("CW decoded", /CQ DE N0CALL/.test(got), got.slice(0, 80));
  for (const d of all) await app.js("rx-1", `(document.querySelector('[data-dec="${d}"]').click(), 1)`);
  await app.js("rx-1", `(document.querySelector("button.decoders").click(), 1)`);

  // files to the Downloads folder
  await app.press("rx-1", "PNG");
  const png = await download(app, /\.png$/);
  check("the waterfall's picture is saved", png.size > 10000 && png.data.subarray(1, 4).toString() === "PNG", `${png.name}, ${png.size} bytes`);
  for (const [kind, like] of [["Audio", /\.wav$/], ["IQ", /iq.*\.(wav|sigmf|tar|cs16|cf32)$/i]]) {
    await app.js("rx-1", `([...document.querySelectorAll("button")].find((b) => b.textContent.startsWith("Rec")).click(), 1)`);
    await sleep(200);
    if (kind === "IQ") await app.press("rx-1", "IQ").catch(() => {});
    await app.js("rx-1", `(([...document.querySelectorAll(".rec-ctl .seg button")].find((b) => b.textContent.trim() === "${kind}"))?.click(), 1)`);
    await sleep(200);
    const start = await app.js("rx-1", `(() => { const b = [...document.querySelectorAll(".rec-ctl .pop-box button")].filter((x) => !x.closest(".seg")).pop(); b?.click(); return b?.textContent ?? document.querySelector(".rec-ctl")?.innerText; })()`);
    await sleep(3000);
    const stop = await app.js("rx-1", `(() => { const b = document.querySelector("button.iqrec.on"); b?.click(); return b?.textContent; })()`);
    const f = await download(app, like);
    check(`${kind} recording is saved`, f.size > 20000 && f.data.length === f.size, `${start} / ${stop}: ${f.name}, ${f.size} bytes`);
  }
  const errs = await app.js("rx-1", "errs");
  check("no errors in the page", errs.length === 0, errs.join("; "));
}

async function owner(app) {
  const port = await receiver(true);
  // bare: found without saying http or https
  await openRx(app, `127.0.0.1:${port}`, "rx-1");
  await app.until("rx-1", `!!document.querySelector("form.login")`);
  const login = async (pw) => {
    await app.fill("rx-1", "form.login input", pw);
    await sleep(100);
    await app.js("rx-1", `(document.querySelector("form.login button").click(), 1)`);
  };
  await login("wrong");
  check("a wrong password is refused", !!(await app.until("rx-1", `document.querySelector("form.login .warn")?.textContent`)));
  await login(LISTENER);
  check("the listener's password lets in", await app.until("rx-1", `!!document.querySelector("button.start")`));
  await app.menu("reload", "rx-1");
  await sleep(1000);
  check("still logged in after a reload", await app.until("rx-1", `!!document.querySelector("button.start") && !document.querySelector("form.login")`));
  const kept = JSON.parse(await readFile(join(app.conf, "receivers.json"), "utf8"));
  check("the login is kept, not the password", Object.keys(kept.receivers[0].cookies).length === 1 && !JSON.stringify(kept).includes(LISTENER));

  await app.js("rx-1", `(document.querySelector('a[href="#/admin"]').click(), 1)`);
  await app.until("rx-1", `!!document.querySelector(".admin-login input")`);
  await app.fill("rx-1", ".admin-login input", ADMIN);
  await sleep(100);
  await app.js("rx-1", `(document.querySelector(".admin-login button").click(), 1)`);
  const tabs = await app.until("rx-1", `[...document.querySelectorAll("nav button")].map((b) => b.textContent).join("|")`);
  check("the admin pages open", tabs.split("|").length >= 5, tabs);
  for (const n of tabs.split("|").keys()) {
    await app.js("rx-1", `(document.querySelectorAll("nav button")[${n}].click(), 1)`);
    await sleep(700);
    const bad = await app.js("rx-1", `[...document.querySelectorAll(".warn, .bad")].map((e) => e.textContent).join(" | ").slice(0, 200)`);
    const size = await app.js("rx-1", `document.querySelector("#app").innerText.length`);
    check(`  ${tabs.split("|")[n]}`, size > 100, bad);
  }
  shot("admin");
  await app.js("rx-1", `(location.hash = "#/admin/config", 1)`);
  await app.until("rx-1", `!!document.querySelector('a[href$="api/admin/backup"]')`);
  await app.js("rx-1", `(document.querySelector('a[href$="api/admin/backup"]').click(), 1)`);
  const b = await download(app, /\.json$/);
  check("the settings' backup is saved", b.size > 500 && b.data[0] === 0x7b, `${b.name}, ${b.size} bytes`);
  // a change with a body and the login's cookie
  await app.js("rx-1", `((async () => {
    const c = await (await fetch("api/admin/config")).json();
    const now = c.file;
    now.station.callsign = "N0CALL";
    const r = await fetch("api/admin/config", { method: "PUT", headers: { "Content-Type": "application/json" }, body: JSON.stringify(now) });
    window.put = r.status + " " + (await r.text()).slice(0, 80) + " " + (await (await fetch("api/info")).json()).callsign;
  })().catch((e) => (window.put = String(e))), 1)`);
  const put = await app.until("rx-1", "window.put");
  check("a configuration is written", put.startsWith("200") && put.endsWith("N0CALL"), put);
  const head = await app.js("rx-1", `(fetch("api/admin/config").then((r) => (window.csp = r.headers.get("content-security-policy"))), 1)`).then(() => app.until("rx-1", "window.csp"));
  check("a receiver's answer can't run as a page", head.includes("sandbox"), head);
}

async function links(app) {
  const port = await receiver(false);
  // its own certificate: asked once, then taken
  await openRx(app, `https://127.0.0.1:${port}`);
  const asked = await app.until("start", `document.querySelector(".start-ask")?.textContent`);
  check("an unknown certificate is asked about", /[0-9a-f]{64}/.test(asked));
  await sleep(300);
  shot("certificate");
  await app.press("start", "Trust this certificate");
  await app.until("rx-1", `!!document.querySelector("button.start")`);
  check("the trusted certificate is taken", (await app.js("rx-1", `document.querySelector("footer").innerText`)).includes("open"));
  await app.until("start", `!!document.querySelector(".dot.up")`);
  await sleep(300);
  const row = await app.js("start", `document.querySelector(".start-list li").innerText.replace(/\\s+/g, " ")`);
  check("the list says how it is", /web888d \d/.test(row) && /listeners: \d/.test(row), row);

  await app.menu("again", "rx-1");
  await app.until("rx-1-2", `!!document.querySelector("button.start")`);
  const sessions = async () => (await fetch(`http://127.0.0.1:${port}/api/status`).then((r) => r.json())).sessions;
  check("another window: another session", (await sessions()) === 2, await sessions());
  await app.menu("reload", "rx-1");
  await sleep(1500);
  await app.until("rx-1", `!!document.querySelector("button.start")`);
  check("a reload ends the page's own session only", (await sessions()) === 2, await sessions());
  await app.menu("close", "rx-1-2");
  await sleep(1000);
  check("a closed window's session ends", (await sessions()) === 1, `${await sessions()}, ${await app.windows()}`);

  await app.js("rx-1", `(document.body.insertAdjacentHTML("beforeend", '<a id="x1" target="_blank" href="https://example.org/a">x</a><a id="x2" href="https://example.org/b">y</a><a id="x3" target="_blank" href="file:///etc/passwd">z</a>'), ["x1", "x2", "x3"].forEach((i) => document.getElementById(i).click()), 1)`);
  await app.menu("browser", "rx-1");
  await sleep(1500);
  const opened = (await readFile(app.opened, "utf8")).trim().split("\n");
  check("links out go to the browser", opened.includes("https://example.org/a") && opened.includes("https://example.org/b"), opened.join(" "));
  check("... and the receiver's own address", opened.some((o) => o.startsWith(`https://127.0.0.1:${port}/#f=`)));
  check("... web pages only", !opened.some((o) => o.startsWith("file")));
  check("the window stays on its page", (await app.js("rx-1", "location.pathname")) === "/rx/1/");
  await app.menu("link", "rx-1");
  const said = await app.until("rx-1", `document.querySelector(".app-toast")?.textContent`);
  check("the link to share", said.includes(`https://127.0.0.1:${port}/#f=`), said);
  await app.menu("in", "rx-1");
  // the TDoA page as the map's link opens it, with the app's receivers
  await app.js("rx-1", `(document.body.insertAdjacentHTML("beforeend", '<a id="x4" target="_blank" href="tdoa.html?hz=7100000&mode=usb">t</a>'), document.getElementById("x4").click(), 1)`);
  await app.until("tdoa", `!!document.querySelector(".tdoa-rx tbody tr")`);
  check("the TDoA page opens", (await app.windows()).join() === "rx-1,start,tdoa", await app.windows());
  const tdoa = await app.until("tdoa", `(() => { const r = document.querySelector(".tdoa-rx tbody tr"); const s = r.children[7]?.textContent ?? ""; return /connect|^$/i.test(s) ? "" : r.children[3].textContent + " " + s; })()`);
  check("... with the app's receiver and its certificate", tdoa.startsWith(`https://127.0.0.1:${port}`) && !/reach/.test(tdoa), tdoa);
  shot("tdoa");

  // in another language: the pages' and the app's own texts
  await app.js("start", `(localStorage.setItem("web888.lang", "fi"), location.reload(), 1)`);
  await app.until("start", `document.querySelector("h1")?.textContent === "Vastaanottimet"`);
  check("the start page in Finnish", true);
  await sleep(500);
  shot("start-fi");

  await app.js("start", `(window.confirm = () => true, [...document.querySelectorAll(".start-list button")].find((b) => b.textContent === "Poista").click(), 1)`);
  await sleep(1000);
  check("removed: gone from the list, its window closed", (await app.windows()).join() === "start,tdoa" && (await app.js("start", `document.querySelectorAll(".start-list li").length`)) === 0, await app.windows());
}

async function mcp(app) {
  const port = await receiver(false);
  const priv = await receiver(true);
  await openRx(app, `http://127.0.0.1:${port}`);
  await app.until("start", `document.querySelectorAll(".start-list li").length === 1`);
  await app.menu("close", "rx-1");
  const conf = join(app.conf, "mcp.json");
  const url = `http://127.0.0.1:${app.mcpPort}/mcp`;
  check("off until turned on", (await fetch(url, { method: "POST" }).catch(() => null)) === null);
  await app.until("start", `!!document.querySelector(".start-mcp input")`);
  await app.js("start", `(document.querySelector(".start-mcp input").click(), 1)`);
  await app.until("start", `!!document.querySelector(".start-mcp code")`);
  shot("start-mcp");
  let { token } = JSON.parse(await readFile(conf, "utf8"));
  check("its settings are the user's only", ((await stat(conf)).mode & 0o777) === 0o600);

  let n = 0;
  /** One request in a protocol revision: the newest needs no handshake. */
  const rpc = async (method, params = {}, { version = "2026-07-28", key = token, headers = {} } = {}) => {
    const now = version === "2026-07-28";
    const meta = { "io.modelcontextprotocol/protocolVersion": version, "io.modelcontextprotocol/clientCapabilities": {}, "io.modelcontextprotocol/clientInfo": { name: "test", version: "1" } };
    const r = await fetch(url, {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json, text/event-stream", Authorization: `Bearer ${key}`, "MCP-Protocol-Version": version, ...(now ? { "Mcp-Method": method, ...(params.name ? { "Mcp-Name": params.name } : {}) } : {}), ...headers },
      body: JSON.stringify({ jsonrpc: "2.0", id: ++n, method, params: now ? { ...params, _meta: meta } : params }),
    });
    const text = await r.text();
    const data = /^data: (\{.*)$/m.exec(text)?.[1] ?? text;
    let body;
    try {
      body = JSON.parse(data);
    } catch {
      body = text;
    }
    return { status: r.status, body };
  };
  const call = async (name, args = {}, how) => {
    const { status, body } = await rpc("tools/call", { name, arguments: args }, how);
    const c = body?.result?.content?.[0];
    if (!c) return { failed: true, value: `${status} ${JSON.stringify(body).slice(0, 200)}` };
    if (c.type === "image") return { failed: false, image: Buffer.from(c.data, "base64") };
    let value = c.text;
    try {
      value = JSON.parse(c.text);
    } catch {
      // an error's words
    }
    return { failed: !!body.result.isError, value };
  };

  check("no token: refused", (await rpc("tools/list", {}, { key: "wrong" })).status === 401);
  check("a web page: refused", (await rpc("tools/list", {}, { headers: { Origin: `http://127.0.0.1:${app.mcpPort}` } })).status === 403);
  const d = await rpc("server/discover");
  check("the 2026-07-28 revision", d.body.result?.supportedVersions?.includes("2026-07-28"), JSON.stringify(d.body).slice(0, 120));
  const init = await rpc("initialize", { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "old", version: "1" } }, { version: "2025-06-18" });
  check("the older revisions' handshake", init.body.result?.protocolVersion === "2025-06-18" && init.body.result.serverInfo.name === "web888-desktop", JSON.stringify(init.body.result?.serverInfo));
  const tools = (await rpc("tools/list")).body.result.tools;
  check("the tools", tools.length === 12 && tools.every((x) => x.description && x.inputSchema), tools.map((x) => x.name).join(" "));
  check("... for older clients too", (await rpc("tools/list", {}, { version: "2025-06-18" })).body.result?.tools.length === 12);

  const list = await call("list_receivers");
  check("list_receivers", list.value[0]?.answers === true && list.value[0].window_open === false, JSON.stringify(list.value));
  check("receiver_info", (await call("receiver_info")).value.server?.startsWith("web888d"));
  const spots = (await call("get_spots", { minutes: 60, limit: 1 })).value;
  check("get_spots", Array.isArray(spots.spots) && spots.spots.length <= 1 && typeof spots.older_left_out === "boolean", JSON.stringify(spots).slice(0, 200));
  const labels = await call("get_labels", { from_khz: 7000, to_khz: 7300 });
  check("get_labels", labels.value.count > 5, `${labels.value.count}`);
  const prop = await call("get_propagation");
  check("get_propagation", !prop.failed && "paths" in prop.value, JSON.stringify(prop.value).slice(0, 100));

  // the window opens by itself
  const st = await call("tune", { khz: 7018, mode: "USB", span_khz: 100 });
  check("tune opens the window and tunes", st.value.khz === 7018 && st.value.mode === "usb", JSON.stringify(st.value));
  const [lo, hi] = st.value.waterfall_khz ?? [];
  check("... the view as wide as asked", hi - lo >= 100 && hi - lo < 250 && lo < 7018 && hi > 7018, `${lo} to ${hi}`);
  const seen = await app.until("rx-1", `document.title.startsWith("7 018.000 kHz USB") && document.querySelector(".app-toast")?.textContent`);
  check("... and the user sees it", /MCP/.test(seen), seen);
  const out = await call("tune", { khz: 99000 });
  check("out of range: said, not done", out.failed && /covers/.test(out.value), out.value);
  check("a mode there isn't", (await call("tune", { mode: "fm" })).failed);
  const sig = await call("find_signals", { seconds: 2 });
  check("find_signals", !sig.failed && sig.value.noise_floor_dbfs < -50 && sig.value.averaged_lines > 5, JSON.stringify({ ...sig.value, signals: sig.value.signals?.slice(0, 3) }));
  const at = (k) => sig.value.signals?.some((x) => Math.abs(x.khz - k) < 0.05);
  check("... the station and the carrier", at(7018.5) && at(7050), sig.value.signals?.map((x) => x.khz).join(" "));
  const pic = await call("get_waterfall");
  check("get_waterfall: a picture", pic.image?.[0] === 0xff && pic.image.length > 5000, `${pic.image?.length} bytes ${pic.value ?? ""}`);
  if (process.env.SHOTS && pic.image) await writeFile(join(process.env.SHOTS, "mcp-waterfall.jpg"), pic.image);
  check("set_decoder", (await call("set_decoder", { name: "cw", on: true })).value.decoders_on?.includes("cw"));
  const rec = await call("record_audio", { seconds: 6 });
  const wav = rec.failed ? null : await readFile(rec.value.file);
  check("record_audio", wav?.subarray(0, 4).toString() === "RIFF" && wav.length > 100000, `${JSON.stringify(rec.value).slice(0, 120)} ${wav?.length}`);
  let dec;
  for (let k = 0; k < 15; k++) {
    dec = await call("get_decodes", { name: "cw" });
    if (dec.value.decodes?.some((x) => /CQ DE N0CALL/.test(x.text))) break;
    await sleep(2000);
  }
  check("get_decodes", dec.value.on === true && dec.value.decodes.some((x) => /CQ DE N0CALL/.test(x.text) && Math.abs(x.khz - 7018.5) < 0.05), JSON.stringify(dec.value).slice(0, 200));
  const cw = dec.value.decodes.find((x) => /CQ DE N0CALL/.test(x.text)) ?? {};
  check("... with its speed and SNR", Math.abs(cw.wpm - 22) <= 1 && cw.snr > 15, `${cw.wpm} WPM, ${cw.snr} dB`);
  check("ft8 and off again", (await call("set_decoder", { name: "ft8", on: true })).value.decoders_on?.includes("ft8") && !(await call("set_decoder", { name: "ft8", on: false })).value.decoders_on.includes("ft8"));

  // a receiver with a password: words the model can pass on
  await openRx(app, `http://127.0.0.1:${priv}`);
  await app.until("start", `document.querySelectorAll(".start-list li").length === 2`);
  const which = await call("get_state");
  check("two receivers: which one?", which.failed && /which receiver/.test(which.value), which.value);
  const locked = await call("get_state", { receiver: String(priv) });
  check("a password needed: said", locked.failed && /password/.test(locked.value), locked.value);
  check("... for its API too", /password/.test((await call("get_spots", { receiver: String(priv) })).value));

  if (process.env.CLAUDE) {
    // the command the start page copies, by Claude Code itself (settings of
    // its own; it only connects)
    const env = { ...process.env, HOME: app.home, CLAUDE_CONFIG_DIR: join(app.home, "claude") };
    const claude = (...a) => execFileSync(process.env.CLAUDE, ["mcp", ...a], { env, cwd: app.home, encoding: "utf8", timeout: 20000 });
    claude("add", "--transport", "http", "web888", url, "--header", `Authorization: Bearer ${token}`);
    const said = claude("list");
    check("Claude Code connects", /web888.*Connected/i.test(said), said.trim().split("\n").pop());
  }

  await app.js("start", `(window.confirm = () => true, [...document.querySelectorAll(".start-mcp button")].find((b) => b.textContent === "New token").click(), 1)`);
  await sleep(1000);
  check("a new token shuts the old one out", (await rpc("tools/list")).status === 401);
  token = JSON.parse(await readFile(conf, "utf8")).token;
  check("... and lets the new one in", (await rpc("tools/list")).status === 200);
  await app.js("start", `(document.querySelector(".start-mcp input").click(), 1)`);
  await sleep(1000);
  check("off again: nothing answers", (await fetch(url, { method: "POST" }).catch(() => null)) === null);
}

const parts = { listen, owner, links, mcp };
const only = process.argv[2];
for (const [name, part] of Object.entries(parts)) {
  if (only && only !== name) continue;
  const app = await App.start();
  try {
    await part(app);
  } catch (e) {
    check(name, false, e.message);
    shot(`failed-${name}`);
  }
  await app.stop();
}
for (const c of cleanup) await c();
console.log(failed ? `${failed} of ${count} checks failed` : `all ${count} checks passed`);
process.exit(failed ? 1 : 0);
