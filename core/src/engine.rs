//! Verwaltet Liste, Warteschlange, Einstellungen und deren Speicherung.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use parking_lot::Mutex;
use reqwest::Client;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

use crate::{
    files,
    http::{self, Fail, Job, Live, Probe, Source},
    lang::{self, Lang},
    limiter::Limiter,
    model::*,
    text,
    torrent::Torrents,
};

const TICK: Duration = Duration::from_millis(500);
/// Alle wie viel Ticks laufende Downloads gesichert werden.
const SAVE_TICKS: u32 = 10;
const MAX_TORRENT_FILE: u64 = 20 << 20;

struct Active {
    live: Arc<Live>,
    cancel: CancellationToken,
    last: u64,
    speed: f64,
}

#[derive(Default)]
struct State {
    items: Vec<Item>,
    active: HashMap<u64, Active>,
    stopping: bool,
}

struct Inner {
    data: PathBuf,
    rt: Handle,
    client: Client,
    limiter: Arc<Limiter>,
    torrents: Torrents,
    settings: Mutex<Settings>,
    state: Mutex<State>,
    next_id: AtomicU64,
    /// Nur einer schreibt die Liste.
    save_lock: Mutex<()>,
    /// Nur einer sucht einen freien Dateinamen und belegt ihn.
    place_lock: Mutex<()>,
}

#[derive(Clone)]
pub struct Engine(Arc<Inner>);

enum End {
    Done,
    /// Hinter dem Link steckte eine .torrent-Datei.
    IsTorrent,
}

impl Engine {
    /// Muss innerhalb einer Tokio-Laufzeit aufgerufen werden.
    pub fn open(data: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(data.join("torrents")).with_context(|| {
            text!("{} kann nicht angelegt werden", "{} cannot be created", data.display())
        })?;
        keep_german(&data)?;
        let settings = load_settings(&data);
        lang::set(Lang::from_setting(&settings.language));
        let mut items: Vec<Item> = load(&data.join("downloads.json")).unwrap_or_default();
        for it in &mut items {
            // Was beim Beenden lief, läuft beim nächsten Start weiter.
            if it.status == Status::Running {
                it.status = Status::Queued;
            }
        }
        let next = items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        let engine = Self(Arc::new(Inner {
            data,
            rt: Handle::current(),
            client: http::client()?,
            limiter: Arc::default(),
            torrents: Torrents::default(),
            settings: Mutex::new(settings),
            state: Mutex::new(State { items, ..Default::default() }),
            next_id: AtomicU64::new(next),
            save_lock: Mutex::new(()),
            place_lock: Mutex::new(()),
        }));
        engine.apply_limits();
        engine.spawn_ticker();
        engine.pump();
        Ok(engine)
    }

    // ---- Einstellungen ----

    pub fn settings(&self) -> Settings {
        self.0.settings.lock().clone()
    }

    pub fn set_settings(&self, new: Settings) -> Result<Settings> {
        let new = new.sanitized();
        if !new.dir.is_absolute() {
            bail!(text!("Bitte einen vollständigen Ordnerpfad angeben", "Please enter a full folder path"));
        }
        std::fs::create_dir_all(&new.dir).with_context(|| {
            text!("Ordner {} kann nicht benutzt werden", "The folder {} cannot be used", new.dir.display())
        })?;
        files::write_atomic(&self.0.data.join("settings.json"), &serde_json::to_vec_pretty(&new)?)?;
        *self.0.settings.lock() = new.clone();
        lang::set(Lang::from_setting(&new.language));
        self.apply_limits();
        self.pump();
        Ok(new)
    }

    fn apply_limits(&self) {
        let s = self.settings();
        self.0.limiter.set(s.speed_limit);
        self.0.torrents.set_limits(s.speed_limit, s.upload_limit);
    }

    // ---- Hinzufügen ----

