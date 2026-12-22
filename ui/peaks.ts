// SPDX-License-Identifier: GPL-3.0-or-later
// The strongest signals in a stretch of waterfall lines (pure,
// unit-tested): the lines' average, its noise floor, and the peaks above.

export interface Line {
  /** Centre frequency of the first bin and the bins' width (Hz). */
  f0: number;
  df: number;
  /** Level of value 0 and the step per value (dB). */
  db0: number;
  dbStep: number;
  levels: Uint8Array;
}
export interface Peak {
  hz: number;
  /** Level, and above the noise floor (dB). */
  db: number;
  snr: number;
  /** Width where it is half (3 dB) down or at the floor + 3 dB (Hz). */
  width: number;
}

/** Peaks at least this far above the floor count (dB). */
export const LEAST_DB = 8;

/** The strongest first; null without lines. The lines of another view than
 * the last one's (the view moved meanwhile) are left out. */
export function peaks(lines: Line[], most = 40): { floor: number; lo: number; hi: number; bin: number; lines: number; peaks: Peak[] } | null {
  const last = lines.at(-1);
  if (!last?.levels.length) return null;
  const same = lines.filter((l) => l.f0 === last.f0 && l.df === last.df && l.levels.length === last.levels.length);
  const n = last.levels.length;
  // averaged as power: what an average of the spectrum means
  const p = new Float64Array(n);
  for (const l of same) for (let i = 0; i < n; i++) p[i] += 10 ** ((l.db0 + l.dbStep * l.levels[i]) / 10);
  const db = Array.from(p, (x) => 10 * Math.log10(x / same.length));
  const floor = [...db].sort((a, b) => a - b)[Math.floor(n * 0.3)];
  const out: Peak[] = [];
  const taken = new Uint8Array(n);
  const order = Array.from(db.keys()).sort((a, b) => db[b] - db[a]);
  for (const i of order) {
    if (out.length >= most || db[i] < floor + LEAST_DB) break;
    if (taken[i]) continue;
    // down each side to the valley around it: one signal
    const edge = Math.max(db[i] - 3, floor + 3);
    let a = i;
    let b = i;
    while (a > 0 && !taken[a - 1] && db[a - 1] > edge) a--;
    while (b < n - 1 && !taken[b + 1] && db[b + 1] > edge) b++;
    const width = (b - a + 1) * last.df;
    while (a > 0 && !taken[a - 1] && db[a - 1] > floor + 3 && db[a - 1] <= db[a] + 1) a--;
    while (b < n - 1 && !taken[b + 1] && db[b + 1] > floor + 3 && db[b + 1] <= db[b] + 1) b++;
    // the shoulder of a stronger one beside it is no signal of its own
    const shoulder = (a > 0 && taken[a - 1] && db[a - 1] >= db[i] - 1) || (b < n - 1 && taken[b + 1] && db[b + 1] >= db[i] - 1);
    taken.fill(1, a, b + 1);
    if (shoulder) continue;
    out.push({ hz: last.f0 + i * last.df, db: db[i], snr: db[i] - floor, width });
  }
  return { floor, lo: last.f0 - last.df / 2, hi: last.f0 + (n - 0.5) * last.df, bin: last.df, lines: same.length, peaks: out };
}
