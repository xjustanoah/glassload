//! HTTP-Downloads über mehrere Verbindungen.

use std::{
    fs::File,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use parking_lot::Mutex;
use reqwest::{
    Client, Response, StatusCode,
    header::{self, HeaderMap},
};
use tokio::{task::JoinSet, time::Instant};
use tokio_util::sync::CancellationToken;

use crate::{files, lang::Text, limiter::Limiter, model::Seg, text};

/// Kleiner wird ein Abschnitt nicht geteilt, das lohnt den Verbindungsaufbau nicht.
pub const MIN_SPLIT: u64 = 1 << 20;
const BUFFER: usize = 256 << 10;
const FLUSH_EVERY: Duration = Duration::from_millis(300);
const MAX_ATTEMPTS: u32 = 6;
const MAX_REFUSALS: u32 = 3;
pub const DEFAULT_USER_AGENT: &str = concat!("GlassLoad/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone)]
pub enum Fail {
    Cancelled,
    /// Erneuter Versuch lohnt sich.
    Transient(Text, Option<Duration>),
    /// Vom Server abgelehnt. Mitten im Download oft nur, weil er die vorige Verbindung
    /// noch zählt; darum gibt es dann ein paar neue Versuche.
    Refused(Text),
    Fatal(Text),
}

impl Fail {
    pub fn message(&self) -> Text {
        match self {
            Fail::Cancelled => text!("Abgebrochen", "Canceled"),
            Fail::Transient(m, _) | Fail::Refused(m) | Fail::Fatal(m) => m.clone(),
        }
    }
}

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        Fail::Fatal(Text::build(|| format!("{e:#}")))
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Fail::Fatal(io_message(&e))
    }
}

fn io_message(e: &std::io::Error) -> Text {
    match e.kind() {
        std::io::ErrorKind::StorageFull => {
            text!("Auf dem Laufwerk ist nicht genug Platz", "There is not enough space on the drive")
        }
        std::io::ErrorKind::PermissionDenied => text!("Kein Schreibzugriff: {e}", "No write access: {e}"),
        _ => text!("Dateifehler: {e}", "File error: {e}"),
    }
}

fn net_fail(e: reqwest::Error) -> Fail {
    let e = e.without_url();
    if e.is_builder() || e.is_redirect() {
        return Fail::Fatal(text!("Anfrage nicht möglich: {e}", "Request not possible: {e}"));
    }
    let refused = std::iter::successors(Some(&e as &dyn std::error::Error), |e| e.source())
        .filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|e| e.kind() == std::io::ErrorKind::ConnectionRefused);
    let msg = if e.is_timeout() {
        text!("Der Server antwortet nicht", "The server does not respond")
    } else if refused {
        text!("Der Server lehnt die Verbindung ab", "The server refuses the connection")
    } else if e.is_connect() {
        text!(
            "Server nicht erreichbar. Bitte Link und Internetverbindung prüfen.",
            "Server not reachable. Please check the link and your internet connection."
        )
    } else {
        text!("Die Verbindung ist abgebrochen", "The connection was lost")
    };
    Fail::Transient(msg, None)
}

pub fn client() -> anyhow::Result<Client> {
    Ok(Client::builder()
        .user_agent(DEFAULT_USER_AGENT)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(45))
        .redirect(reqwest::redirect::Policy::limited(20))
        .build()?)
}

/// Woher geladen wird, samt allem, was der Browser mitgeschickt hätte.
#[derive(Clone, Debug, Default)]
pub struct Source {
    pub url: String,
    pub referrer: Option<String>,
    pub user_agent: Option<String>,
    pub cookies: Option<String>,
}

async fn get(client: &Client, src: &Source, range: String) -> Result<Response, Fail> {
    let mut req = client
        .get(&src.url)
        .header(header::RANGE, range)
        .header(header::ACCEPT, "*/*")
        // Komprimierte Antworten hätten andere Längen und Positionen.
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some(r) = src.referrer.as_deref().filter(|r| r.starts_with("http")) {
        req = req.header(header::REFERER, r);
    }
    if let Some(ua) = src.user_agent.as_deref().filter(|u| !u.is_empty()) {
        req = req.header(header::USER_AGENT, ua);
    }
    if let Some(c) = src.cookies.as_deref().filter(|c| !c.is_empty()) {
        // reqwest entfernt den Header bei Weiterleitungen auf fremde Server selbst.
        req = req.header(header::COOKIE, c);
    }
    req.send().await.map_err(net_fail)
}

