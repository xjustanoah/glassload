//! Eigene Testdatei, weil die Sprache für das ganze Programm gilt.

use std::time::Duration;

use glassload_core::{AddRequest, Engine, Settings, Status, engine::load_settings, ipc::Reply};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Link auf einen Server, der immer 404 antwortet.
async fn missing_file() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/weg.bin", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let _ = sock.read(&mut [0; 4096]).await;
            let _ = sock
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        }
    });
    url
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_follow_the_setting() {
    let root = std::env::temp_dir().join(format!("glassload-language-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (data, dl) = (root.join("data"), root.join("dl"));
    std::fs::create_dir_all(&data).unwrap();
    // Ein Eintrag aus Version 0.1: Fehler nur auf Deutsch, Einstellungen ohne Sprache.
    let old = serde_json::json!([{
        "id": 1, "kind": "http", "url": "http://127.0.0.1:1/alt", "name": "alt", "dir": dl,
        "status": "error", "error": "Datei nicht gefunden (404)", "connections": 8, "added": 1
    }]);
    std::fs::write(data.join("downloads.json"), old.to_string()).unwrap();
    std::fs::write(data.join("settings.json"), serde_json::json!({ "dir": dl }).to_string()).unwrap();

    let e = Engine::open(data.clone()).unwrap();
    assert_eq!(e.settings().language, "de", "nach dem Update bleibt es deutsch");
    assert_eq!(e.settings().dir, dl);
    let fresh = root.join("neu");
    for _ in 0..2 {
        Engine::open(fresh.clone()).unwrap();
        assert_eq!(load_settings(&fresh).language, "system");
        // Auch wenn inzwischen eine Liste da ist, bleibt eine neue Installation dabei.
        std::fs::write(fresh.join("downloads.json"), "[]").unwrap();
    }
    let set = |l: &str| {
        e.set_settings(Settings { language: l.into(), ..e.settings() }).unwrap();
    };
    let error = |id: u64| e.snapshot().items.into_iter().find(|i| i.id == id).unwrap().error;

    set("en");
    assert_eq!(Reply::ok().lang.as_deref(), Some("en"));
    assert_eq!(
        e.add(AddRequest { url: "x".into(), ..Default::default() }).unwrap_err().to_string(),
        "This is not a valid link"
    );
    assert_eq!(error(1).unwrap(), "Datei nicht gefunden (404)");

    // Der Fehler entsteht auf Englisch und wechselt trotzdem mit.
    let id = e.add(AddRequest { url: missing_file().await, ..Default::default() }).unwrap();
    while e.item(id).unwrap().status != Status::Error {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(error(id).unwrap(), "File not found (404)");
    set("de");
    assert_eq!(error(id).unwrap(), "Datei nicht gefunden (404)");
    set("quatsch");
    assert_eq!(e.settings().language, "system");

    // Die Liste bleibt für Version 0.1 lesbar: "error" ist weiter ein einfacher Text.
    let list: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("downloads.json")).unwrap()).unwrap();
    assert!(list.as_array().unwrap().iter().all(|i| i["error"].is_string()));
    e.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
}
