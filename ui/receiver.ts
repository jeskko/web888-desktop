// SPDX-License-Identifier: GPL-3.0-or-later
// A receiver's page: web888-ng's (server/ui/src/main.tsx: the receiver,
// and its admin pages) as it is, at `rx/<id>/`, with the browser's parts
// swapped for the app's first (install.ts). Its requests under api/ go to
// the receiver through the app (src-tauri/src/pages.rs).

import "./install.ts";
import "../../server/ui/src/main.tsx";
import { invoke } from "@tauri-apps/api/core";
import { run } from "./control.ts";

// for programs, through the app's MCP endpoint (the admin pages have no
// receiver to act on)
if (!location.hash.startsWith("#/admin")) {
  Object.assign((globalThis as unknown as { web888App: object }).web888App, { run });
  void invoke("page_ready");
}