fn status_fail(status: StatusCode, headers: &HeaderMap) -> Fail {
    let code = status.as_u16();
    let retry_after = text(headers, header::RETRY_AFTER)
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| Duration::from_secs(s.min(120)));
    match code {
        408 | 425 | 429 | 500..=599 => Fail::Transient(
            text!("Server überlastet oder gestört ({code})", "Server overloaded or out of order ({code})"),
            retry_after,
        ),
        401 | 403 => Fail::Refused(text!(
            "Zugriff verweigert ({code}). Der Link ist abgelaufen oder braucht eine Anmeldung im Browser.",
            "Access denied ({code}). The link has expired or needs a sign-in in the browser."
        )),
        404 | 410 => Fail::Refused(text!("Datei nicht gefunden ({code})", "File not found ({code})")),
        _ => Fail::Refused(text!(
            "Der Server antwortet mit Fehler {code}",
            "The server responds with error {code}"
        )),
    }
}

fn text(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    headers.get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
}

/// "bytes 0-99/1234" → (0, Some(1234))
fn content_range(headers: &HeaderMap) -> Option<(u64, Option<u64>)> {
    let v = text(headers, header::CONTENT_RANGE)?;
    let (range, total) = v.trim().strip_prefix("bytes")?.trim().split_once('/')?;
    let start = range.split_once('-').and_then(|(s, _)| s.trim().parse().ok());
    Some((start.unwrap_or(0), total.trim().parse().ok()))
}

fn strong_etag(headers: &HeaderMap) -> Option<String> {
    text(headers, header::ETAG).filter(|e| !e.starts_with("W/"))
}

/// Erste Antwort des Servers; ihr Datenstrom wird direkt weiterverwendet.
pub struct Probe {
    pub resp: Option<Response>,
    pub total: Option<u64>,
    pub resumable: bool,
    pub name: String,
    pub mime: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

pub async fn probe(client: &Client, src: &Source) -> Result<Probe, Fail> {
    let resp = get(client, src, "bytes=0-".into()).await?;
    let h = resp.headers();
    let mime = text(h, header::CONTENT_TYPE)
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let mut name = text(h, header::CONTENT_DISPOSITION)
        .and_then(|d| files::name_from_disposition(&d))
        .or_else(|| files::name_from_url(resp.url()))
        .map(|n| files::sanitize(&n))
        .unwrap_or_else(|| "download".into());
    if !name.contains('.')
        && let Some(ext) = files::ext_for_mime(&mime)
    {
        name = format!("{name}.{ext}");
    }

    let etag = strong_etag(h);
    let last_modified = text(h, header::LAST_MODIFIED);
    let (total, resumable, empty) = match resp.status() {
        StatusCode::PARTIAL_CONTENT => match content_range(h) {
            Some((0, Some(total))) => (Some(total), true, false),
            _ => (None, false, false),
        },
        StatusCode::OK => {
            let len = text(h, header::CONTENT_LENGTH).and_then(|v| v.parse().ok());
            (len, false, len == Some(0))
        }
        // Leere Dateien haben kein erstes Byte, das man anfordern könnte.
        StatusCode::RANGE_NOT_SATISFIABLE if matches!(content_range(h), Some((_, Some(0)))) => {
            (Some(0), false, true)
        }
        s => return Err(status_fail(s, h)),
    };
    Ok(Probe { resp: (!empty).then_some(resp), total, resumable, name, mime, etag, last_modified })
}

#[derive(Clone, Copy)]
struct Slot {
    seg: Seg,
    busy: bool,
}

/// Laufender Zustand, den Oberfläche und Speicherung mitlesen.
#[derive(Default)]
pub struct Live {
    slots: Mutex<Vec<Slot>>,
    pub conns: AtomicU32,
    pub phase: Mutex<Option<Text>>,
    pub file: Mutex<Option<Arc<File>>>,
    pub torrent: Mutex<Option<TorrentLive>>,
}

#[derive(Clone, Copy, Default)]
pub struct TorrentLive {
    pub total: u64,
    pub have: u64,
    pub down: u64,
    pub up: u64,
    pub peers: u32,
}

impl Live {
    pub fn set_segs(&self, segs: &[Seg]) {
        *self.slots.lock() = segs.iter().map(|s| Slot { seg: *s, busy: false }).collect();
    }

