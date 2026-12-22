// SPDX-License-Identifier: GPL-3.0-or-later
// The browser's WebSocket, as far as the receiver pages use it, backed by
// the app's native sockets (src-tauri/src/ws.rs): no mixed-content rule,
// no Origin. Installed as the page's WebSocket before the page loads.

import { Channel, invoke } from "@tauri-apps/api/core";
import { appUrl } from "./rx.ts";

/** This page, to the app: its sockets end when another page announces
 * itself (a reload), as a browser's do when it leaves a page. */
const PAGE = crypto.randomUUID();
const announced = invoke("ws_page", { token: PAGE });

type Ev = { type: "open" } | { type: "text"; data: string } | { type: "close"; code: number; reason: string; opened: boolean };

export class NativeSocket extends EventTarget {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSING = 2;
  static readonly CLOSED = 3;
  readonly CONNECTING = 0;
  readonly OPEN = 1;
  readonly CLOSING = 2;
  readonly CLOSED = 3;

  readonly url: string;
  readyState = 0;
  binaryType: BinaryType = "blob";
  protocol = "";
  extensions = "";
  bufferedAmount = 0;
  onopen: ((e: Event) => void) | null = null;
  onmessage: ((e: MessageEvent) => void) | null = null;
  onclose: ((e: CloseEvent) => void) | null = null;
  onerror: ((e: Event) => void) | null = null;

  private id: Promise<number>;
  /** A close asked for before the connect returned its id. */
  private closing: { code?: number; reason?: string } | null = null;

  constructor(url: string | URL, _protocols?: string | string[]) {
    super();
    this.url = String(url);
    const ch = new Channel<Ev | ArrayBuffer>();
    ch.onmessage = (m) => this.event(m);
    this.id = announced.then(() => invoke<number>("ws_open", { url: appUrl(this.url, location), token: PAGE, events: ch }));
    this.id.catch((err) => {
      // a bad address: fail as a browser does, asynchronously
      this.readyState = 3;
      this.fire(new Event("error"), this.onerror);
      this.fire(new CloseEvent("close", { code: 1006, reason: String(err), wasClean: false }), this.onclose);
    });
  }

  private fire<E extends Event>(e: E, h: ((e: E) => void) | null): void {
    h?.call(this as unknown as WebSocket, e);
    this.dispatchEvent(e);
  }

  private event(m: Ev | ArrayBuffer): void {
    if (m instanceof ArrayBuffer) {
      if (this.readyState !== 1) return;
      const data = this.binaryType === "arraybuffer" ? m : new Blob([m]);
      this.fire(new MessageEvent("message", { data }), this.onmessage);
      return;
    }
    if (m.type === "open") {
      this.readyState = 1;
      this.fire(new Event("open"), this.onopen);
      if (this.closing) this.close(this.closing.code, this.closing.reason);
    } else if (m.type === "text") {
      if (this.readyState === 1) this.fire(new MessageEvent("message", { data: m.data }), this.onmessage);
    } else {
      const was = this.readyState;
      this.readyState = 3;
      if (!m.opened && was !== 2) this.fire(new Event("error"), this.onerror);
      this.fire(new CloseEvent("close", { code: m.code, reason: m.reason, wasClean: m.code !== 1006 }), this.onclose);
    }
  }

  send(data: string | ArrayBufferLike | Blob | ArrayBufferView): void {
    if (this.readyState === 0) throw new DOMException("still connecting", "InvalidStateError");
    if (this.readyState !== 1) return;
    if (typeof data !== "string") throw new DOMException("binary messages aren't supported here", "NotSupportedError");
    void this.id.then((id) => invoke("ws_send", { id, text: data }));
  }

  close(code?: number, reason?: string): void {
    if (this.readyState >= 2) return;
    if (this.readyState === 0) {
      this.closing = { code, reason };
      return;
    }
    this.readyState = 2;
    void this.id.then((id) => invoke("ws_close", { id, code: code ?? 1000, reason: reason ?? "" }));
  }
}