    pub fn add(&self, req: AddRequest) -> Result<u64> {
        check_dir(req.dir.as_deref())?;
        let url = req.url.trim().to_string();
        let parsed =
            url::Url::parse(&url).context(text!("Das ist kein gültiger Link", "This is not a valid link"))?;
        let kind = match parsed.scheme() {
            "http" | "https" => Kind::Http,
            "magnet" => Kind::Torrent,
            s => bail!(text!(
                "Links mit \"{s}:\" werden nicht unterstützt",
                "Links with \"{s}:\" are not supported"
            )),
        };
        {
            let mut st = self.0.state.lock();
            let open = |i: &&mut Item| i.url == url && !matches!(i.status, Status::Done | Status::Error);
            if let Some(it) = st.items.iter_mut().find(open) {
                // Schon in der Liste: höchstens die Anmeldung auffrischen.
                if req.cookies.is_some() {
                    it.cookies = req.cookies;
                }
                return Ok(it.id);
            }
        }
        let name = match kind {
            Kind::Http => req.name.clone().or_else(|| files::name_from_url(&parsed)),
            Kind::Torrent => parsed.query_pairs().find(|(k, _)| k == "dn").map(|(_, v)| v.into_owned()),
        };
        let mut item = self.new_item(kind, url, name, &req);
        item.named = req.name.is_some();
        Ok(self.push(item))
    }

    /// Fügt eine lokale .torrent-Datei hinzu.
    pub fn add_torrent_file(&self, file: &Path, dir: Option<PathBuf>) -> Result<u64> {
        check_dir(dir.as_deref())?;
        if std::fs::metadata(file)?.len() > MAX_TORRENT_FILE {
            bail!(text!(
                "Die Datei ist zu groß für eine Torrent-Datei",
                "The file is too large for a torrent file"
            ));
        }
        let bytes = std::fs::read(file)?;
        if bytes.first() != Some(&b'd') {
            bail!(text!("{} ist keine Torrent-Datei", "{} is not a torrent file", file.display()));
        }
        let name = file.file_stem().map(|s| s.to_string_lossy().into_owned());
        let req = AddRequest { dir, ..Default::default() };
        let item = self.new_item(Kind::Torrent, String::new(), name, &req);
        std::fs::write(self.meta_file(item.id), bytes)?;
        Ok(self.push(item))
    }

    /// Übernimmt einen Download aus dem Browser, aber nur, wenn er sich auch ohne den
    /// Browser laden lässt. Sonst gibt es einen Fehler und der Browser lädt selbst weiter.
    pub async fn add_from_browser(&self, req: AddRequest) -> Result<u64> {
        if !req.url.starts_with("magnet:") {
            let src = Source {
                url: req.url.clone(),
                referrer: req.referrer.clone(),
                user_agent: req.user_agent.clone(),
                cookies: req.cookies.clone(),
            };
            // Der Browser hält seinen Download solange an, also nicht ewig warten.
            let p = tokio::time::timeout(Duration::from_secs(10), http::probe(&self.0.client, &src))
                .await
                .context(text!("Der Server antwortet zu langsam", "The server responds too slowly"))?
                .map_err(|e| anyhow::anyhow!(e.message()))?;
            let wanted = req.mime.as_deref().unwrap_or("").to_ascii_lowercase();
            if p.mime == "text/html" && !wanted.is_empty() && !wanted.starts_with("text/html") {
                bail!(text!(
                    "Der Server liefert statt der Datei eine Webseite",
                    "The server sends a web page instead of the file"
                ));
            }
            if let (Some(have), Some(want)) = (p.total, req.size.filter(|s| *s > 0))
                && have != want
            {
                bail!(text!("Der Server liefert eine andere Datei", "The server sends a different file"));
            }
        }
        self.add(req)
    }

