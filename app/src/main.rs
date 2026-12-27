#![cfg_attr(windows, windows_subsystem = "windows")]

mod commands;
mod extension;

use std::{
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, Result};
use glassload_core::{
    Engine, Lang, Settings, Text,
    engine::load_settings,
    ipc,
    lang::{self, current},
    native_host, text,
};
use tauri::{
    AppHandle, Emitter, Manager, WebviewWindow, WindowEvent,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    utils::config::WindowEffectsConfig,
    window::{Effect, EffectsBuilder},
};

fn data_dir() -> PathBuf {
    std::env::var_os("GLASSLOAD_DATA").map_or_else(
        || dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("GlassLoad"),
        PathBuf::from,
    )
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Vom Browser gestartet: nur Vermittler, kein Fenster.
    if native_host::is_host_call(&args) {
        lang::set(Lang::from_setting(&load_settings(&data_dir()).language));
        if native_host::run(&data_dir(), start_in_background).is_err() {
            std::process::exit(1);
        }
        return;
    }

    let hidden = args.iter().any(|a| a == "--hidden");
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if !args.iter().any(|a| a == "--hidden") {
                show(app);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| Ok(setup(app.handle(), hidden)?))
        .on_window_event(|window, event| {
            // Schließen legt die App in den Infobereich, damit Downloads weiterlaufen.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::get_settings,
            commands::set_settings,
            commands::language,
            commands::add,
            commands::add_torrent_files,
            commands::pick_torrent,
            commands::pick_folder,
            commands::pause,
            commands::resume,
            commands::pause_all,
            commands::resume_all,
            commands::restart,
            commands::remove,
            commands::clear_done,
            commands::open_file,
            commands::reveal,
            commands::extension_info,
            commands::open_extension_folder,
        ])
        .run(tauri::generate_context!())
        .expect("GlassLoad konnte nicht starten");
}

fn setup(app: &AppHandle, hidden: bool) -> Result<()> {
    let data = data_dir();
    let engine = tauri::async_runtime::block_on(async { Engine::open(data.clone()) })?;
    app.manage(engine.clone());

    extension::install(&data).context("Browser-Erweiterung konnte nicht abgelegt werden")?;
    if let Err(e) = native_host::register(&data, &std::env::current_exe()?) {
        eprintln!("Browser-Anbindung nicht angemeldet: {e:#}");
    }

    let window = main_window(app)?;
    apply_theme(&window, &engine.settings());
    if !hidden {
        window.show()?;
    }
    build_tray(app)?;

    let handle = app.clone();
    tauri::async_runtime::block_on(ipc::serve(&data, move |req| browser_request(handle.clone(), req)))?;

    // Solange niemand hinsieht, muss die Oberfläche auch nichts erfahren.
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio_sleep(500).await;
            push(&handle);
        }
    });
    Ok(())
}

async fn tokio_sleep(ms: u64) {
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(Duration::from_millis(ms))).await;
}

fn main_window(app: &AppHandle) -> Result<WebviewWindow> {
    app.get_webview_window("main").context("Hauptfenster fehlt")
}

/// Schickt den aktuellen Stand an das Fenster, wenn es sichtbar ist.
pub fn push(app: &AppHandle) {
    let snapshot = app.state::<Engine>().snapshot();
    if let Some(tray) = app.tray_by_id("main") {
        let tip = match snapshot.active {
            0 => "GlassLoad".to_string(),
            n => {
                let speed = format!("{:.1}", snapshot.speed as f64 / 1048576.0);
                match current() {
                    Lang::De => format!("GlassLoad: {n} aktiv, {} MB/s", speed.replace('.', ",")),
                    Lang::En => format!("GlassLoad: {n} active, {speed} MB/s"),
                }
            }
        };
        let _ = tray.set_tooltip(Some(tip));
    }
    if main_window(app).is_ok_and(|w| w.is_visible().unwrap_or(false)) {
        let _ = app.emit("snapshot", snapshot);
    }
}

