// SPDX-License-Identifier: GPL-3.0-or-later
// The app's page into dist/ (tauri.conf.json's frontendDist), built from
// web888-ng's UI in ../server (a checkout at the commit in server.rev,
// with `pnpm install` done in server/ui): tdoa.js (ui/main.ts: the TDoA
// page with the native socket and engine), worklet.js (audio), the
// page's HTML as index.html, style.css, the map's world and the
// translations.
import * as esbuild from "esbuild";
import { execFileSync } from "node:child_process";
import { copyFile, mkdir, rm } from "node:fs/promises";
import { resolve } from "node:path";

const server = resolve("../server/ui");
const out = resolve("dist");
await rm(out, { recursive: true, force: true });
await mkdir(`${out}/map`, { recursive: true });

await esbuild.build({
  entryPoints: { tdoa: "ui/main.ts", worklet: `${server}/src/audio/worklet.ts` },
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
await copyFile(`${server}/src/tdoa.html`, `${out}/index.html`);
await copyFile(`${server}/src/style.css`, `${out}/style.css`);
await copyFile(`${server}/node_modules/world-atlas/countries-50m.json`, `${out}/map/countries-50m.json`);
execFileSync(process.execPath, ["scripts/i18n.mjs", "compile", out], { cwd: server, stdio: "inherit" });
