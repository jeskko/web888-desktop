// SPDX-License-Identifier: GPL-3.0-or-later
// The app's pages into dist/ (built into the app, served by
// src-tauri/src/pages.rs): the start page (index.html, start.js), and
// web888-ng's UI from ../server (a checkout at the commit in server.rev,
// with `pnpm install` done in server/ui and its WebAssembly built,
// scripts/build-wasm.sh): the receiver's page as receiver.html and app.js
// (ui/receiver.ts) with the decoders' workers, and the TDoA page
// (tdoa.html, ui/tdoa.ts), each with the browser's parts swapped for the
// app's (ui/install.ts); style.css with the app's own, the map's world and
// the translations.
import * as esbuild from "esbuild";
import { execFileSync } from "node:child_process";
import { copyFile, mkdir, readdir, readFile, rm, writeFile } from "node:fs/promises";
import { resolve } from "node:path";

const server = resolve("../server/ui");
const out = resolve("dist");
await rm(out, { recursive: true, force: true });
await mkdir(`${out}/map`, { recursive: true });

// the decoders' workers, as the page names them: "cw-worker.js" is
// src/cw/worker.ts (the TDoA engine's is native)
const workers = {};
for (const d of await readdir(`${server}/src`, { withFileTypes: true })) {
  if (!d.isDirectory() || d.name === "tdoa") continue;
  if ((await readdir(`${server}/src/${d.name}`)).includes("worker.ts")) workers[`${d.name}-worker`] = `${server}/src/${d.name}/worker.ts`;
}

await esbuild.build({
  entryPoints: { start: "ui/start.tsx", app: "ui/receiver.ts", tdoa: "ui/tdoa.ts", worklet: `${server}/src/audio/worklet.ts`, ...workers },
  outdir: out,
  bundle: true,
  format: "esm",
  target: "es2022",
  jsx: "automatic",
  jsxImportSource: "preact",
  minify: true,
  legalComments: "eof",
  logLevel: "info",
  // the page's own packages (preact, d3-geo …) from server/ui
  nodePaths: [`${server}/node_modules`],
});
await copyFile("ui/index.html", `${out}/index.html`);
await copyFile(`${server}/src/index.html`, `${out}/receiver.html`);
await copyFile(`${server}/src/tdoa.html`, `${out}/tdoa.html`);
await writeFile(`${out}/style.css`, (await readFile(`${server}/src/style.css`, "utf8")) + (await readFile("ui/app.css", "utf8")));
for (const res of ["110m", "50m"]) await copyFile(`${server}/node_modules/world-atlas/countries-${res}.json`, `${out}/map/countries-${res}.json`);

// the WebAssembly every worker fetches, and the audio's (opus, nr with its
// weights); without one its decoder doesn't work: not a build to ship
const used = new Set(["opus.wasm", "nr.wasm"]);
for (const w of Object.values(workers)) for (const m of (await readFile(w, "utf8")).matchAll(/fetch\("(\w+\.wasm)"\)/g)) used.add(m[1]);
for (const f of used) await copyFile(`${server}/wasm/${f}`, `${out}/${f}`);
await copyFile(`${server}/../crates/nr/model/nrgen.bin`, `${out}/nrgen.bin`);
execFileSync(process.execPath, ["scripts/i18n.mjs", "compile", out], { cwd: server, stdio: "inherit" });
