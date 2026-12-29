// SPDX-License-Identifier: GPL-3.0-or-later
// What the app's MCP endpoint (src-tauri/src/mcp.rs) does in a receiver's
// window: the same functions the page's buttons call, so what a program
// does is seen in the window. Frequencies here are kHz on the air (a
// converter's offset added), as the page shows them.

import { invoke } from "@tauri-apps/api/core";
import { shownOffset } from "../../server/ui/src/fmt.ts";
import { MODES, type Mode, type WfLine } from "../../server/ui/src/proto.ts";
import * as s from "../../server/ui/src/state.ts";
import { capture } from "./downloads.ts";
import { peaks } from "./peaks.ts";
import { toast } from "./toast.ts";
import { tr } from "./texts.ts";

type Args = Record<string, unknown>;

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const khz = (hz: number) => Math.round(hz + shownOffset()) / 1000;
const hz = (k: number) => Math.round(k * 1000 - shownOffset());
const round = (x: number, d = 1) => Number(x.toFixed(d));

/** The page has its receiver's state, or says why it hasn't. */
async function ready(): Promise<void> {
  for (let k = 0; k < 75; k++) {
    if (s.conn.value === "open" && s.st.value && s.radio.value) return;
    if (s.needLogin.value) throw new Error("the receiver asks for a password: log in in the app's window");
    if (s.conn.value === "busy" || s.conn.value === "ended") throw new Error(`the receiver refused: ${s.connNote.value || s.conn.value}`);
    await sleep(200);
  }
  throw new Error(`not connected to the receiver (${s.connNote.value || s.conn.value})`);
}

/** The waterfall's width for a decimation, and the reverse. */
const spanOf = (decim: number) => s.radio.value!.adc_hz / decim;

/** The decoders by the names the tools use: on, off, and what each has. */
const DECODERS: Record<string, { on: { value: boolean }; set: (on: boolean) => void; got: () => unknown[]; error: { value: string } }> = {
  digi: {
    on: s.digiOn,
    set: s.setDigi,
    got: () => s.digiRows.value.map((r) => ({ utc: utc(r.t), mode: r.mode, khz: khz(r.rf), snr: r.snr, text: r.text, ...(r.uncertain ? { uncertain: true } : {}) })),
    error: s.digiError,
  },
  cw: {
    on: s.cwOn,
    set: s.setCw,
    got: () => s.cwSignals.value.map((r) => ({ khz: khz(r.rf), ...(r.wpm > 0 ? { wpm: round(r.wpm, 0) } : {}), ...(r.snr > -90 ? { snr: round(r.snr, 0) } : {}), last: utc(r.last), active: r.active, text: r.text.slice(-400) })),
    error: s.cwError,
  },
  rtty: {
    on: s.rttyOn,
    set: s.setRtty,
    got: () => s.rttySignals.value.map((r) => ({ khz: khz(r.rf), parameters: r.p, snr: round(r.snr, 0), last: utc(r.last), locked: r.locked, active: r.active, text: r.text.slice(-1000) })),
    error: s.rttyError,
  },
  psk: {
    on: s.pskOn,
    set: s.setPsk,
    got: () => s.pskSignals.value.map((r) => ({ khz: khz(r.rf), baud: r.baud, last: utc(r.last), active: r.active, text: r.text.slice(-600) })),
    error: s.pskError,
  },
  js8: {
    on: s.js8On,
    set: s.setJs8,
    got: () => s.js8Msgs.value.map((r) => ({ utc: utc(r.utc), khz: khz(r.rf), snr: r.snr, from: r.from, to: r.to, grid: r.grid, complete: r.done && !r.partial, text: r.text })),
    error: s.js8Error,
  },
  hfdl: { on: s.hfdlOn, set: s.setHfdl, got: () => s.hfdlMsgs.value.map((r) => ({ ...r, utc: utc(r.utc), rf: undefined, khz: khz(r.rf) })), error: s.hfdlError },
  dgps: { on: s.dgpsOn, set: s.setDgps, got: () => s.dgpsBeacons.value.map((r) => ({ khz: khz(r.rf), baud: r.baud, station: r.station, health: r.health, messages: r.msgs, position: r.pos })), error: s.dgpsError },
  time: { on: s.tcOn, set: s.setTc, got: () => s.tcMinutes.value.map((r) => ({ station: r.station, utc: utc(r.utc), ok: r.ok, confirmed: r.confirmed, notes: r.notes })), error: s.tcError },
  jtty: { on: s.jttyOn, set: s.setJtty, got: () => s.jttyRows.value.map((r) => ({ utc: utc(r.t), khz: khz(r.rf), text: r.text })), error: s.jttyError },
  signal_id: { on: s.sigOn, set: s.setSig, got: () => s.sigRows.value.map((r) => ({ khz: khz(r.rf), snr: round(r.db, 0), guesses: r.top.map((g) => ({ kind: g.cls, probability: round(g.p, 2) })) })), error: s.sigError },
};

