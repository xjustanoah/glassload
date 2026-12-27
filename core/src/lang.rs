//! Deutsch und Englisch. Jede Meldung entsteht gleich in beiden Sprachen, damit auch
//! gespeicherte Fehler beim Umschalten mitwechseln.

use std::{
    cell::Cell,
    fmt,
    sync::atomic::{AtomicU8, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    En,
    De,
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::En as u8);

thread_local! {
    static FORCED: Cell<Option<Lang>> = const { Cell::new(None) };
}

impl Lang {
    /// Wertet die Einstellung aus: "de", "en" oder "system".
    pub fn from_setting(s: &str) -> Self {
        match s {
            "de" => Lang::De,
            "en" => Lang::En,
            _ => system(),
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::De => "de",
            Lang::En => "en",
        }
    }
}

pub fn current() -> Lang {
    FORCED.get().unwrap_or(if CURRENT.load(Ordering::Relaxed) == Lang::De as u8 {
        Lang::De
    } else {
        Lang::En
    })
}

pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// Führt `f` auf diesem Thread in einer bestimmten Sprache aus.
pub fn with<T>(lang: Lang, f: impl FnOnce() -> T) -> T {
    let old = FORCED.replace(Some(lang));
    let res = f();
    FORCED.set(old);
    res
}

/// Anzeigesprache von Windows. Alles außer Deutsch wird Englisch.
#[cfg(windows)]
fn system() -> Lang {
    const PRIMARY_LANGUAGE: u16 = 0x3ff;
    const GERMAN: u16 = 0x07;
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    if id & PRIMARY_LANGUAGE == GERMAN { Lang::De } else { Lang::En }
}

#[cfg(not(windows))]
fn system() -> Lang {
    if std::env::var("LANG").is_ok_and(|l| l.starts_with("de")) { Lang::De } else { Lang::En }
}

/// Eine Meldung in beiden Sprachen. Ausgegeben wird sie in der gerade eingestellten.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Text {
    pub de: String,
    pub en: String,
}

impl Text {
    /// Für Fehlerketten: baut den Text einmal je Sprache auf.
    pub fn build(f: impl Fn() -> String) -> Self {
        Self { de: with(Lang::De, &f), en: with(Lang::En, &f) }
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match current() {
            Lang::De => &self.de,
            Lang::En => &self.en,
        })
    }
}

/// `text!("Fehler {code}", "Error {code}")`: erst Deutsch, dann Englisch.
#[macro_export]
macro_rules! text {
    ($de:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        $crate::lang::Text { de: format!($de $(, $arg)*), en: format!($en $(, $arg)*) }
    };
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result, bail};

    use super::*;

    #[test]
    fn error_chains_exist_in_both_languages() {
        let inner = || -> Result<()> { bail!(text!("Fehler {}", "Error {}", 7)) };
        let e = inner().context(text!("Oben", "Top")).unwrap_err();
        let t = Text::build(|| format!("{e:#}"));
        assert_eq!((t.de.as_str(), t.en.as_str()), ("Oben: Fehler 7", "Top: Error 7"));
        assert_eq!(with(Lang::De, || t.to_string()), t.de);
        assert_eq!(with(Lang::En, || t.to_string()), t.en);
    }

    #[test]
    fn setting_is_read() {
        assert_eq!(Lang::from_setting("de"), Lang::De);
        assert_eq!(Lang::from_setting("en"), Lang::En);
        assert_eq!(Lang::from_setting("system"), system());
    }
}
