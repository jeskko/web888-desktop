// SPDX-License-Identifier: GPL-3.0-or-later
//! The pages' downloads (recordings, pictures, settings, logs), saved to
//! the user's Downloads folder: the web views differ in what they do with
//! a page's `<a download>`, some nothing. The page sends a file in pieces
//! (ui/downloads.ts), so a long recording needn't fit in one message.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::ipc::{InvokeBody, Request};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

/// The files being saved, and those saved (to show them in their folder:
/// a page can name no others). The app's managed state.
#[derive(Default)]
pub struct Saves(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    next: u32,
    open: HashMap<u32, (File, PathBuf)>,
    done: HashMap<u32, PathBuf>,
}

/// A file's name from a page's or a receiver's words: no folders, no
/// characters a system refuses, no leading dot.
fn safe_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(120)
        .collect();
    let s = s.trim_matches(['.', ' ']);
    // names Windows keeps for devices, with any extension
    let stem = s.split('.').next().unwrap_or_default().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if s.is_empty() {
        "web888".into()
    } else if device {
        format!("_{s}")
    } else {
        s.into()
    }
}

/// A new file in the folder: "name.wav", or "name (2).wav" ... if there is
/// one (never overwritten).
pub fn create(dir: &Path, name: &str) -> std::io::Result<(File, PathBuf)> {
    std::fs::create_dir_all(dir)?;
    let name = safe_name(name);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name.as_str(), ""),
    };
    for n in 1..1000 {
        let p = dir.join(if n == 1 {
            name.clone()
        } else {
            format!("{stem} ({n}){ext}")
        });
        match File::options().write(true).create_new(true).open(&p) {
            Ok(f) => return Ok((f, p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

#[tauri::command]
pub fn save_open(name: String, app: AppHandle, s: State<'_, Saves>) -> Result<u32, String> {
    // (a Linux desktop may have named none)
    let dir = app
        .path()
        .download_dir()
        .or_else(|_| app.path().home_dir().map(|h| h.join("Downloads")))
        .map_err(|e| e.to_string())?;
    let file = create(&dir, &name).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut s = s.0.lock().unwrap();
    s.next += 1;
    let id = s.next;
    s.open.insert(id, file);
    Ok(id)
}

/// The next piece (the message's body); the file in the header `file`.
#[tauri::command]
pub fn save_write(req: Request<'_>, s: State<'_, Saves>) -> Result<(), String> {
    let InvokeBody::Raw(data) = req.body() else {
        return Err("no data".into());
    };
    let id = req
        .headers()
        .get("file")
        .and_then(|v| v.to_str().ok()?.parse::<u32>().ok());
    let mut s = s.0.lock().unwrap();
    let (f, _) = id
        .and_then(|id| s.open.get_mut(&id))
        .ok_or("no such file")?;
    f.write_all(data).map_err(|e| e.to_string())
}

/// All written, or (`keep` false) given up: the file goes. Its place.
#[tauri::command]
pub fn save_close(id: u32, keep: bool, s: State<'_, Saves>) -> Result<String, String> {
    let mut s = s.0.lock().unwrap();
    let (f, path) = s.open.remove(&id).ok_or("no such file")?;
    let flushed = f.sync_all();
    drop(f);
    if !keep || flushed.is_err() {
        let _ = std::fs::remove_file(&path);
        flushed.map_err(|e| e.to_string())?;
        return Ok(String::new());
    }
    let shown = path.display().to_string();
    s.done.insert(id, path);
    Ok(shown)
}

/// Shows a saved file in its folder.
#[tauri::command]
pub fn save_show(id: u32, app: AppHandle, s: State<'_, Saves>) -> Result<(), String> {
    let path = s.0.lock().unwrap().done.get(&id).cloned();
    let path = path.ok_or("no such file")?;
    app.opener()
        .reveal_item_in_dir(path)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(safe_name("a b_7074k.wav"), "a b_7074k.wav");
        assert_eq!(safe_name("../../.bashrc"), "_.._.bashrc");
        assert_eq!(safe_name("C:\\x\n.wav"), "C__x_.wav");
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert_eq!(safe_name(" .. "), "web888");
    }

    #[test]
    fn never_overwrites() {
        let d = std::env::temp_dir().join(format!("web888-desktop-save-{}", std::process::id()));
        let names: Vec<_> = (0..3)
            .map(|_| create(&d, "r.wav").unwrap().1)
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["r.wav", "r (2).wav", "r (3).wav"]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
