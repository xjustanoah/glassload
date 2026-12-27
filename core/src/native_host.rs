//! "Native Messaging": Der Browser startet dieses Programm und spricht über stdin/stdout
//! mit ihm. Nachrichten sind JSON mit vorangestellter Länge (4 Byte).

use std::{
    io::{Read, Write},
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

use crate::{
    ipc::{self, Reply, Request},
    text,
};

pub const HOST_NAME: &str = "app.glassload.host";
/// Ergibt sich aus dem "key" in extension/manifest.json und ist damit überall gleich.
pub const EXTENSION_ID: &str = "ckpfddobmjojgbibdcgnjhccmienjapc";

/// Hat uns der Browser gestartet? Er übergibt die Herkunft als erstes Argument.
pub fn is_host_call(args: &[String]) -> bool {
    args.get(1).is_some_and(|a| a.starts_with("chrome-extension://"))
}

pub fn read_message(r: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    if r.read_exact(&mut len).is_err() {
        return Ok(None);
    }
    let len = u32::from_ne_bytes(len) as usize;
    if len > 1 << 20 {
        bail!("Nachricht zu groß");
    }
    let mut buf = vec![0; len];
    r.read_exact(&mut buf)?;
    Ok(Some(buf))
}

pub fn write_message(w: &mut impl Write, body: &[u8]) -> Result<()> {
    w.write_all(&(body.len() as u32).to_ne_bytes())?;
    w.write_all(body)?;
    w.flush()?;
    Ok(())
}

/// Hauptschleife des Hosts. `start_app` startet die App im Hintergrund.
pub fn run(data: &Path, start_app: impl Fn() -> Result<()>) -> Result<()> {
    let (mut stdin, mut stdout) = (std::io::stdin().lock(), std::io::stdout().lock());
    while let Some(msg) = read_message(&mut stdin)? {
        let reply = match serde_json::from_slice::<Request>(&msg) {
            Ok(req) => forward(data, &req, &start_app).unwrap_or_else(Reply::error),
            Err(e) => Reply::error(text!("Ungültige Anfrage: {e}", "Invalid request: {e}")),
        };
        write_message(&mut stdout, &serde_json::to_vec(&reply)?)?;
    }
    Ok(())
}

fn forward(data: &Path, req: &Request, start_app: &impl Fn() -> Result<()>) -> Result<Reply> {
    if ipc::call(data, &Request::Ping).is_err() {
        // Nur nachsehen, ob die App läuft, soll sie nicht starten.
        if matches!(req, Request::Ping) {
            return Ok(Reply {
                error: Some(text!("App läuft nicht", "App is not running").to_string()),
                ..Reply::ok()
            });
        }
        start_app()
            .context(text!("GlassLoad konnte nicht gestartet werden", "GlassLoad could not be started"))?;
        let begin = Instant::now();
        while ipc::call(data, &Request::Ping).is_err() {
            if begin.elapsed() > Duration::from_secs(15) {
                bail!(text!("GlassLoad antwortet nicht", "GlassLoad does not respond"));
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    ipc::call(data, req)
}

/// Meldet den Host bei Chrome, Edge, Brave und Chromium an (nur für diesen Benutzer).
#[cfg(windows)]
pub fn register(data: &Path, exe: &Path) -> Result<()> {
    use winreg::{RegKey, enums::HKEY_CURRENT_USER};
    let manifest = serde_json::json!({
        "name": HOST_NAME,
        "description": "GlassLoad Download-Manager",
        "path": exe,
        "type": "stdio",
        "allowed_origins": [format!("chrome-extension://{EXTENSION_ID}/")],
    });
    let file = data.join("native-host.json");
    std::fs::write(&file, serde_json::to_vec_pretty(&manifest)?)?;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    for browser in [r"Google\Chrome", r"Chromium", r"Microsoft\Edge", r"BraveSoftware\Brave-Browser"] {
        let (key, _) = hkcu.create_subkey(format!(r"Software\{browser}\NativeMessagingHosts\{HOST_NAME}"))?;
        key.set_value("", &file.as_os_str())?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn register(_: &Path, _: &Path) -> Result<()> {
    Ok(())
}
