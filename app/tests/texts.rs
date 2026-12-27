//! Fehlt irgendwo eine Übersetzung, soll das hier auffallen und nicht erst beim Benutzen.

use std::collections::BTreeSet;

fn read(path: &str) -> String {
    std::fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Alle Texte zwischen `start` und dem nächsten Anführungszeichen.
fn after<'a>(source: &'a str, start: &str) -> BTreeSet<&'a str> {
    source.split(start).skip(1).filter_map(|s| s.split('"').next()).collect()
}

fn data_keys(html: &str) -> BTreeSet<&str> {
    ["data-t=\"", "data-t-html=\"", "data-t-title=\"", "data-t-label=\"", "data-t-placeholder=\""]
        .iter()
        .flat_map(|a| after(html, a))
        .collect()
}

#[test]
fn interface_texts_exist() {
    let texts = read("ui/texts.js");
    let mut known = BTreeSet::new();
    for line in texts.lines().filter(|l| l.starts_with("  ")) {
        let (key, pair) = line.trim().split_once(": ").unwrap();
        let pair: [String; 2] = serde_json::from_str(pair.trim_end_matches(',')).unwrap();
        assert!(pair.iter().all(|t| !t.is_empty()), "{key} ist leer");
        // Platzhalter müssen in beiden Sprachen vorkommen.
        let holes = |s: &str| {
            s.split('{').skip(1).map(|p| p.split('}').next().unwrap().to_string()).collect::<BTreeSet<_>>()
        };
        assert_eq!(holes(&pair[0]), holes(&pair[1]), "{key}");
        assert!(known.insert(key), "{key} doppelt");
    }
    let (html, js) = (read("ui/index.html"), read("ui/app.js"));
    let mut used = data_keys(&html);
    used.extend(after(&js, " t(\""));
    used.extend(after(&js, "(t(\""));
    used.extend(after(&js, "[t(\""));
    used.extend(after(&js, "{ id: \""));
    assert!(used.len() > 60, "nur {} gefunden", used.len());
    let missing: Vec<_> = used.difference(&known).collect();
    assert!(missing.is_empty(), "ohne Text: {missing:?}");
}

#[test]
fn extension_texts_exist() {
    let load = |lang: &str| -> serde_json::Map<String, serde_json::Value> {
        serde_json::from_str(&read(&format!("../extension/_locales/{lang}/messages.json"))).unwrap()
    };
    let (de, en) = (load("de"), load("en"));
    assert!(de.keys().eq(en.keys()));
    let (html, js) = (read("../extension/popup.html"), read("../extension/background.js"));
    for key in data_keys(&html).into_iter().chain(after(&js, " t(\"")).chain(after(&js, ".t(\"")) {
        assert!(en.contains_key(key), "{key} fehlt");
    }
}
