// SPDX-License-Identifier: GPL-3.0-or-later
// Swaps the page's WebSocket and its TDoA worker for the app's native
// ones, and gives it what the browser around a page does: downloads, the
// link's copy, its language for the menus. The first import of each page
// (tdoa.ts, receiver.ts, start.tsx): ES modules run in import order.

import { NativeSocket } from "./native-socket.ts";
import { NativeWorker } from "./native-engine.ts";
import { installDownloads } from "./downloads.ts";
import { toast } from "./toast.ts";
import { tr } from "./texts.ts";
import { invoke } from "@tauri-apps/api/core";
import type { SkyMode } from "../../server/ui/src/tdoa/core.ts";

const BrowserWorker = globalThis.Worker;

class AppWorker {
  constructor(url: string | URL, opts?: WorkerOptions) {
    // only the engine's worker; any other worker as the browser runs it
    if (String(url).endsWith("tdoa-worker.js")) return new NativeWorker(url, opts) as unknown as AppWorker;
    return new BrowserWorker(url, opts) as unknown as AppWorker;
  }
}

/** The calibration's sky-wave modes, computed here (src-tauri/src/sky.rs;
 * an error on Windows, and the page goes without). */
const web888SkyModes = (from: [number, number], to: [number, number], mhz: number, t: number): Promise<SkyMode[][]> => invoke("sky_modes", { from, to, mhz, t });

// web888Native: the page offers what only the app can reach (KiwiSDRs)
Object.assign(globalThis, { WebSocket: NativeSocket, Worker: AppWorker, web888Native: true, web888SkyModes });

installDownloads();

// links out of the window: a page elsewhere in the system's browser, the
// TDoA page in its own window
document.addEventListener("click", (e) => {
  const a = (e.target as Element | null)?.closest?.('a[target="_blank"]') as HTMLAnchorElement | null;
  if (!a || e.defaultPrevented) return;
  e.preventDefault();
  void invoke("open_link", { url: a.href });
});

/** For the menu (src-tauri/src/windows.rs). */
const web888App = {
  copy(text: string): void {
    navigator.clipboard.writeText(text).then(
      () => toast(tr("Link copied: {link}", { link: text })),
      () => toast(text), // to copy by hand
    );
  },
};
Object.assign(globalThis, { web888App });

// the menus speak the page's language (the page sets the document's once
// it has its catalogue)
const lang = () => void invoke("set_lang", { lang: document.documentElement.lang || "en" });
new MutationObserver(lang).observe(document.documentElement, { attributes: true, attributeFilter: ["lang"] });
