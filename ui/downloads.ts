// SPDX-License-Identifier: GPL-3.0-or-later
// The pages' downloads (`<a download>`: recordings, pictures, memories,
// logs, the settings' backup) saved by the app (src-tauri/src/files.rs):
// a web view in an app does nothing with them by itself, or not the same
// on each system.

import { invoke } from "@tauri-apps/api/core";
import { toast } from "./toast.ts";
import { tr } from "./texts.ts";

/** A piece of a file per message. */
const PIECE = 4 << 20;

/** The page's blobs by address. The page may take an address back right
 * after its click, so each is kept for a moment more. */
const blobs = new Map<string, Blob>();
const KEEP_MS = 10_000;

/** The name an answer gives its file, if any. */
export function nameFrom(disposition: string | null): string {
  return /filename="?([^";]+)"?/i.exec(disposition ?? "")?.[1] ?? "";
}

/** The next download goes to who asked for it, not to a file. */
let taker: ((b: Blob) => void) | null = null;
export function capture(): Promise<Blob> {
  return new Promise((r) => (taker = r));
}

async function save(a: HTMLAnchorElement): Promise<void> {
  // (a bare `download` attribute: the server's name)
  let name = a.download === "true" ? "" : a.download;
  let blob = blobs.get(a.href);
  if (taker && blob) {
    taker(blob);
    taker = null;
    return;
  }
  if (!blob) {
    const r = await fetch(a.href);
    if (!r.ok) throw new Error(`${r.status} ${r.statusText}`.trim());
    // the server's name goes before the link's, as in a browser
    name = nameFrom(r.headers.get("content-disposition")) || name;
    blob = await r.blob();
  }
  name ||= a.href.split(/[?#]/)[0].split("/").pop() ?? "";
  const id = await invoke<number>("save_open", { name });
  try {
    for (let at = 0; at < blob.size; at += PIECE) {
      const b = await blob.slice(at, at + PIECE).arrayBuffer();
      await invoke("save_write", new Uint8Array(b), { headers: { file: String(id) } });
    }
  } catch (e) {
    await invoke("save_close", { id, keep: false }).catch(() => {});
    throw e;
  }
  const path = await invoke<string>("save_close", { id, keep: true });
  document.dispatchEvent(new CustomEvent("web888-saved", { detail: path }));
  toast(tr("Saved: {path}", { path }), {
    label: tr("Show in folder"),
    run: () => void invoke("save_show", { id }).catch((e) => toast(String(e))),
  });
}

function take(a: HTMLAnchorElement): void {
  save(a).catch((e) => toast(tr("Not saved: {why}", { why: e instanceof Error ? e.message : String(e) })));
}

export function installDownloads(): void {
  const { createObjectURL, revokeObjectURL } = URL;
  URL.createObjectURL = (o: Blob | MediaSource) => {
    const u = createObjectURL.call(URL, o);
    if (o instanceof Blob) blobs.set(u, o);
    return u;
  };
  URL.revokeObjectURL = (u: string) => {
    setTimeout(() => blobs.delete(u), KEEP_MS);
    revokeObjectURL.call(URL, u);
  };
  // the page's own `a.click()` (on a link outside the document, which the
  // listener below doesn't hear) ...
  const click = HTMLAnchorElement.prototype.click;
  HTMLAnchorElement.prototype.click = function () {
    if (this.hasAttribute("download") && !this.isConnected) take(this);
    else click.call(this);
  };
  // ... and the links the user clicks
  document.addEventListener("click", (e) => {
    const a = (e.target as Element | null)?.closest?.("a[download]");
    if (!a || e.defaultPrevented) return;
    e.preventDefault();
    take(a as HTMLAnchorElement);
  });
}
