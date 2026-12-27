//! Verbindung zwischen dem kurzlebigen Browser-Host und der laufenden App.
//!
//! Die App lauscht auf einem zufälligen lokalen Port und legt Port und Schlüssel in
//! ihrem Datenordner ab, den nur das eigene Benutzerkonto lesen kann. Beide Seiten
//! weisen sich mit dem Schlüssel aus, bevor Links oder Cookies übertragen werden. So
//! kann weder eine Webseite noch ein fremdes Programm auf dem Port mitspielen.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use crate::{files, lang, model::AddRequest, text};

const MAX_LINE: u64 = 1 << 20;

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "cmd", rename_all = "lowercase")]
pub enum Request {
    Ping,
    /// Fenster nach vorn holen.
    Show,
    Add(Box<AddRequest>),
}

#[derive(Serialize, Deserialize, Debug, Default)]
pub struct Reply {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Sprache der App; die Erweiterung richtet sich danach.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
}

impl Reply {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
            version: Some(env!("CARGO_PKG_VERSION").into()),
            lang: Some(lang::current().code().into()),
        }
    }

    pub fn error(e: impl ToString) -> Self {
        Self { ok: false, error: Some(e.to_string()), ..Self::ok() }
    }
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
}

fn endpoint_file(data: &Path) -> PathBuf {
    data.join("ipc.json")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random() -> String {
    hex(&rand::random::<[u8; 32]>())
}

fn proof(token: &str, role: &str, nonce: &str) -> String {
    hex(&Sha256::digest(format!("{role}:{token}:{nonce}")))
}

/// Startet den Empfang. `handle` beantwortet jede geprüfte Anfrage.
pub async fn serve<F, Fut>(data: &Path, handle: F) -> Result<()>
where
    F: Fn(Request) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Reply> + Send + 'static,
{
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let ep = Endpoint { port: listener.local_addr()?.port(), token: random() };
    files::write_atomic(&endpoint_file(data), &serde_json::to_vec(&ep)?)?;
    let token: std::sync::Arc<str> = ep.token.into();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            let (token, handle) = (token.clone(), handle.clone());
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(60), answer(sock, &token, handle)).await;
            });
        }
    });
    Ok(())
}

async fn answer<F, Fut>(mut sock: tokio::net::TcpStream, token: &str, handle: F) -> Result<()>
where
    F: Fn(Request) -> Fut,
    Fut: Future<Output = Reply>,
{
    let (r, mut w) = sock.split();
    let mut r = tokio::io::BufReader::new(r.take(MAX_LINE));
    let mut nonce = String::new();
    r.read_line(&mut nonce).await?;
    let ours = random();
    let hello = format!("{} {ours}\n", proof(token, "app", nonce.trim()));
    w.write_all(hello.as_bytes()).await?;

    let mut line = String::new();
    r.read_line(&mut line).await?;
    if line.trim() != proof(token, "host", &ours) {
        bail!("falscher Schlüssel");
    }
    line.clear();
    r.read_line(&mut line).await?;
    let reply = match serde_json::from_str(&line) {
        Ok(req) => handle(req).await,
        Err(e) => Reply::error(text!("Ungültige Anfrage: {e}", "Invalid request: {e}")),
    };
    let mut out = serde_json::to_vec(&reply)?;
    out.push(b'\n');
    w.write_all(&out).await?;
    Ok(())
}

/// Gegenstück im Host (blockierend). Fehler heißt: Die App läuft nicht.
pub fn call(data: &Path, req: &Request) -> Result<Reply> {
    let ep: Endpoint = serde_json::from_slice(&std::fs::read(endpoint_file(data))?)?;
    let addr = SocketAddr::from(([127, 0, 0, 1], ep.port));
    let mut sock = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
    sock.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut r = BufReader::new(sock.try_clone()?.take(MAX_LINE));

    let ours = random();
    writeln!(sock, "{ours}")?;
    let mut line = String::new();
    r.read_line(&mut line)?;
    let (theirs, nonce) = line.trim().split_once(' ').context("fremder Dienst")?;
    if theirs != proof(&ep.token, "app", &ours) {
        bail!("fremder Dienst");
    }
    let body = serde_json::to_string(req)?;
    sock.write_all(format!("{}\n{body}\n", proof(&ep.token, "host", nonce)).as_bytes())?;

    // Die App prüft den Link erst beim Server, das darf etwas dauern.
    sock.set_read_timeout(Some(Duration::from_secs(40)))?;
    line.clear();
    r.read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}
