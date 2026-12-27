//! Prüft den Kern gegen einen kleinen Webserver mit einstellbaren Macken.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use glassload_core::{AddRequest, Engine, Item, Lang, Settings, Status, engine::part_path, ipc, lang};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

const MB: usize = 1 << 20;

fn data(len: usize) -> Arc<Vec<u8>> {
    // Nicht periodisch, damit vertauschte Abschnitte auffallen.
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    Arc::new(
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect(),
    )
}

struct Srv {
    port: u16,
    body: Mutex<Arc<Vec<u8>>>,
    ranges: AtomicBool,
    send_length: AtomicBool,
    /// Trennt jede n-te Antwort nach der Hälfte.
    drop_every: AtomicU32,
    max_conns: AtomicU32,
    /// Pause je 64 KiB in ms.
    delay: AtomicU64,
    headers: Mutex<String>,
    need_cookie: Mutex<Option<String>>,
    status: AtomicU32,
    conns: AtomicU32,
    peak: AtomicU32,
    sent: AtomicU64,
    requests: AtomicU32,
}

impl Srv {
    async fn start(body: Arc<Vec<u8>>) -> Arc<Self> {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let s = Arc::new(Srv {
            port: l.local_addr().unwrap().port(),
            body: Mutex::new(body),
            ranges: true.into(),
            send_length: true.into(),
            drop_every: 0.into(),
            max_conns: u32::MAX.into(),
            delay: 0.into(),
            headers: Mutex::default(),
            need_cookie: Mutex::default(),
            status: 0.into(),
            conns: 0.into(),
            peak: 0.into(),
            sent: 0.into(),
            requests: 0.into(),
        });
        let srv = s.clone();
        tokio::spawn(async move {
            while let Ok((sock, _)) = l.accept().await {
                let s = srv.clone();
                tokio::spawn(async move {
                    let n = s.conns.fetch_add(1, SeqCst) + 1;
                    s.peak.fetch_max(n, SeqCst);
                    let _ = s.answer(sock, n).await;
                    s.conns.fetch_sub(1, SeqCst);
                });
            }
        });
        s
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{path}", self.port)
    }

    async fn answer(&self, mut sock: tokio::net::TcpStream, n: u32) -> std::io::Result<()> {
        let (r, mut w) = sock.split();
        let mut lines = BufReader::new(r).lines();
        let (mut range, mut cookie) = (None, String::new());
        while let Some(l) = lines.next_line().await?.filter(|l| !l.is_empty()) {
            let low = l.to_ascii_lowercase();
            if let Some(v) = low.strip_prefix("range: bytes=") {
                let (a, b) = v.split_once('-').unwrap();
                range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().ok()));
            }
            if low.starts_with("cookie: ") {
                cookie = l[8..].to_string();
            }
        }
        let nr = self.requests.fetch_add(1, SeqCst) + 1;
        let body = self.body.lock().unwrap().clone();
        let extra = self.headers.lock().unwrap().clone();
        let fixed = self.status.load(SeqCst);
        if fixed != 0 || n > self.max_conns.load(SeqCst) {
            let code = if fixed != 0 { fixed } else { 403 };
            let m = format!("HTTP/1.1 {code} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return w.write_all(m.as_bytes()).await;
        }
        if self.need_cookie.lock().unwrap().as_ref().is_some_and(|c| *c != cookie) {
            return w
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 5\r\nConnection: close\r\n\r\nLogin")
                .await;
        }
        let total = body.len();
        let (head, from, to) = match range.filter(|_| self.ranges.load(SeqCst)) {
            Some((a, _)) if a >= total => {
                let m = format!(
                    "HTTP/1.1 416 X\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                return w.write_all(m.as_bytes()).await;
            }
            Some((a, b)) => {
                let end = b.map_or(total, |b| (b + 1).min(total));
                (format!("206 Partial Content\r\nContent-Range: bytes {a}-{}/{total}", end - 1), a, end)
            }
            None => ("200 OK".into(), 0, total),
        };
        let len = if self.send_length.load(SeqCst) {
            format!("Content-Length: {}\r\n", to - from)
        } else {
            String::new()
        };
        w.write_all(format!("HTTP/1.1 {head}\r\n{len}{extra}Connection: close\r\n\r\n").as_bytes()).await?;
        let every = self.drop_every.load(SeqCst);
        let stop = if every > 0 && nr.is_multiple_of(every) { from + (to - from) / 2 } else { to };
        for c in body[from..stop].chunks(64 << 10) {
            w.write_all(c).await?;
            self.sent.fetch_add(c.len() as u64, SeqCst);
            let d = self.delay.load(SeqCst);
            if d > 0 {
                tokio::time::sleep(Duration::from_millis(d)).await;
            }
        }
        w.flush().await
    }
}