    fn new_item(&self, kind: Kind, url: String, name: Option<String>, req: &AddRequest) -> Item {
        let s = self.settings();
        let fallback = if kind == Kind::Torrent { "Torrent" } else { "download" };
        Item {
            id: self.0.next_id.fetch_add(1, Ordering::Relaxed),
            kind,
            url,
            name: name.map_or_else(|| fallback.into(), |n| files::sanitize(&n)),
            named: false,
            dir: req.dir.clone().unwrap_or(s.dir),
            path: None,
            referrer: req.referrer.clone(),
            user_agent: req.user_agent.clone(),
            cookies: req.cookies.clone(),
            total: req.size.filter(|n| *n > 0),
            downloaded: 0,
            status: if req.paused { Status::Paused } else { Status::Queued },
            error: None,
            error_en: None,
            resumable: false,
            etag: None,
            last_modified: None,
            segs: vec![],
            connections: req.connections.unwrap_or(s.connections).clamp(1, 32),
            added: now(),
            finished: None,
        }
    }

    fn push(&self, item: Item) -> u64 {
        let id = item.id;
        self.0.state.lock().items.push(item);
        self.save();
        self.pump();
        id
    }

    // ---- Steuern ----

    pub fn pause(&self, id: u64) {
        {
            let mut st = self.0.state.lock();
            let Some(it) = st.items.iter_mut().find(|i| i.id == id) else {
                return;
            };
            if !matches!(it.status, Status::Queued | Status::Running) {
                return;
            }
            it.status = Status::Paused;
            if let Some(a) = st.active.get(&id) {
                a.cancel.cancel();
            }
        }
        self.save();
        self.pump();
    }

    /// Setzt fort. Fehlgeschlagene Downloads, die nicht fortsetzbar sind, beginnen neu.
    pub fn resume(&self, id: u64) {
        self.edit(id, |it| {
            if matches!(it.status, Status::Paused | Status::Error) {
                it.status = Status::Queued;
                it.set_error(None);
            }
        });
        self.save();
        self.pump();
    }

    pub fn pause_all(&self) {
        for id in self.ids(|s| matches!(s, Status::Queued | Status::Running)) {
            self.pause(id);
        }
    }

    pub fn resume_all(&self) {
        for id in self.ids(|s| matches!(s, Status::Paused | Status::Error)) {
            self.resume(id);
        }
    }

    /// Verwirft den bisherigen Stand und lädt von vorn.
    pub async fn restart(&self, id: u64) {
        self.pause(id);
        self.wait_idle(id).await;
        if let Some(it) = self.item(id).filter(|i| i.kind == Kind::Http) {
            let _ = std::fs::remove_file(part_path(&it));
            self.edit(id, |it| {
                it.segs.clear();
                it.downloaded = 0;
                it.path = None;
                it.finished = None;
                it.status = Status::Paused;
            });
        }
        self.resume(id);
    }

    /// Entfernt einen Eintrag. Unfertiges wird immer gelöscht, fertige Dateien nur auf
    /// Wunsch und dann in den Papierkorb. Dorthin kommt auch ein unfertiger Torrent, der
    /// seit dem Start nicht lief, denn dann ist nicht bekannt, welche Dateien ihm gehören.
    pub async fn remove(&self, id: u64, delete_files: bool) -> Result<()> {
        self.pause(id);
        self.wait_idle(id).await;
        let done = self.item(id).is_some_and(|i| i.status == Status::Done);
        self.0.torrents.close(id, !done).await;
        let item = {
            let mut st = self.0.state.lock();
            let Some(pos) = st.items.iter().position(|i| i.id == id) else {
                return Ok(());
            };
            st.items.remove(pos)
        };
        self.save();
        let _ = std::fs::remove_file(self.meta_file(id));
        if item.kind == Kind::Http && !done {
            let _ = std::fs::remove_file(part_path(&item));
        }
        let ours = done || item.kind == Kind::Torrent;
        if let Some(path) = item.path.filter(|p| ours && (delete_files || !done) && p.exists()) {
            tokio::task::spawn_blocking(move || trash::delete(&path)).await?.context(text!(
                "Aus der Liste entfernt, aber die Datei ließ sich nicht löschen",
                "Removed from the list, but the file could not be deleted"
            ))?;
        }
        Ok(())
    }

