// SPDX-License-Identifier: GPL-3.0-or-later
// Runs a debug build of the app and drives its windows (the other end of
// src-tauri/src/drive.rs): with folders of its own, so the user's
// receivers and settings aren't touched (but on Windows, where a program
// can't be told of other folders: only for CI there). Used by the tests in this folder;
// run them under `xvfb-run -a -s "-screen 0 1600x1100x24"` for no window.
import { spawn } from "node:child_process";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { connect, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const freePort = () =>
  new Promise((done) => {
    const s = createServer().listen(0, "127.0.0.1", () => {
      const { port } = s.address();
      s.close(() => done(port));
    });
  });

export class App {
  static async start(env = {}) {
    const a = new App();
    a.home = await mkdtemp(join(tmpdir(), "web888-desktop-"));
    a.downloads = join(a.home, "Downloads");
    await mkdir(a.downloads);
    await mkdir(join(a.home, "config"));
    await writeFile(join(a.home, "config/user-dirs.dirs"), 'XDG_DOWNLOAD_DIR="$HOME/Downloads"\n');
    // the MCP endpoint on a port of its own, not the user's app's
    a.conf = join(a.home, "config/io.github.jeskko.web888desktop");
    a.mcpPort = await freePort();
    await mkdir(a.conf);
    await writeFile(join(a.conf, "mcp.json"), JSON.stringify({ port: a.mcpPort }));
    // links to elsewhere: noted, not opened
    a.opened = join(a.home, "opened");
    await writeFile(a.opened, "");
    const bin = join(a.home, "bin");
    await mkdir(bin);
    await writeFile(join(bin, "xdg-open"), `#!/bin/sh\necho "$@" >> ${a.opened}\n`, { mode: 0o755 });
    const at = `127.0.0.1:${await freePort()}`;
    // on the X display it is given (xvfb-run's), not the user's Wayland one
    // and silent: GStreamer's sink that only keeps time, no sound server
    const linux = process.platform === "linux";
    const env0 = !linux ? { ...process.env } : { ...process.env, PATH: `${bin}:${process.env.PATH}`, GDK_BACKEND: "x11", GST_PLUGIN_FEATURE_RANK: "fakeaudiosink:MAX,pulsesink:NONE,pipewiresink:NONE,alsasink:NONE", PULSE_SERVER: "/nonexistent", NO_AT_BRIDGE: "1" };
    delete env0.WAYLAND_DISPLAY;
    a.child = spawn(process.env.WEB888_APP ?? "target/debug/web888-desktop", {
      stdio: ["ignore", "inherit", "inherit"],
      env: { ...env0, HOME: a.home, XDG_CONFIG_HOME: join(a.home, "config"), XDG_DATA_HOME: join(a.home, "data"), XDG_CACHE_HOME: join(a.home, "cache"), WEB888_DRIVE: at, ...env },
    });
    a.child.on("exit", (c) => (a.gone = c ?? "killed"));
    // no app is left behind when the test is stopped
    process.on("exit", () => a.gone === undefined && a.child.kill());
    for (const s of ["SIGTERM", "SIGINT"]) process.on(s, () => process.exit(1));
    for (let k = 0; ; k++) {
      if (a.gone !== undefined) throw new Error(`the app ended: ${a.gone}`);
      try {
        await a.connect(at);
        break;
      } catch (e) {
        // (a CI runner's session bus lets some services time out: 25 s)
        if (k > 400) throw e;
        await sleep(200);
      }
    }
    return a;
  }

  connect(at) {
    const [host, port] = at.split(":");
    return new Promise((done, fail) => {
      const c = connect(Number(port), host, () => {
        this.waiting = [];
        createInterface({ input: c }).on("line", (l) => this.waiting.shift()?.(JSON.parse(l)));
        this.sock = c;
        done();
      });
      c.on("error", fail);
    });
  }

  ask(m) {
    return new Promise((done) => {
      this.waiting.push(done);
      this.sock.write(`${JSON.stringify(m)}\n`);
    });
  }

  windows() {
    return this.ask({}).then((a) => a.value);
  }

  menu(item, window) {
    return this.ask({ menu: `${item}@${window}` });
  }

  /** Types into an input (a selector). */
  fill(window, sel, text) {
    return this.js(window, `(() => { const i = document.querySelector(${JSON.stringify(sel)}); i.value = ${JSON.stringify(text)}; i.dispatchEvent(new Event("input", { bubbles: true })); return true; })()`);
  }

  /** An expression's value in a window. */
  async js(window, js) {
    const a = await this.ask({ window, js });
    if ("error" in a) throw new Error(`${window}: ${a.error}: ${js.slice(0, 200)}`);
    return a.value;
  }

  /** Waits until an expression is true (its value). */
  async until(window, js, ms = 15000, what = js) {
    const end = Date.now() + ms;
    for (;;) {
      const v = await this.js(window, js).catch(() => null);
      if (v) return v;
      if (Date.now() > end) throw new Error(`${window}: not within ${ms} ms: ${what}`);
      await sleep(200);
    }
  }

  /** Presses the button (or link) with this text. */
  async press(window, text) {
    const js = `(() => { const b = [...document.querySelectorAll("button, a")].find((x) => x.textContent.trim() === ${JSON.stringify(text)} || x.title === ${JSON.stringify(text)}); b?.click(); return !!b; })()`;
    if (!(await this.js(window, js))) throw new Error(`${window}: no button "${text}"`);
  }

  async stop() {
    this.sock?.destroy();
    if (this.gone === undefined) {
      this.child.kill();
      await new Promise((r) => this.child.once("exit", r));
    }
    await rm(this.home, { recursive: true, force: true });
  }
}
