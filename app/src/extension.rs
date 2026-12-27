//! Die Browser-Erweiterung steckt in der .exe und wird beim Start in den Datenordner
//! gelegt. Von dort lädt sie der Browser, und App und Erweiterung passen immer zusammen.

use std::path::{Path, PathBuf};

use anyhow::Result;

macro_rules! bundled {
    ($($f:literal),* $(,)?) => {
        &[$(($f, include_bytes!(concat!("../../extension/", $f)))),*]
    };
}

const FILES: &[(&str, &[u8])] = bundled![
    "manifest.json",
    "background.js",
    "magnet.js",
    "popup.html",
    "popup.css",
    "popup.js",
    "lang.js",
    "_locales/de/messages.json",
    "_locales/en/messages.json",
    "icons/16.png",
    "icons/48.png",
    "icons/128.png",
];

pub fn dir(data: &Path) -> PathBuf {
    data.join("extension")
}

pub fn install(data: &Path) -> Result<()> {
    let dir = dir(data);
    for (name, bytes) in FILES {
        let path = dir.join(name);
        if std::fs::read(&path).ok().as_deref() != Some(*bytes) {
            std::fs::create_dir_all(path.parent().unwrap_or(&dir))?;
            std::fs::write(path, bytes)?;
        }
    }
    Ok(())
}

fn marker(data: &Path) -> PathBuf {
    data.join("extension-seen")
}

pub fn mark_seen(data: &Path) {
    let m = marker(data);
    if !m.exists() {
        let _ = std::fs::write(m, "");
    }
}

pub fn seen(data: &Path) -> bool {
    marker(data).exists()
}