    /// Nimmt alle fertigen Einträge aus der Liste, die Dateien bleiben.
    pub fn clear_done(&self) {
        let gone: Vec<u64> = self.ids(|s| s == Status::Done);
        self.0.state.lock().items.retain(|i| i.status != Status::Done);
        for id in gone {
            let _ = std::fs::remove_file(self.meta_file(id));
        }
        self.save();
    }

    /// Hält alles an und sichert den Stand. Laufendes startet beim nächsten Mal weiter.
    pub async fn shutdown(&self) {
        {
            let mut st = self.0.state.lock();
            st.stopping = true;
            st.active.values().for_each(|a| a.cancel.cancel());
        }
        for _ in 0..100 {
            if self.0.state.lock().active.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.save();
    }

    // ---- Abfragen ----

    pub fn item(&self, id: u64) -> Option<Item> {
        self.0.state.lock().items.iter().find(|i| i.id == id).cloned()
    }

    pub fn snapshot(&self) -> Snapshot {
        let st = self.0.state.lock();
        let items: Vec<ItemView> = st.items.iter().rev().map(|i| view(i, st.active.get(&i.id))).collect();
        Snapshot {
            speed: items.iter().map(|i| i.speed).sum(),
            up_speed: items.iter().map(|i| i.up_speed).sum(),
            active: items.iter().filter(|i| i.status == Status::Running).count() as u32,
            items,
        }
    }

    // ---- Innenleben ----

    fn ids(&self, want: impl Fn(Status) -> bool) -> Vec<u64> {
        let st = self.0.state.lock();
        st.items.iter().filter(|i| want(i.status)).map(|i| i.id).collect()
    }

    fn edit(&self, id: u64, f: impl FnOnce(&mut Item)) {
        if let Some(it) = self.0.state.lock().items.iter_mut().find(|i| i.id == id) {
            f(it);
        }
    }

    async fn wait_idle(&self, id: u64) {
        while self.0.state.lock().active.contains_key(&id) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn meta_file(&self, id: u64) -> PathBuf {
        self.0.data.join("torrents").join(format!("{id}.torrent"))
    }

    /// Startet wartende Downloads, solange Plätze frei sind.
    fn pump(&self) {
        let max = self.0.settings.lock().max_active as usize;
        let mut st = self.0.state.lock();
        let State { items, active, stopping } = &mut *st;
        if *stopping {
            return;
        }
        for it in items.iter_mut() {
            if active.len() >= max {
                break;
            }
            // Ein gerade erst angehaltener Download kann noch aktiv sein; er kommt dran,
            // sobald sein alter Lauf beendet ist.
            if it.status != Status::Queued || active.contains_key(&it.id) {
                continue;
            }
            it.status = Status::Running;
            let live = Arc::new(Live::default());
            live.set_segs(&it.segs);
            let cancel = CancellationToken::new();
            active.insert(
                it.id,
                Active { live: live.clone(), cancel: cancel.clone(), last: it.downloaded, speed: 0.0 },
            );
            self.0.rt.spawn(self.clone().drive(it.id, live, cancel));
        }
    }

    async fn drive(self, id: u64, live: Arc<Live>, cancel: CancellationToken) {
        let mut res = match self.item(id) {
            Some(it) if it.kind == Kind::Torrent => self.run_torrent(it, &live, &cancel).await,
            Some(it) => self.run_http(it, &live, &cancel).await,
            None => Err(Fail::Cancelled),
        };
        if let Ok(End::IsTorrent) = res {
            res = match self.item(id) {
                Some(it) => self.run_torrent(it, &live, &cancel).await,
                None => Err(Fail::Cancelled),
            };
        }
        {
            let mut st = self.0.state.lock();
            st.active.remove(&id);
            if let Some(it) = st.items.iter_mut().find(|i| i.id == id) {
                store_progress(it, &live);
                match res {
                    Ok(_) => {
                        it.status = Status::Done;
                        it.set_error(None);
                        it.finished = Some(now());
                        it.segs.clear();
                        it.cookies = None;
                        it.total = it.total.or(Some(it.downloaded));
                        it.downloaded = it.total.unwrap_or(it.downloaded);
                    }
                    Err(Fail::Cancelled) => {}
                    // Wer schon auf Pause gedrückt hat, will danach keinen Fehler sehen.
                    Err(_) if it.status == Status::Paused => {}
                    Err(e) => {
                        it.status = Status::Error;
                        it.set_error(Some(e.message()));
                    }
                }
            }
        }
        self.save();
        self.pump();
    }

    async fn run_http(&self, it: Item, live: &Arc<Live>, cancel: &CancellationToken) -> Result<End, Fail> {
        let id = it.id;
        let src = Source {
            url: it.url.clone(),
            referrer: it.referrer.clone(),
            user_agent: it.user_agent.clone(),
            cookies: it.cookies.clone(),
        };

        let part = part_path(&it);
        let intact = it.resumable
            && !it.segs.is_empty()
            && std::fs::metadata(&part).is_ok_and(|m| Some(m.len()) == it.total);

        let (file, first, it) = if intact {
            (std::fs::File::options().write(true).open(&part)?, None, it)
        } else {
            *live.phase.lock() = Some(text!("Verbinde …", "Connecting …"));
            let mut p = self.probe_patiently(&src, cancel).await?;
            if p.mime == "application/x-bittorrent" || p.name.to_ascii_lowercase().ends_with(".torrent") {
                self.save_torrent_file(id, p).await?;
                return Ok(End::IsTorrent);
            }
            let segs = http::plan(p.total, p.resumable, it.connections);
            live.set_segs(&segs);
            self.edit(id, |it| {
                if !it.named {
                    it.name = p.name.clone();
                    it.named = true;
                }
                it.total = p.total;
                it.resumable = p.resumable;
                it.etag = p.etag.take();
                it.last_modified = p.last_modified.take();
                it.segs = segs;
            });
            let it = self.item(id).ok_or(Fail::Cancelled)?;
            (files::create_part(&part_path(&it), p.total)?, p.resp.take(), it)
        };
        *live.phase.lock() = None;
        let file = Arc::new(file);
        *live.file.lock() = Some(file.clone());

        let job = Arc::new(Job {
            client: self.0.client.clone(),
            limiter: self.0.limiter.clone(),
            live: live.clone(),
            src,
            file: file.clone(),
            total: it.total,
            resumable: it.resumable,
            etag: it.etag.clone(),
            last_modified: it.last_modified.clone(),
            connections: it.connections,
        });
        let res = http::fetch(job, first, cancel).await;
        *live.file.lock() = None;
        res?;

        let engine = self.clone();
        let size = live.downloaded();
        let path = tokio::task::spawn_blocking(move || {
            file.set_len(size)?;
            file.sync_all()?;
            drop(file);
            let _guard = engine.0.place_lock.lock();
            let path = files::unique(&it.dir, &it.name);
            std::fs::rename(part_path(&it), &path)?;
            files::mark_from_web(&path);
            Ok::<_, std::io::Error>(path)
        })
        .await
        .map_err(|e| Fail::Fatal(text!("Interner Fehler: {e}", "Internal error: {e}")))??;
        self.edit(id, |it| {
            if let Some(n) = path.file_name() {
                it.name = n.to_string_lossy().into_owned();
            }
            it.total = Some(size);
            it.path = Some(path);
        });
        Ok(End::Done)
    }

    /// Kurze Aussetzer beim ersten Kontakt sollen den Download nicht gleich beenden.
    async fn probe_patiently(&self, src: &Source, cancel: &CancellationToken) -> Result<Probe, Fail> {
        let mut attempt = 0;
        loop {
            let res = tokio::select! {
                _ = cancel.cancelled() => return Err(Fail::Cancelled),
                r = http::probe(&self.0.client, src) => r,
            };
            attempt += 1;
            let wait = match res {
                Err(Fail::Transient(_, w)) if attempt < 4 => w.unwrap_or(Duration::from_secs(1 << attempt)),
                other => return other,
            };
            tokio::select! {
                _ = cancel.cancelled() => return Err(Fail::Cancelled),
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }

    async fn save_torrent_file(&self, id: u64, p: Probe) -> Result<(), Fail> {
        let mut bytes = Vec::new();
        if let Some(mut resp) = p.resp {
            while let Some(c) = resp.chunk().await.map_err(|e| e.without_url()).map_err(|e| {
                Fail::Fatal(text!("Torrent-Datei nicht ladbar: {e}", "Could not load the torrent file: {e}"))
            })? {
                bytes.extend_from_slice(&c);
                if bytes.len() as u64 > MAX_TORRENT_FILE {
                    return Err(Fail::Fatal(text!(
                        "Die Torrent-Datei ist zu groß",
                        "The torrent file is too large"
                    )));
                }
            }
        }
        std::fs::write(self.meta_file(id), bytes)?;
        self.edit(id, |it| {
            it.kind = Kind::Torrent;
            it.total = None;
        });
        Ok(())
    }

    async fn run_torrent(&self, it: Item, live: &Arc<Live>, cancel: &CancellationToken) -> Result<End, Fail> {
        let resolved = |r: crate::torrent::Resolved| {
            self.edit(it.id, |i| {
                i.name = r.name;
                i.path = Some(r.path);
                i.total = Some(r.total);
                i.resumable = true;
            });
            self.save();
        };
        self.0
            .torrents
            .run(it.id, &it.url, &self.meta_file(it.id), &it.dir, it.path.clone(), live, cancel, resolved)
            .await?;
        Ok(End::Done)
    }

    fn spawn_ticker(&self) {
        let weak = Arc::downgrade(&self.0);
        self.0.rt.spawn(async move {
            let mut n = 0u32;
            loop {
                tokio::time::sleep(TICK).await;
                let Some(inner) = weak.upgrade() else {
                    return;
                };
                let engine = Engine(inner);
                engine.measure();
                n = (n + 1) % SAVE_TICKS;
                if n == 0 {
                    engine.checkpoint().await;
                }
            }
        });
    }

    fn measure(&self) {
        let mut st = self.0.state.lock();
        for a in st.active.values_mut() {
            let have = a.live.downloaded();
            let rate = have.saturating_sub(a.last) as f64 / TICK.as_secs_f64();
            a.last = have;
            // Geglättet, damit Tempo und Restzeit nicht flackern.
            a.speed = if a.speed == 0.0 { rate } else { a.speed * 0.7 + rate * 0.3 };
            if a.speed < 1.0 {
                a.speed = 0.0;
            }
        }
    }

    /// Sichert den Stand laufender Downloads. Erst kommen die Daten sicher auf die
    /// Platte, dann der Vermerk darüber; sonst fehlten nach einem Stromausfall Stücke.
    async fn checkpoint(&self) {
        let running: Vec<_> = {
            let st = self.0.state.lock();
            st.active
                .iter()
                .filter_map(|(id, a)| Some((*id, a.live.segs(), a.live.file.lock().clone()?)))
                .collect()
        };
        if running.is_empty() {
            return;
        }
        let engine = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for (id, segs, file) in running {
                if file.sync_data().is_err() {
                    continue;
                }
                let mut st = engine.0.state.lock();
                // Inzwischen beendete Läufe haben ihren Endstand schon selbst vermerkt.
                if !st.active.contains_key(&id) {
                    continue;
                }
                if let Some(it) = st.items.iter_mut().find(|i| i.id == id) {
                    it.downloaded = segs.iter().map(|s| s.pos - s.start).sum();
                    it.segs = segs;
                }
            }
            engine.save();
        })
        .await;
    }

    fn save(&self) {
        let _guard = self.0.save_lock.lock();
        let json = serde_json::to_vec(&self.0.state.lock().items);
        let path = self.0.data.join("downloads.json");
        if let Err(e) = json.map_err(Into::into).and_then(|j| files::write_atomic(&path, &j)) {
            eprintln!("Liste konnte nicht gespeichert werden: {e:#}");
        }
    }
}

fn check_dir(dir: Option<&Path>) -> Result<()> {
    if dir.is_some_and(|d| !d.is_absolute()) {
        bail!(text!("Bitte einen vollständigen Ordnerpfad angeben", "Please enter a full folder path"));
    }
    Ok(())
}

/// Liest die Einstellungen; auch der Browser-Host braucht daraus die Sprache.
pub fn load_settings(data: &Path) -> Settings {
    load::<Settings>(&data.join("settings.json")).unwrap_or_default().sanitized()
}

/// Version 0.1 gab es nur auf Deutsch. Wer sie benutzt hat, soll nach dem Update nicht
/// plötzlich Englisch vor sich haben; nur neue Installationen richten sich nach Windows.
fn keep_german(data: &Path) -> Result<()> {
    let file = data.join("settings.json");
    let mut settings: serde_json::Value = load(&file).unwrap_or_else(|| serde_json::json!({}));
    let Some(map) = settings.as_object_mut().filter(|m| !m.contains_key("language")) else {
        return Ok(());
    };
    let used = ["settings.json", "downloads.json", "native-host.json"].iter().any(|f| data.join(f).exists());
    map.insert("language".into(), if used { "de" } else { "system" }.into());
    files::write_atomic(&file, &serde_json::to_vec_pretty(&settings)?)
}

fn load<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            // Beschädigte Datei aufheben statt sie beim nächsten Speichern zu überschreiben.
            eprintln!("{} ist beschädigt: {e}", path.display());
            let _ = std::fs::rename(path, path.with_extension("defekt.json"));
            None
        }
    }
}

