// SPDX-License-Identifier: GPL-3.0-or-later
// Swaps the page's WebSocket and its TDoA worker for the app's native
// ones (see main.ts).

import { NativeSocket } from "./native-socket.ts";
import { NativeWorker } from "./native-engine.ts";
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
