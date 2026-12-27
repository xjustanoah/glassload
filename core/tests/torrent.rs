//! Lädt einen Torrent von einem zweiten, lokalen Client über einen Mini-Tracker.

use std::time::{Duration, Instant};

use glassload_core::{Engine, Kind, Settings, Status};
use librqbit::{
    AddTorrent, AddTorrentOptions, CreateTorrentOptions, ListenerMode, ListenerOptions, Session,
    SessionOptions, create_torrent,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn bstr(s: &str) -> String {
    format!("{}:{s}", s.len())
}

#[tokio::test(flavor = "multi_thread")]
async fn torrent_file_link_downloads_folder() {
    let root = std::env::temp_dir().join(format!("glassload-torrent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (seed, dl) = (root.join("Paket"), root.join("dl"));
    std::fs::create_dir_all(seed.join("unter")).unwrap();
    std::fs::create_dir_all(&dl).unwrap();
    let big: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    std::fs::write(seed.join("gross.bin"), &big).unwrap();
    std::fs::write(seed.join("unter/klein.txt"), "hallo").unwrap();

    let spawner = librqbit::spawn_utils::BlockingSpawner::new(2);
    let made = create_torrent(&seed, CreateTorrentOptions::default(), &spawner).await.unwrap();
    let plain = made.as_bytes().unwrap();

    let seeder = Session::new_with_opts(
        root.clone(),
        SessionOptions {
            dht: None,
            disable_local_service_discovery: true,
            listen: Some(ListenerOptions {
                mode: ListenerMode::TcpOnly,
                listen_addr: "127.0.0.1:0".parse().unwrap(),
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let opts = AddTorrentOptions {
        overwrite: true,
        output_folder: Some(seed.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let h = seeder
        .add_torrent(AddTorrent::from_bytes(plain.clone()), Some(opts))
        .await
        .unwrap()
        .into_handle()
        .unwrap();
    h.wait_until_completed().await.unwrap();
    let port = seeder.listen_addr().unwrap().port();

    // Webserver, der zugleich Tracker ist und die .torrent-Datei ausliefert.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let announce = format!("{base}/announce");
    let mut with_tracker = b"d8:announce".to_vec();
    with_tracker.extend(bstr(&announce).into_bytes());
    let info = plain.windows(6).position(|w| w == b"4:info").unwrap();
    with_tracker.extend(&plain[info..]);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = vec![0; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let body = if buf[..n].starts_with(b"GET /announce") {
                let mut b = b"d8:intervali60e5:peers6:".to_vec();
                b.extend([127, 0, 0, 1]);
                b.extend(port.to_be_bytes());
                b.push(b'e');
                b
            } else {
                with_tracker.clone()
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-bittorrent\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(&body).await;
        }
    });

    let e = Engine::open(root.join("data")).unwrap();
    e.set_settings(Settings { dir: dl.clone(), ..e.settings() }).unwrap();
    let id =
        e.add(glassload_core::AddRequest { url: format!("{base}/x.torrent"), ..Default::default() }).unwrap();
    let begin = Instant::now();
    let it = loop {
        let it = e.item(id).unwrap();
        if matches!(it.status, Status::Done | Status::Error) {
            break it;
        }
        assert!(begin.elapsed() < Duration::from_secs(45), "{:?}", e.snapshot());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(it.status, Status::Done, "{:?}", it.error);
    assert_eq!((it.kind, it.name.as_str()), (Kind::Torrent, "Paket"));
    assert_eq!(it.path.as_deref(), Some(dl.join("Paket").as_path()));
    assert!(std::fs::read(dl.join("Paket/gross.bin")).unwrap() == big);
    assert_eq!(std::fs::read_to_string(dl.join("Paket/unter/klein.txt")).unwrap(), "hallo");

    // Aus der Liste nehmen lässt fertige Dateien stehen.
    e.remove(id, false).await.unwrap();
    assert!(dl.join("Paket/gross.bin").exists());
    seeder.stop().await;
    let _ = std::fs::remove_dir_all(&root);
}
