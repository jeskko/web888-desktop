// SPDX-License-Identifier: GPL-3.0-or-later
// A piece of the 40 m band for the tests' receivers, as an IQ recording
// web888d plays (`--backend iq`, .cs8): noise, a station calling CQ in
// Morse at 7018.5 kHz and a carrier at 7050 kHz.
import { writeFile } from "node:fs/promises";

export const RATE = 480_000; // 122.88 MHz / 256, the slowest it takes
export const CENTRE = 7_100_000;
export const CW_HZ = 7_018_500;
export const CARRIER_HZ = 7_050_000;
export const CW_TEXT = "CQ CQ DE N0CALL N0CALL K ";

const MORSE = { A: ".-", C: "-.-.", D: "-..", E: ".", K: "-.-", L: ".-..", N: "-.", Q: "--.-", 0: "-----" };

/** The key, 1 per dot's length: down or up. */
function keying(text) {
  const out = [];
  for (const c of text) {
    if (c === " ") {
      out.push(0, 0, 0, 0);
      continue;
    }
    for (const e of MORSE[c]) out.push(...(e === "." ? [1] : [1, 1, 1]), 0);
    out.push(0, 0);
  }
  return out;
}

/** Writes the scene, whole calls long (so it loops without a break). */
export async function scene(path, wpm = 22) {
  const dot = Math.round((1.2 / wpm) * RATE);
  const keys = keying(CW_TEXT);
  const n = keys.length * dot;
  const out = new Int8Array(2 * n);
  const edge = 0.004 * RATE;
  // the same noise every time
  let r = 1;
  const rnd = () => ((r = (Math.imul(r, 1103515245) + 12345) >>> 0) / 2 ** 32 - 0.5) * 2;
  const w1 = (2 * Math.PI * (CW_HZ - CENTRE)) / RATE;
  const w2 = (2 * Math.PI * (CARRIER_HZ - CENTRE)) / RATE;
  let env = 0;
  for (let i = 0; i < n; i++) {
    const want = keys[Math.floor(i / dot)];
    env += Math.max(-1 / edge, Math.min(1 / edge, want - env));
    const a = 12 * env;
    out[2 * i] = Math.round(a * Math.cos(w1 * i) + 6 * Math.cos(w2 * i) + 6 * (rnd() + rnd()));
    out[2 * i + 1] = Math.round(a * Math.sin(w1 * i) + 6 * Math.sin(w2 * i) + 6 * (rnd() + rnd()));
  }
  await writeFile(path, out);
  return n / RATE;
}