pub fn show(app: &AppHandle) {
    if let Ok(w) = main_window(app) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    push(app);
}

/// Das Glas kommt von Windows selbst (Acryl); die Oberfläche legt nur ihre Tönung darauf.
pub fn apply_theme(window: &WebviewWindow, s: &Settings) {
    let theme = match s.theme.as_str() {
        "light" => Some(tauri::Theme::Light),
        "dark" | "glass" => Some(tauri::Theme::Dark),
        _ => None,
    };
    let _ = window.set_theme(theme);
    let effects: Option<WindowEffectsConfig> =
        (s.theme == "glass").then(|| EffectsBuilder::new().effect(Effect::Acrylic).build());
    let _ = window.set_effects(effects);
}

fn tray_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let item = |id: &str, text: Text| MenuItem::with_id(app, id, text.to_string(), true, None::<&str>);
    Menu::with_items(
        app,
        &[
            &item("show", text!("GlassLoad öffnen", "Open GlassLoad"))?,
            &PredefinedMenuItem::separator(app)?,
            &item("pause", text!("Alle anhalten", "Pause all"))?,
            &item("resume", text!("Alle fortsetzen", "Resume all"))?,
            &PredefinedMenuItem::separator(app)?,
            &item("quit", text!("Beenden", "Quit"))?,
        ],
    )
}

/// Nach einem Sprachwechsel; die Oberfläche holt sich ihre Texte selbst.
pub fn relabel_tray(app: &AppHandle) {
    if let (Some(tray), Ok(menu)) = (app.tray_by_id("main"), tray_menu(app)) {
        let _ = tray.set_menu(Some(menu));
    }
    push(app);
}

fn build_tray(app: &AppHandle) -> Result<()> {
    TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().context("Symbol fehlt")?.clone())
        .tooltip("GlassLoad")
        .menu(&tray_menu(app)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, e| match e.id().as_ref() {
            "show" => show(app),
            "pause" => app.state::<Engine>().pause_all(),
            "resume" => app.state::<Engine>().resume_all(),
            "quit" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let engine = app.state::<Engine>().inner().clone();
                    engine.shutdown().await;
                    app.exit(0);
                });
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                show(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// Beantwortet Anfragen der Browser-Erweiterung.
async fn browser_request(app: AppHandle, req: ipc::Request) -> ipc::Reply {
    extension::mark_seen(&data_dir());
    let engine = app.state::<Engine>().inner().clone();
    match req {
        ipc::Request::Ping => ipc::Reply::ok(),
        ipc::Request::Show => {
            show(&app);
            ipc::Reply::ok()
        }
        ipc::Request::Add(mut add) => {
            // Zielordner bestimmt der Nutzer in der App, nicht der Browser.
            add.dir = None;
            match engine.add_from_browser(*add).await {
                Ok(_) if engine.settings().show_on_browser_add => {
                    show(&app);
                    ipc::Reply::ok()
                }
                Ok(_) => ipc::Reply::ok(),
                Err(e) => ipc::Reply::error(format!("{e:#}")),
            }
        }
    }
}

/// Startet die App so, dass sie den Browser-Host überlebt.
fn start_in_background() -> Result<()> {
    let exe = std::env::current_exe()?;
    let command = || {
        let mut c = Command::new(&exe);
        c.arg("--hidden").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        c
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::{
            Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
            System::{
                Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
                Threading::{CREATE_BREAKAWAY_FROM_JOB, DETACHED_PROCESS},
            },
        };
        // Sonst erbt die App die Leitungen zum Browser und hält sie offen.
        unsafe {
            for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE] {
                SetHandleInformation(GetStdHandle(h), HANDLE_FLAG_INHERIT, 0);
            }
        }
        // Browser beenden ihre Hosts samt Kindprozessen, daher der Ausbruch aus dem Job.
        if command().creation_flags(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB).spawn().is_ok() {
            return Ok(());
        }
    }
    command().spawn()?;
    Ok(())
}