/** Seconds since 1970 as "2026-12-22 08:41:15". */
function utc(t: number): string | null {
  return Number.isFinite(t) && t > 0 ? new Date(t * 1000).toISOString().slice(0, 19).replace("T", " ") : null;
}

function state() {
  const st = s.st.value!;
  const r = s.radio.value!;
  return {
    khz: khz(st.hz),
    mode: st.mode,
    passband_hz: [st.lo, st.hi],
    level_dbfs: round(s.rssi.value, 0),
    receiver_range_khz: [khz(r.rf_lo), khz(r.rf_hi)],
    waterfall_khz: [khz(st.wf.center_hz - spanOf(st.wf.decim) / 2), khz(st.wf.center_hz + spanOf(st.wf.decim) / 2)],
    channel: s.lease.value && !s.lease.value.granted ? `waiting, position ${s.lease.value.position}` : "ours",
    decoders_on: Object.entries(DECODERS)
      .filter(([, d]) => d.on.value)
      .map(([n]) => (n === "digi" ? s.digiMode.value : n)),
    users: s.users.value.length,
    server: s.server.value,
  };
}

/** Waits until the server's state says so. */
async function until(ok: () => boolean, ms = 3000): Promise<boolean> {
  for (let k = 0; k * 50 < ms; k++) {
    if (ok()) return true;
    await sleep(50);
  }
  return ok();
}

/** "ft8" and the like are the digi decoder's modes. */
function decoder(name: string) {
  const digi = (["ft8", "ft4", "ft2", "wspr"] as const).find((m) => m === name);
  return { digi, d: DECODERS[digi ? "digi" : name] };
}

