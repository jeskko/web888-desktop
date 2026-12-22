// SPDX-License-Identifier: GPL-3.0-or-later
// A receiver's page and its socket (pure, unit-tested).

/** The address the app takes for a page's: a receiver's page ("rx/3/")
 * opens the socket next to itself (`wsUrl`), which is that receiver's. */
export function appUrl(url: string, page: Pick<Location, "host" | "pathname">): string {
  const id = /^\/rx\/(\d+)\//.exec(page.pathname)?.[1];
  return id && url === `ws://${page.host}/rx/${id}/ws` ? `rx:${id}` : url;
}