/// Eigener Ordner je Test, der am Ende verschwindet.
struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("glassload-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("dl")).unwrap();
        Self(p)
    }

    fn open(&self) -> Engine {
        let e = Engine::open(self.0.join("data")).unwrap();
        e.set_settings(Settings { dir: self.dl(), ..e.settings() }).unwrap();
        e
    }

    fn dl(&self) -> PathBuf {
        self.0.join("dl")
    }

    fn files(&self) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(self.dl())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn req(url: String) -> AddRequest {
    AddRequest { url, ..Default::default() }
}

async fn wait(e: &Engine, id: u64, what: &str, ok: impl Fn(&Item) -> bool) -> Item {
    let t = Instant::now();
    loop {
        let it = e.item(id).expect("Eintrag vorhanden");
        if ok(&it) {
            return it;
        }
        assert!(t.elapsed() < Duration::from_secs(40), "{what}: {it:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn finish(e: &Engine, id: u64) -> Item {
    let it = wait(e, id, "fertig", |i| matches!(i.status, Status::Done | Status::Error)).await;
    assert_eq!(it.status, Status::Done, "{:?}", it.error);
    it
}

fn same(path: &Path, want: &[u8]) {
    let have = std::fs::read(path).unwrap();
    assert_eq!(have.len(), want.len());
    assert!(have == want, "Inhalt weicht ab");
}

async fn view_bytes(e: &Engine, id: u64, min: u64) {
    let t = Instant::now();
    while e.snapshot().items.iter().find(|i| i.id == id).unwrap().downloaded < min {
        assert!(t.elapsed() < Duration::from_secs(20), "kein Fortschritt");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn several_connections_give_the_right_file() {
    let (t, body) = (Tmp::new("multi"), data(24 * MB + 12345));
    let s = Srv::start(body.clone()).await;
    s.delay.store(3, SeqCst);
    let e = t.open();
    let id = e.add(req(s.url("daten%20eins.bin"))).unwrap();
    let it = finish(&e, id).await;
    same(it.path.as_ref().unwrap(), &body);
    assert_eq!(t.files(), ["daten eins.bin"]);
    assert_eq!(s.peak.load(SeqCst), 8);
    // Mehrfach übertragen wird höchstens der Verschnitt beim Teilen.
    assert!(s.sent.load(SeqCst) < 40 * MB as u64, "{}", s.sent.load(SeqCst));
    #[cfg(windows)]
    {
        let zone = std::fs::read_to_string(t.dl().join("daten eins.bin:Zone.Identifier")).unwrap();
        assert!(zone.contains("ZoneId=3"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn servers_without_ranges_or_length() {
    let (t, body) = (Tmp::new("plain"), data(3 * MB + 7));
    let s = Srv::start(body.clone()).await;
    s.ranges.store(false, SeqCst);
    let e = t.open();
    let a = finish(&e, e.add(req(s.url("a.bin"))).unwrap()).await;
    same(a.path.as_ref().unwrap(), &body);
    s.send_length.store(false, SeqCst);
    let b = finish(&e, e.add(req(s.url("b.bin"))).unwrap()).await;
    same(b.path.as_ref().unwrap(), &body);
    assert_eq!(b.total, Some(body.len() as u64));
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_file() {
    let t = Tmp::new("empty");
    let s = Srv::start(data(0)).await;
    let e = t.open();
    let it = finish(&e, e.add(req(s.url("leer.txt"))).unwrap()).await;
    same(it.path.as_ref().unwrap(), b"");
}

#[tokio::test(flavor = "multi_thread")]
async fn dropped_connections_are_repaired() {
    let (t, body) = (Tmp::new("flaky"), data(12 * MB));
    let s = Srv::start(body.clone()).await;
    s.drop_every.store(3, SeqCst);
    let e = t.open();
    let it = finish(&e, e.add(req(s.url("x.bin"))).unwrap()).await;
    same(it.path.as_ref().unwrap(), &body);
}

#[tokio::test(flavor = "multi_thread")]
async fn dropped_connection_without_ranges_starts_over() {
    let (t, body) = (Tmp::new("flaky-plain"), data(2 * MB));
    let s = Srv::start(body.clone()).await;
    s.ranges.store(false, SeqCst);
    s.drop_every.store(1, SeqCst);
    let e = t.open();
    let id = e.add(req(s.url("x.bin"))).unwrap();
    while s.requests.load(SeqCst) < 2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    s.drop_every.store(0, SeqCst);
    same(finish(&e, id).await.path.as_ref().unwrap(), &body);
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_limit_of_the_server_is_respected() {
    let (t, body) = (Tmp::new("limit"), data(10 * MB));
    let s = Srv::start(body.clone()).await;
    s.max_conns.store(2, SeqCst);
    s.delay.store(2, SeqCst);
    let e = t.open();
    let it = finish(&e, e.add(req(s.url("x.bin"))).unwrap()).await;
    same(it.path.as_ref().unwrap(), &body);
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_restart_app_and_resume() {
    let (t, body) = (Tmp::new("resume"), data(16 * MB));
    let s = Srv::start(body.clone()).await;
    s.delay.store(20, SeqCst);
    let e = t.open();
    let id = e.add(req(s.url("x.bin"))).unwrap();
    view_bytes(&e, id, 4 * MB as u64).await;
    e.pause(id);
    e.shutdown().await;
    let paused = e.item(id).unwrap();
    assert_eq!(paused.status, Status::Paused);
    assert!(paused.downloaded >= 4 * MB as u64 && part_path(&paused).exists());
    drop(e);

    let e = t.open();
    assert_eq!(e.item(id).unwrap().status, Status::Paused);
    let before = s.sent.load(SeqCst);
    s.delay.store(0, SeqCst);
    e.resume(id);
    let it = finish(&e, id).await;
    same(it.path.as_ref().unwrap(), &body);
    assert_eq!(t.files(), ["x.bin"]);
    assert!(s.sent.load(SeqCst) - before < 14 * MB as u64, "hat von vorn begonnen");
}

#[tokio::test(flavor = "multi_thread")]
async fn running_download_continues_after_app_restart() {
    let (t, body) = (Tmp::new("autocontinue"), data(8 * MB));
    let s = Srv::start(body.clone()).await;
    s.delay.store(20, SeqCst);
    let e = t.open();
    let id = e.add(req(s.url("x.bin"))).unwrap();
    view_bytes(&e, id, MB as u64).await;
    e.shutdown().await;
    drop(e);
    s.delay.store(0, SeqCst);
    let e = t.open();
    same(finish(&e, id).await.path.as_ref().unwrap(), &body);
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_file_is_noticed_and_can_be_restarted() {
    let t = Tmp::new("changed");
    let s = Srv::start(data(8 * MB)).await;
    *s.headers.lock().unwrap() = "ETag: \"eins\"\r\n".into();
    s.delay.store(20, SeqCst);
    let e = t.open();
    let id = e.add(req(s.url("x.bin"))).unwrap();
    view_bytes(&e, id, MB as u64).await;
    e.pause(id);
    let mut new = data(8 * MB).to_vec();
    new.reverse();
    let new = Arc::new(new);
    *s.body.lock().unwrap() = new.clone();
    *s.headers.lock().unwrap() = "ETag: \"zwei\"\r\n".into();
    s.delay.store(0, SeqCst);
    e.resume(id);
    let it = wait(&e, id, "Fehler", |i| i.status == Status::Error).await;
    assert!(it.error.unwrap().contains("geändert"));
    e.restart(id).await;
    same(finish(&e, id).await.path.as_ref().unwrap(), &new);
}

#[tokio::test(flavor = "multi_thread")]
async fn names_queue_errors_and_removal() {
    let (t, body) = (Tmp::new("misc"), data(4 * MB));
    let s = Srv::start(body).await;
    let e = t.open();
    // Name vom Server, doppelte Namen
    *s.headers.lock().unwrap() =
        "Content-Disposition: attachment; filename=\"..\\..\\b\u{f6}se.zip\"\r\n".into();
    for u in ["get?id=1", "get?id=2"] {
        finish(&e, e.add(req(s.url(u))).unwrap()).await;
    }
    assert_eq!(t.files(), ["böse (1).zip", "böse.zip"]);
    e.clear_done();
    assert!(e.snapshot().items.is_empty());

    // Warteschlange: nur einer gleichzeitig
    e.set_settings(Settings { max_active: 1, ..e.settings() }).unwrap();
    s.delay.store(20, SeqCst);
    let a = e.add(AddRequest { name: Some("a.bin".into()), ..req(s.url("a")) }).unwrap();
    let b = e.add(AddRequest { name: Some("b.bin".into()), ..req(s.url("b")) }).unwrap();
    assert_eq!(e.add(req(s.url("a"))).unwrap(), a, "gleicher Link nur einmal");
    view_bytes(&e, a, MB as u64 / 4).await;
    assert_eq!(e.item(b).unwrap().status, Status::Queued);

    // Entfernen räumt die Teil-Datei weg und lässt den nächsten starten
    assert!(t.files().contains(&format!("a.bin.{a}.gldpart")));
    e.remove(a, false).await.unwrap();
    assert!(e.item(a).is_none());
    wait(&e, b, "b startet", |i| i.status == Status::Running).await;
    e.remove(b, false).await.unwrap();
    assert_eq!(t.files().len(), 2, "{:?}", t.files());

    // Verständlicher Fehler
    s.status.store(404, SeqCst);
    let c = e.add(req(s.url("weg.bin"))).unwrap();
    let it = wait(&e, c, "Fehler", |i| i.status == Status::Error).await;
    assert!(it.error.unwrap().contains("404"));
    let rel = AddRequest { dir: Some("nur/relativ".into()), ..req(s.url("r")) };
    assert!(e.add(rel).is_err());
    assert!(e.add(req("ftp://x/y".into())).is_err());
    assert!(e.add(req("javascript:alert(1)".into())).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn speed_limit_holds() {
    let (t, body) = (Tmp::new("speed"), data(3 * MB));
    let s = Srv::start(body.clone()).await;
    let e = t.open();
    e.set_settings(Settings { speed_limit: MB as u64, ..e.settings() }).unwrap();
    let begin = Instant::now();
    let it = finish(&e, e.add(req(s.url("x.bin"))).unwrap()).await;
    let secs = begin.elapsed().as_secs_f64();
    same(it.path.as_ref().unwrap(), &body);
    assert!((2.0..5.0).contains(&secs), "3 MiB bei 1 MiB/s dauerten {secs:.1} s");
}

#[tokio::test(flavor = "multi_thread")]
async fn browser_downloads_use_cookies_and_are_checked_first() {
    let (t, body) = (Tmp::new("browser"), data(2 * MB));
    let s = Srv::start(body.clone()).await;
    *s.need_cookie.lock().unwrap() = Some("sid=geheim123".into());
    let e = t.open();
    let r = AddRequest {
        mime: Some("application/zip".into()),
        size: Some(body.len() as u64),
        ..req(s.url("x.zip"))
    };
    let err = e.add_from_browser(r.clone()).await.unwrap_err();
    let err = lang::with(Lang::De, || err.to_string());
    assert!(err.contains("Webseite"), "{err}");
    assert!(e.snapshot().items.is_empty());

    s.delay.store(20, SeqCst);
    let with = AddRequest { cookies: Some("sid=geheim123".into()), ..r };
    let id = e.add_from_browser(with).await.unwrap();
    view_bytes(&e, id, 100_000).await;
    let disk = std::fs::read_to_string(t.0.join("data/downloads.json")).unwrap();
    assert!(!disk.contains("geheim123"), "Cookie wurde gespeichert");
    same(finish(&e, id).await.path.as_ref().unwrap(), &body);
}

#[tokio::test(flavor = "multi_thread")]
async fn app_link_requires_the_key() {
    let t = Tmp::new("ipc");
    let dir = t.0.join("data");
    std::fs::create_dir_all(&dir).unwrap();
    let seen = Arc::new(AtomicU32::new(0));
    let n = seen.clone();
    ipc::serve(&dir, move |r| {
        let n = n.clone();
        async move {
            n.fetch_add(1, SeqCst);
            match r {
                ipc::Request::Add(a) if a.url == "https://a/b" => ipc::Reply::ok(),
                ipc::Request::Ping => ipc::Reply::ok(),
                _ => ipc::Reply::error("nein"),
            }
        }
    })
    .await
    .unwrap();
    let d = dir.clone();
    tokio::task::spawn_blocking(move || {
        assert!(ipc::call(&d, &ipc::Request::Ping).unwrap().ok);
        assert!(ipc::call(&d, &ipc::Request::Add(Box::new(req("https://a/b".into())))).unwrap().ok);
        // Falscher Schlüssel: Der Host erkennt den Dienst nicht an und sendet nichts.
        let f = d.join("ipc.json");
        let mut j: serde_json::Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        j["token"] = "00".into();
        std::fs::write(&f, j.to_string()).unwrap();
        assert!(ipc::call(&d, &ipc::Request::Ping).is_err());
        // Wer den Schlüssel nicht kennt, wird nicht bedient.
        use std::io::{Read, Write};
        let port = j["port"].as_u64().unwrap() as u16;
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"POST / HTTP/1.1\nfalsch\n{\"cmd\":\"show\"}\n").unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        assert!(!out.contains("\"ok\""), "{out}");
    })
    .await
    .unwrap();
    assert_eq!(seen.load(SeqCst), 2);
}