/// Unfertige Dateien tragen die Nummer im Namen, damit sich gleichnamige nie stören.
pub fn part_path(it: &Item) -> PathBuf {
    it.dir.join(format!("{}.{}.gldpart", it.name, it.id))
}

fn store_progress(it: &mut Item, live: &Live) {
    if let Some(t) = *live.torrent.lock() {
        it.downloaded = t.have;
        it.total = Some(t.total).filter(|t| *t > 0).or(it.total);
    } else {
        let segs = live.segs();
        if !segs.is_empty() {
            it.downloaded = live.downloaded();
            it.segs = segs;
        }
    }
}

fn view(it: &Item, active: Option<&Active>) -> ItemView {
    let mut v = ItemView {
        id: it.id,
        kind: it.kind,
        url: it.url.clone(),
        name: it.name.clone(),
        dir: it.dir.clone(),
        path: it.path.clone(),
        total: it.total,
        downloaded: it.downloaded,
        status: it.status,
        error: it.error_text().map(Into::into),
        resumable: it.resumable,
        speed: 0,
        up_speed: 0,
        eta: None,
        connections: 0,
        phase: None,
        done: vec![],
        added: it.added,
        finished: it.finished,
    };
    let mut segs = None;
    if let Some(a) = active.filter(|_| it.status == Status::Running) {
        v.phase = a.live.phase.lock().as_ref().map(ToString::to_string);
        if let Some(t) = *a.live.torrent.lock() {
            v.total = Some(t.total).filter(|t| *t > 0).or(v.total);
            (v.downloaded, v.speed, v.up_speed, v.connections) = (t.have, t.down, t.up, t.peers);
        } else {
            let s = a.live.segs();
            if !s.is_empty() {
                v.downloaded = s.iter().map(|s| s.pos - s.start).sum();
            }
            v.speed = a.speed as u64;
            v.connections = a.live.conns.load(Ordering::Relaxed);
            segs = Some(s);
        }
        v.eta = v.total.filter(|_| v.speed > 0).map(|t| t.saturating_sub(v.downloaded) / v.speed);
    }
    if let Some(total) = v.total.filter(|t| *t > 0) {
        let segs = segs.as_ref().unwrap_or(&it.segs);
        v.done = segs
            .iter()
            .filter(|s| s.pos > s.start)
            .map(|s| (s.start as f64 / total as f64, s.pos as f64 / total as f64))
            .collect();
    }
    v
}
