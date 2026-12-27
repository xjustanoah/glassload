use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::lang::{self, Lang, Text};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Http,
    Torrent,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Paused,
    Done,
    Error,
}

/// Ein Abschnitt der Datei: `[start, end)`, geschrieben bis `pos`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seg {
    pub start: u64,
    pub end: u64,
    pub pos: u64,
}

impl Seg {
    pub fn left(&self) -> u64 {
        self.end.saturating_sub(self.pos)
    }
}

/// Ein Eintrag der Download-Liste, so wie er gespeichert wird.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Item {
    pub id: u64,
    pub kind: Kind,
    pub url: String,
    pub name: String,
    /// Steht der Name fest, oder darf ihn die Server-Antwort noch bestimmen?
    #[serde(default)]
    pub named: bool,
    pub dir: PathBuf,
    /// Endgültige Datei bzw. Ordner, sobald bekannt.
    #[serde(default)]
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub referrer: Option<String>,
    #[serde(default)]
    pub user_agent: Option<String>,
    /// Cookies sind Zugangsdaten und werden deshalb nie auf die Platte geschrieben.
    #[serde(skip)]
    pub cookies: Option<String>,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub downloaded: u64,
    pub status: Status,
    /// Deutsche Fassung. Sie bleibt ein einfacher Text, damit ältere Versionen die Liste
    /// weiter lesen können.
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_en: Option<String>,
    #[serde(default)]
    pub resumable: bool,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub segs: Vec<Seg>,
    pub connections: u32,
    pub added: u64,
    #[serde(default)]
    pub finished: Option<u64>,
}

impl Item {
    pub fn set_error(&mut self, e: Option<Text>) {
        (self.error, self.error_en) = e.map(|t| (t.de, t.en)).unzip();
    }

    /// Fehler in der eingestellten Sprache. Alte Einträge kennen nur die deutsche.
    pub fn error_text(&self) -> Option<&str> {
        match lang::current() {
            Lang::En => self.error_en.as_deref().or(self.error.as_deref()),
            Lang::De => self.error.as_deref(),
        }
    }
}

/// Auftrag für einen neuen Download (aus der Oberfläche oder dem Browser).
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AddRequest {
    pub url: String,
    pub name: Option<String>,
    pub dir: Option<PathBuf>,
    pub referrer: Option<String>,
    pub cookies: Option<String>,
    pub user_agent: Option<String>,
    pub connections: Option<u32>,
    /// Was der Browser über die Datei weiß; dient zur Kontrolle.
    pub mime: Option<String>,
    pub size: Option<u64>,
    pub paused: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub dir: PathBuf,
    pub connections: u32,
    pub max_active: u32,
    /// Byte pro Sekunde, 0 = unbegrenzt.
    pub speed_limit: u64,
    pub upload_limit: u64,
    /// "system", "light", "dark" oder "glass"
    pub theme: String,
    /// 0 = fast deckend, 100 = sehr durchsichtig
    pub glass_strength: u32,
    pub accent: String,
    pub show_on_browser_add: bool,
    /// "system", "de" oder "en"
    pub language: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dir: dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")),
            connections: 8,
            max_active: 3,
            speed_limit: 0,
            upload_limit: 0,
            theme: "glass".into(),
            glass_strength: 60,
            accent: "#4cc2ff".into(),
            show_on_browser_add: true,
            language: "system".into(),
        }
    }
}

impl Settings {
    pub fn sanitized(mut self) -> Self {
        self.connections = self.connections.clamp(1, 32);
        self.max_active = self.max_active.clamp(1, 20);
        self.glass_strength = self.glass_strength.min(100);
        if !["system", "light", "dark", "glass"].contains(&self.theme.as_str()) {
            self.theme = "glass".into();
        }
        if !["system", "de", "en"].contains(&self.language.as_str()) {
            self.language = "system".into();
        }
        let hex = self.accent.strip_prefix('#').unwrap_or("");
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            self.accent = Settings::default().accent;
        }
        self
    }
}

/// Momentaufnahme eines Eintrags für die Oberfläche.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ItemView {
    pub id: u64,
    pub kind: Kind,
    pub url: String,
    pub name: String,
    pub dir: PathBuf,
    pub path: Option<PathBuf>,
    pub total: Option<u64>,
    pub downloaded: u64,
    pub status: Status,
    pub error: Option<String>,
    pub resumable: bool,
    pub speed: u64,
    pub up_speed: u64,
    pub eta: Option<u64>,
    pub connections: u32,
    /// Zusatztext wie "Suche Metadaten …"
    pub phase: Option<String>,
    /// Fertige Bereiche als Anteil der Datei (von, bis), für den Segmentbalken.
    pub done: Vec<(f64, f64)>,
    pub added: u64,
    pub finished: Option<u64>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub items: Vec<ItemView>,
    pub speed: u64,
    pub up_speed: u64,
    pub active: u32,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
