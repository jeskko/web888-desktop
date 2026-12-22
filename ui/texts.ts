// SPDX-License-Identifier: GPL-3.0-or-later
// The app's own texts outside the web UI's catalogues (ui/i18n/*.json,
// English text as the key), for the pages it hosts and its start page.
// The menus use the same files (src-tauri/src/windows.rs).

import de from "./i18n/de.json" with { type: "json" };
import fi from "./i18n/fi.json" with { type: "json" };
import sv from "./i18n/sv.json" with { type: "json" };

const TEXTS: Record<string, Record<string, string>> = { de, fi, sv };

/** In a language, `{name}` filled from `vars`; English when it has none. */
export function trIn(lang: string, msg: string, vars: Record<string, string | number> = {}): string {
  const s = TEXTS[lang]?.[msg] ?? msg;
  return s.replace(/\{(\w+)\}/g, (m, k: string) => (k in vars ? String(vars[k]) : m));
}

/** In the page's language. */
export const tr = (msg: string, vars?: Record<string, string | number>): string => trIn(document.documentElement.lang, msg, vars);
