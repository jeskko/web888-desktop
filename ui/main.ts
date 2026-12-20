// SPDX-License-Identifier: GPL-3.0-or-later
// The app's page: web888-ng's TDoA page (server/ui/src/tdoa) as it is,
// with the browser's WebSocket and the engine's worker swapped for the
// app's native ones first. ES modules run in import order, so
// ./install.ts runs before the page's module does.

import "./install.ts";
import "../../server/ui/src/tdoa/main.tsx";
