//! Alles, was die Oberfläche aufrufen darf.

use std::path::PathBuf;

use glassload_core::{AddRequest, Engine, Item, Settings, Snapshot, lang, text};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::{apply_theme, data_dir, extension, push, relabel_tray};

type Res<T = ()> = Result<T, String>;

fn msg(e: impl Into<anyhow::Error>) -> String {
    format!("{:#}", e.into())
}

#[tauri::command]
pub fn snapshot(engine: State<Engine>) -> Snapshot {
    engine.snapshot()
}

#[tauri::command]
pub fn get_settings(engine: State<Engine>) -> Settings {
    engine.settings()
}

#[tauri::command]
pub fn set_settings(window: WebviewWindow, engine: State<Engine>, settings: Settings) -> Res<Settings> {
    let old = engine.settings();
    let new = engine.set_settings(settings).map_err(msg)?;
    if old.theme != new.theme {
        apply_theme(&window, &new);
    }
    if old.language != new.language {
        relabel_tray(window.app_handle());
    }
    Ok(new)
}

/// Die tatsächliche Sprache, auch wenn "wie Windows" eingestellt ist.
#[tauri::command]
pub fn language() -> &'static str {
    lang::current().code()
}

#[tauri::command]
pub fn add(app: AppHandle, engine: State<Engine>, request: AddRequest) -> Res<u64> {
    let id = engine.add(request).map_err(msg)?;
    push(&app);
    Ok(id)
}

#[tauri::command]
pub fn add_torrent_files(
    app: AppHandle,
    engine: State<Engine>,
    paths: Vec<PathBuf>,
    dir: Option<PathBuf>,
) -> Res {
    for p in paths {
        engine.add_torrent_file(&p, dir.clone()).map_err(msg)?;
    }
    push(&app);
    Ok(())
}

#[tauri::command]
pub async fn pick_torrent(app: AppHandle) -> Vec<PathBuf> {
    app.dialog()
        .file()
        .add_filter(text!("Torrent-Dateien", "Torrent files").to_string(), &["torrent"])
        .blocking_pick_files()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| f.into_path().ok())
        .collect()
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle, start: Option<PathBuf>) -> Option<PathBuf> {
    let mut d = app.dialog().file();
    if let Some(s) = start.filter(|s| s.is_dir()) {
        d = d.set_directory(s);
    }
    d.blocking_pick_folder()?.into_path().ok()
}

#[tauri::command]
pub fn pause(app: AppHandle, engine: State<Engine>, id: u64) {
    engine.pause(id);
    push(&app);
}

#[tauri::command]
pub fn resume(app: AppHandle, engine: State<Engine>, id: u64) {
    engine.resume(id);
    push(&app);
}

#[tauri::command]
pub fn pause_all(app: AppHandle, engine: State<Engine>) {
    engine.pause_all();
    push(&app);
}

#[tauri::command]
pub fn resume_all(app: AppHandle, engine: State<Engine>) {
    engine.resume_all();
    push(&app);
}

#[tauri::command]
pub async fn restart(app: AppHandle, engine: State<'_, Engine>, id: u64) -> Res {
    engine.restart(id).await;
    push(&app);
    Ok(())
}

#[tauri::command]
pub async fn remove(app: AppHandle, engine: State<'_, Engine>, id: u64, delete_files: bool) -> Res {
    let res = engine.remove(id, delete_files).await.map_err(msg);
    push(&app);
    res
}

#[tauri::command]
pub fn clear_done(app: AppHandle, engine: State<Engine>) {
    engine.clear_done();
    push(&app);
}

fn existing(engine: &Engine, id: u64) -> Res<(Item, PathBuf)> {
    let item =
        engine.item(id).ok_or_else(|| text!("Eintrag nicht gefunden", "Entry not found").to_string())?;
    match item.path.clone().filter(|p| p.exists()) {
        Some(p) => Ok((item, p)),
        None => {
            Err(text!("Die Datei wurde verschoben oder gelöscht", "The file was moved or deleted")
                .to_string())
        }
    }
}

#[tauri::command]
pub fn open_file(app: AppHandle, engine: State<Engine>, id: u64) -> Res {
    let (_, path) = existing(&engine, id)?;
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(msg)
}

#[tauri::command]
pub fn reveal(app: AppHandle, engine: State<Engine>, id: u64) -> Res {
    match existing(&engine, id) {
        Ok((_, path)) => app.opener().reveal_item_in_dir(path).map_err(msg),
        // Noch nicht fertig: wenigstens den Zielordner zeigen.
        Err(e) => {
            let dir = engine.item(id).ok_or(e.clone())?.dir;
            if !dir.is_dir() {
                return Err(e);
            }
            app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(msg)
        }
    }
}

#[derive(serde::Serialize)]
pub struct ExtensionInfo {
    seen: bool,
    path: PathBuf,
}

#[tauri::command]
pub fn extension_info() -> ExtensionInfo {
    let data = data_dir();
    ExtensionInfo { seen: extension::seen(&data), path: extension::dir(&data) }
}

#[tauri::command]
pub fn open_extension_folder(app: AppHandle) -> Res {
    let dir = extension::dir(&data_dir());
    app.opener().reveal_item_in_dir(dir).map_err(msg)
}