    pub fn segs(&self) -> Vec<Seg> {
        self.slots.lock().iter().map(|s| s.seg).collect()
    }

    pub fn downloaded(&self) -> u64 {
        self.slots.lock().iter().map(|s| s.seg.pos - s.seg.start).sum()
    }

    fn complete(&self) -> bool {
        self.slots.lock().iter().all(|s| s.seg.left() == 0)
    }

    /// Holt Arbeit: erst freie Abschnitte, sonst wird der größte laufende halbiert.
    fn claim(&self, may_split: bool) -> Option<usize> {
        let mut slots = self.slots.lock();
        if let Some(i) = slots.iter().position(|s| !s.busy && s.seg.left() > 0) {
            slots[i].busy = true;
            return Some(i);
        }
        if !may_split {
            return None;
        }
        let i = (0..slots.len()).max_by_key(|i| slots[*i].seg.left())?;
        let seg = slots[i].seg;
        if seg.left() < 2 * MIN_SPLIT {
            return None;
        }
        let mid = seg.pos + seg.left() / 2;
        slots[i].seg.end = mid;
        slots.push(Slot { seg: Seg { start: mid, end: seg.end, pos: mid }, busy: true });
        Some(slots.len() - 1)
    }

    fn release(&self, i: usize) {
        self.slots.lock()[i].busy = false;
    }

    fn seg(&self, i: usize) -> Seg {
        self.slots.lock()[i].seg
    }

    /// Verlässt die Gruppe, außer man ist die letzte Verbindung.
    fn try_leave(&self) -> bool {
        self.conns.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n > 1).then(|| n - 1)).is_ok()
    }
}

pub struct Job {
    pub client: Client,
    pub limiter: Arc<Limiter>,
    pub live: Arc<Live>,
    pub src: Source,
    pub file: Arc<File>,
    pub total: Option<u64>,
    pub resumable: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub connections: u32,
}

/// Teilt eine Datei gleichmäßig auf.
pub fn plan(total: Option<u64>, resumable: bool, connections: u32) -> Vec<Seg> {
    let Some(total) = total else {
        return vec![Seg { start: 0, end: u64::MAX, pos: 0 }];
    };
    let n = if resumable { (total / MIN_SPLIT).clamp(1, connections.max(1) as u64) } else { 1 };
    (0..n)
        .map(|i| {
            let start = (total as u128 * i as u128 / n as u128) as u64;
            let end = (total as u128 * (i as u128 + 1) / n as u128) as u64;
            Seg { start, end, pos: start }
        })
        .collect()
}

