// SPDX-License-Identifier: GPL-3.0-or-later
// The TDoA page's engine worker (tdoa-worker.js), answered by the app's
// native engine (src-tauri/src/engine.rs) instead of WebAssembly. Same
// messages in (RunRequest) and out (RunReply).

import { invoke } from "@tauri-apps/api/core";
import type { RunReply, RunRequest, RunResult } from "../../server/ui/src/tdoa/core.ts";

const pad4 = (n: number) => Math.ceil(n / 4) * 4;

/** The request in the engine's binary layout (engine.rs). */
export function encode(r: RunRequest): Uint8Array {
  const head = {
    fs: r.fs,
    block: r.block,
    margin: r.margin,
    band: r.band,
    notches: r.notches,
    phat: r.phat,
    box: r.box,
    nlat: r.nlat,
    nlon: r.nlon,
    receivers: r.receivers.map((x) => ({ lat: x.lat, lon: x.lon, delay: x.delay, segs: x.segs.map((s) => ({ t0: s.t0, rate: s.rate, n: s.iq.length >> 1 })) })),
  };
  const json = new TextEncoder().encode(JSON.stringify(head));
  let floats = 0;
  for (const x of r.receivers) for (const s of x.segs) floats += 2 * (s.iq.length >> 1);
  const at = pad4(4 + json.length);
  const out = new Uint8Array(at + 4 * floats);
  new DataView(out.buffer).setUint32(0, json.length, true);
  out.set(json, 4);
  // f32 in the machine's order: little-endian on every desktop the app runs on
  const f = new Float32Array(out.buffer, at, floats);
  let k = 0;
  for (const x of r.receivers)
    for (const s of x.segs) {
      const n = 2 * (s.iq.length >> 1);
      f.set(s.iq.subarray(0, n), k);
      k += n;
    }
  return out;
}

/** The engine's answer: the reply's JSON and the map. */
export function decode(buf: ArrayBuffer, id: number): RunReply {
  const len = new DataView(buf).getUint32(0, true);
  const j = JSON.parse(new TextDecoder().decode(new Uint8Array(buf, 4, len))) as { ms: number; result: RunResult };
  const at = pad4(4 + len);
  const map = new Float32Array(buf.slice(at));
  return { id, result: j.result, map, ms: j.ms };
}

export class NativeWorker extends EventTarget {
  onmessage: ((e: MessageEvent<RunReply>) => void) | null = null;
  onerror: ((e: Event) => void) | null = null;

  constructor(_url?: string | URL, _opts?: WorkerOptions) {
    super();
  }

  postMessage(r: RunRequest): void {
    const reply = (m: RunReply) => {
      const e = new MessageEvent("message", { data: m });
      this.onmessage?.(e);
      this.dispatchEvent(e);
    };
    invoke<ArrayBuffer>("tdoa_run", encode(r)).then(
      (buf) => reply(decode(buf, r.id)),
      (err) => reply({ id: r.id, error: `TDoA engine: ${err}` }),
    );
  }

  terminate(): void {}
}
