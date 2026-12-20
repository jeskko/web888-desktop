// SPDX-License-Identifier: GPL-3.0-or-later
// no console window on Windows in release builds
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    web888_desktop_lib::run()
}