/// Lädt alle offenen Abschnitte. `first` ist der schon offene Datenstrom ab Byte 0.
pub async fn fetch(
    job: Arc<Job>,
    mut first: Option<Response>,
    cancel: &CancellationToken,
) -> Result<(), Fail> {
    let mut workers = if job.resumable { job.connections.max(1) } else { 1 };
    let mut idle_rounds = 0;
    loop {
        let before = job.live.downloaded();
        let stop = cancel.child_token();
        let mut set = JoinSet::new();
        // Erst alles verteilen, dann starten: So weiß jede Verbindung, ob sie allein ist.
        let work: Vec<usize> = (0..workers).map_while(|_| job.live.claim(job.resumable)).collect();
        job.live.conns.store(work.len() as u32, Ordering::SeqCst);
        for idx in work {
            set.spawn(worker(job.clone(), idx, first.take(), stop.clone()));
        }
        let mut fail = None;
        while let Some(r) = set.join_next().await {
            match r {
                Ok(Ok(())) | Ok(Err(Fail::Cancelled)) => {}
                Ok(Err(e)) => {
                    if matches!(e, Fail::Fatal(_)) {
                        stop.cancel();
                    }
                    if !matches!(fail, Some(Fail::Fatal(_))) {
                        fail = Some(e);
                    }
                }
                Err(e) => fail = Some(Fail::Fatal(text!("Interner Fehler: {e}", "Internal error: {e}"))),
            }
        }
        job.live.conns.store(0, Ordering::SeqCst);

        if job.live.complete() {
            return Ok(());
        }
        if cancel.is_cancelled() {
            return Err(Fail::Cancelled);
        }
        if let Some(e @ Fail::Fatal(_)) = fail {
            return Err(e);
        }
        // Übrig gebliebene Abschnitte noch einmal mit weniger Verbindungen versuchen.
        idle_rounds = if job.live.downloaded() > before { 0 } else { idle_rounds + 1 };
        if idle_rounds >= 2 {
            return Err(fail.unwrap_or_else(|| {
                Fail::Transient(text!("Download kommt nicht voran", "The download makes no progress"), None)
            }));
        }
        workers = (workers / 2).max(1);
    }
}