const ops: Record<string, (a: Args) => unknown> = {
  state,

  async tune(a) {
    const r = s.radio.value!;
    const to = a.khz === undefined || a.khz === null ? null : hz(Number(a.khz));
    if (to !== null && !(to >= r.rf_lo && to <= r.rf_hi)) throw new Error(`the receiver covers ${khz(r.rf_lo)} to ${khz(r.rf_hi)} kHz`);
    const mode = a.mode ? (String(a.mode).toLowerCase() as Mode) : null;
    if (mode && !MODES.includes(mode)) throw new Error(`modes: ${MODES.join(", ")}`);
    if (to !== null) s.tune(to);
    if (mode) {
      s.setMode(mode);
      if (!(await until(() => s.st.value!.mode === mode))) throw new Error("the receiver didn't take the mode");
    }
    const span = Number(a.span_khz) * 1000;
    const st = s.st.value!;
    // the narrowest view at least that wide, and the dial in the view
    let decim = st.wf.decim;
    if (span > 0) for (decim = r.wf_decim_min; decim * 2 <= r.wf_decim_max && spanOf(decim * 2) >= span; ) decim *= 2;
    const dial = to ?? st.hz;
    if (span > 0 || Math.abs(dial - st.wf.center_hz) > 0.45 * spanOf(decim)) s.setView({ ...st.wf, decim, center_hz: dial });
    toast(tr("A program (MCP) tuned to {khz} kHz", { khz: khz(dial) }));
    await sleep(500);
    return state();
  },

  async decoder(a) {
    const name = String(a.name);
    const { digi, d } = decoder(name);
    if (!d) throw new Error(`decoders: ft8, ft4, ft2, wspr, ${Object.keys(DECODERS).filter((n) => n !== "digi").join(", ")}`);
    // (a mode that is chosen moves the dial to its frequency in the band)
    if (digi && a.on && s.digiMode.value !== digi) s.setDigiMode(digi);
    if (d.on.value !== !!a.on) d.set(!!a.on);
    toast(a.on ? tr("A program (MCP) turned on: {name}", { name }) : tr("A program (MCP) turned off: {name}", { name }));
    await sleep(500);
    if (d.error.value) throw new Error(d.error.value);
    return state();
  },

  decodes(a) {
    const name = String(a.name);
    const { digi, d } = decoder(name);
    if (!d) throw new Error(`no decoder "${name}"`);
    const all = d.got().filter((r) => !digi || (r as { mode: string }).mode === digi);
    return { on: d.on.value && (!digi || s.digiMode.value === digi), error: d.error.value || undefined, count: all.length, decodes: all.slice(-Number(a.limit ?? 50)) };
  },

  async signals(a) {
    const ms = Math.min(Math.max(Number(a.seconds ?? 3), 1), 30) * 1000;
    const lines: WfLine[] = [];
    sink = (l) => lines.push(l);
    await sleep(ms).finally(() => (sink = null));
    const p = peaks(lines, Number(a.limit ?? 40));
    if (!p) throw new Error("no waterfall came from the receiver");
    return {
      from_khz: khz(p.lo),
      to_khz: khz(p.hi),
      resolution_hz: round(p.bin),
      noise_floor_dbfs: round(p.floor),
      averaged_lines: p.lines,
      signals: p.peaks.map((x) => ({ khz: khz(x.hz), dbfs: round(x.db), snr: round(x.snr), width_hz: Math.round(x.width) })),
    };
  },

  /** The spectrum and waterfall as the page saves them, as a JPEG no
   * wider than a model looks at. */
  async picture() {
    if (!s.paneHooks.saveImage) throw new Error("no waterfall in the window (the admin pages?)");
    const got = capture();
    s.paneHooks.saveImage();
    const img = await createImageBitmap(await Promise.race([got, sleep(5000).then(() => Promise.reject(new Error("no picture")))]));
    const c = document.createElement("canvas");
    const f = Math.min(1, 1400 / img.width);
    c.width = Math.round(img.width * f);
    c.height = Math.round(img.height * f);
    c.getContext("2d")!.drawImage(img, 0, 0, c.width, c.height);
    return { jpeg: c.toDataURL("image/jpeg", 0.85).split(",")[1] };
  },

  async record(a) {
    if (s.audioRec.value) throw new Error("a recording is running already");
    const seconds = Math.min(Math.max(Number(a.seconds ?? 10), 1), 120);
    toast(tr("A program (MCP) records {s} s of audio", { s: seconds }));
    const done = new Promise<string>((r) => (saved = r));
    s.startAudioRec(seconds);
    await until(() => !s.audioRec.value, (seconds + 5) * 1000);
    s.stopAudioRec(); // (silence left out doesn't count as recorded)
    const file = await Promise.race([done, sleep(5000).then(() => null)]);
    if (!file) throw new Error(s.audioRecDone.value || "nothing was recorded");
    return { file, ...state() };
  },
};

let sink: ((l: WfLine) => void) | null = null;
s.onLine((l) => sink?.(l));

let saved: ((path: string) => void) | null = null;
/** A file was saved (downloads.ts). */
document.addEventListener("web888-saved", (e) => {
  saved?.((e as CustomEvent<string>).detail);
  saved = null;
});

/** Called by the app: does it, and answers by `page_reply`. */
export function run(id: number, op: string, args: Args): void {
  const work = async () => {
    const f = ops[op];
    if (!f) throw new Error(`no ${op}`);
    await ready();
    return f(args);
  };
  work().then(
    (value) => void invoke("page_reply", { id, ok: true, value }),
    (e) => void invoke("page_reply", { id, ok: false, value: e instanceof Error ? e.message : String(e) }),
  );
}
