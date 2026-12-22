// SPDX-License-Identifier: GPL-3.0-or-later
// A short notice at the bottom of a page, with a button perhaps: the
// app's words beside a page it doesn't change.

let box: HTMLElement | null = null;
let timer: number | undefined;

export function toast(text: string, action?: { label: string; run: () => void }): void {
  box?.remove();
  clearTimeout(timer);
  box = document.createElement("div");
  box.className = "app-toast";
  box.setAttribute("role", "status");
  const p = document.createElement("span");
  p.textContent = text;
  box.append(p);
  if (action) {
    const b = document.createElement("button");
    b.textContent = action.label;
    b.onclick = action.run;
    box.append(b);
  }
  document.body.append(box);
  timer = window.setTimeout(() => box?.remove(), action ? 12_000 : 5_000);
}