async fn worker(
    job: Arc<Job>,
    mut idx: usize,
    mut open: Option<Response>,
    stop: CancellationToken,
) -> Result<(), Fail> {
    let live = &job.live;
    let mut attempts = 0;
    loop {
        let before = live.seg(idx).pos;
        let res = fill(&job, idx, open.take(), &stop).await;
        let (msg, wait) = match res {
            Ok(()) => {
                attempts = 0;
                live.release(idx);
                match live.claim(job.resumable) {
                    Some(next) => {
                        idx = next;
                        continue;
                    }
                    None => {
                        live.try_leave();
                        return Ok(());
                    }
                }
            }
            Err(Fail::Transient(m, w)) => (m, w),
            Err(Fail::Refused(m)) => {
                // Manche Server erlauben nur wenige Verbindungen und lehnen den Rest mit
                // 403 o. Ä. ab. Solange andere laufen, ist das kein Fehler.
                if live.try_leave() {
                    live.release(idx);
                    return Ok(());
                }
                if attempts >= MAX_REFUSALS {
                    live.release(idx);
                    return Err(Fail::Fatal(m));
                }
                (m, None)
            }
            Err(e) => {
                live.release(idx);
                return Err(e);
            }
        };
        attempts = if live.seg(idx).pos > before && job.resumable { 1 } else { attempts + 1 };
        if attempts >= 2 && live.try_leave() {
            live.release(idx);
            return Ok(());
        }
        if attempts >= MAX_ATTEMPTS {
            live.release(idx);
            return Err(Fail::Transient(msg, None));
        }
        let wait = wait.unwrap_or(Duration::from_millis(500 << attempts.min(6)));
        tokio::select! {
            _ = stop.cancelled() => {
                live.release(idx);
                return Err(Fail::Cancelled);
            }
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

/// Lädt einen Abschnitt zu Ende (oder bis zum Fehler; Geschriebenes bleibt gültig).
async fn fill(job: &Job, idx: usize, open: Option<Response>, stop: &CancellationToken) -> Result<(), Fail> {
    let mut resp = match open {
        Some(r) => r,
        None => {
            if !job.resumable {
                job.live.slots.lock()[idx].seg.pos = 0;
                job.file.set_len(job.total.unwrap_or(0))?;
            }
            let seg = job.live.seg(idx);
            tokio::select! {
                _ = stop.cancelled() => return Err(Fail::Cancelled),
                r = reopen(job, seg) => r?,
            }
        }
    };

    let mut buf: Vec<u8> = Vec::with_capacity(BUFFER + (64 << 10));
    let mut last_flush = Instant::now();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = stop.cancelled() => {
                flush(job, idx, buf).await?;
                return Err(Fail::Cancelled);
            }
            c = resp.chunk() => c,
        };
        match chunk {
            Ok(Some(c)) => {
                buf.extend_from_slice(&c);
                let seg = job.live.seg(idx);
                let full = buf.len() as u64 >= seg.left();
                if full || buf.len() >= BUFFER || last_flush.elapsed() >= FLUSH_EVERY {
                    buf = flush(job, idx, buf).await?;
                    last_flush = Instant::now();
                }
                if full {
                    return Ok(());
                }
                tokio::select! {
                    _ = stop.cancelled() => {}
                    _ = job.limiter.take(c.len()) => {}
                }
            }
            Ok(None) => {
                flush(job, idx, buf).await?;
                let mut slots = job.live.slots.lock();
                let seg = &mut slots[idx].seg;
                if seg.end == u64::MAX {
                    // Größe war unbekannt: Das Ende des Stroms ist das Ende der Datei.
                    seg.end = seg.pos;
                }
                return if seg.left() == 0 {
                    Ok(())
                } else {
                    Err(Fail::Transient(
                        text!("Verbindung zu früh beendet", "The connection ended too early"),
                        None,
                    ))
                };
            }
            Err(e) => {
                flush(job, idx, buf).await?;
                return Err(net_fail(e));
            }
        }
    }
}

async fn reopen(job: &Job, seg: Seg) -> Result<Response, Fail> {
    let range = if job.resumable { format!("bytes={}-{}", seg.pos, seg.end - 1) } else { "bytes=0-".into() };
    let resp = get(&job.client, &job.src, range).await?;
    let status = resp.status();
    if !job.resumable && status.is_success() {
        return Ok(resp);
    }
    let changed = || {
        Fail::Fatal(text!(
            "Die Datei auf dem Server hat sich geändert. Bitte neu herunterladen.",
            "The file on the server has changed. Please download it again."
        ))
    };
    match status {
        StatusCode::PARTIAL_CONTENT => {
            let h = resp.headers();
            let Some((start, total)) = content_range(h) else {
                return Err(Fail::Fatal(text!(
                    "Ungültige Antwort des Servers (Content-Range)",
                    "Invalid response from the server (Content-Range)"
                )));
            };
            if start != seg.pos || (total.is_some() && total != job.total) {
                return Err(changed());
            }
            // Spiegelserver liefern oft verschiedene ETags für dieselbe Datei. Deshalb
            // zählt zuerst das Änderungsdatum, der ETag nur, wenn es keines gibt.
            let differs = match (&job.last_modified, text(h, header::LAST_MODIFIED)) {
                (Some(a), Some(b)) => *a != b,
                _ => matches!((&job.etag, strong_etag(h)), (Some(a), Some(b)) if *a != b),
            };
            if differs { Err(changed()) } else { Ok(resp) }
        }
        StatusCode::OK => Err(Fail::Fatal(text!(
            "Der Server unterstützt das Fortsetzen nicht mehr. Bitte neu herunterladen.",
            "The server no longer supports resuming. Please download the file again."
        ))),
        StatusCode::RANGE_NOT_SATISFIABLE => Err(changed()),
        s => Err(status_fail(s, resp.headers())),
    }
}

/// Schreibt den Puffer an die Position des Abschnitts und gibt ihn geleert zurück.
async fn flush(job: &Job, idx: usize, mut buf: Vec<u8>) -> Result<Vec<u8>, Fail> {
    if buf.is_empty() {
        return Ok(buf);
    }
    let seg = job.live.seg(idx);
    let n = (buf.len() as u64).min(seg.left()) as usize;
    let file = job.file.clone();
    let buf = tokio::task::spawn_blocking(move || {
        write_at(&file, &buf[..n], seg.pos)?;
        buf.clear();
        Ok::<_, std::io::Error>(buf)
    })
    .await
    .map_err(|e| Fail::Fatal(text!("Interner Fehler: {e}", "Internal error: {e}")))??;
    let mut slots = job.live.slots.lock();
    let seg = &mut slots[idx].seg;
    seg.pos = (seg.pos + n as u64).min(seg.end);
    Ok(buf)
}

#[cfg(windows)]
fn write_at(file: &File, mut data: &[u8], mut at: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !data.is_empty() {
        let n = file.seek_write(data, at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        data = &data[n..];
        at += n as u64;
    }
    Ok(())
}

#[cfg(not(windows))]
fn write_at(file: &File, data: &[u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, data, at)
}
