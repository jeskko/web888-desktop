import assert from "node:assert/strict";
import { test } from "node:test";
import { peaks, type Line } from "../ui/peaks.ts";
import { nameFrom } from "../ui/downloads.ts";
import { appUrl } from "../ui/rx.ts";

const line = (f: (i: number) => number, f0 = 7_000_000): Line => ({ f0, df: 10, db0: -140, dbStep: 0.5, levels: Uint8Array.from({ length: 400 }, (_, i) => Math.round((f(i) + 140) / 0.5)) });
const noise = (i: number, k: number) => -110 + ((i * 7919 + k * 104729) % 13) / 4;

test("signals in the noise, strongest first", () => {
  const lines = Array.from({ length: 10 }, (_, k) => line((i) => Math.max(noise(i, k), i === 100 ? -60 : -999, i >= 200 && i < 230 ? -80 : -999)));
  const p = peaks(lines)!;
  assert.equal(p.lines, 10);
  assert.ok(Math.abs(p.floor + 108.5) < 1.5, String(p.floor));
  assert.deepEqual(
    p.peaks.map((x) => [x.hz >= 7_002_000 && x.hz < 7_002_300 ? "voice" : x.hz, x.width]),
    [
      [7_001_000, 10],
      ["voice", 300],
    ],
  );
});

test("a strong signal's skirts aren't signals", () => {
  const p = peaks([line((i) => Math.max(-110, -40 - 4 * Math.abs(i - 200)))])!;
  assert.equal(p.peaks.length, 1);
  assert.equal(p.peaks[0].hz, 7_002_000);
});

test("no lines, noise only, and a view that moved", () => {
  assert.equal(peaks([]), null);
  assert.equal(peaks([line((i) => noise(i, 0))])!.peaks.length, 0);
  assert.equal(peaks([line(() => -100, 1e6), line(() => -100), line(() => -100)])!.lines, 2);
});

test("a download's name from the server", () => {
  assert.equal(nameFrom('attachment; filename="web888d-settings.json"'), "web888d-settings.json");
  assert.equal(nameFrom(null), "");
});

test("a receiver's page opens its receiver's socket", () => {
  const page = { host: "localhost", pathname: "/rx/3/" };
  assert.equal(appUrl("ws://localhost/rx/3/ws", page), "rx:3");
  assert.equal(appUrl("wss://rx.example.org/ws", page), "wss://rx.example.org/ws");
  // the TDoA page's own addresses are as they are
  assert.equal(appUrl("ws://localhost/ws", { host: "localhost", pathname: "/tdoa.html" }), "ws://localhost/ws");
});
