//! Dateinamen, Teil-Dateien und alles, was Windows-spezifisch am Dateisystem ist.

use std::{
    fs::File,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use percent_encoding::percent_decode_str;

const MAX_NAME: usize = 180;

/// Macht aus einem beliebigen (evtl. bösartigen) Namen einen sicheren Dateinamen.
pub fn sanitize(name: &str) -> String {
    // Nur der letzte Pfadteil zählt, damit "..\..\evil.exe" nirgendwo hinschreibt.
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control())
        // Unsichtbare Richtungszeichen können "exe" als "txt" tarnen.
        .filter(
            |c| !matches!(*c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'),
        )
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return "download".into();
    }

    let (stem, ext) = split_ext(clean);
    let mut stem = stem.to_string();
    let first = stem.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (first.len() == 4
            && (first.starts_with("COM") || first.starts_with("LPT"))
            && first.as_bytes()[3].is_ascii_digit());
    if reserved {
        stem.insert(0, '_');
    }
    let ext: String = ext.chars().take(20).collect();
    let stem: String = stem.chars().take(MAX_NAME - ext.chars().count()).collect();
    format!("{stem}{ext}")
}

/// Trennt "a.tar.gz" in ("a", ".tar.gz") und "a.zip" in ("a", ".zip").
fn split_ext(name: &str) -> (&str, &str) {
    let Some(dot) = name.rfind('.').filter(|d| *d > 0) else {
        return (name, "");
    };
    if let Some(tar) = name[..dot].strip_suffix(".tar").filter(|s| !s.is_empty()) {
        return (tar, &name[tar.len()..]);
    }
    (&name[..dot], &name[dot..])
}

/// Sucht einen freien Namen: "a.zip", "a (1).zip", "a (2).zip" …
pub fn unique(dir: &Path, name: &str) -> PathBuf {
    let direct = dir.join(name);
    if !exists(&direct) {
        return direct;
    }
    let (stem, ext) = split_ext(name);
    (1u32..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !exists(p))
        .expect("irgendein Name ist frei")
}

fn exists(p: &Path) -> bool {
    p.symlink_metadata().is_ok()
}

pub fn name_from_url(url: &url::Url) -> Option<String> {
    let last = url.path_segments()?.rfind(|s| !s.is_empty())?;
    Some(percent_decode_str(last).decode_utf8_lossy().into_owned())
}

/// Liest den Dateinamen aus einem Content-Disposition-Header (RFC 6266).
pub fn name_from_disposition(header: &str) -> Option<String> {
    let mut plain = None;
    for part in split_params(header) {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                let mut it = value.trim_matches('"').splitn(3, '\'');
                let (charset, _lang, enc) = (it.next()?, it.next(), it.next());
                if let Some(enc) = enc {
                    let bytes: Vec<u8> = percent_decode_str(enc).collect();
                    let s = if charset.eq_ignore_ascii_case("iso-8859-1") {
                        bytes.iter().map(|b| *b as char).collect()
                    } else {
                        String::from_utf8_lossy(&bytes).into_owned()
                    };
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
            "filename" => {
                let v = match value.strip_prefix('"') {
                    Some(q) => q.strip_suffix('"').unwrap_or(q).replace("\\\"", "\""),
                    None => value.to_string(),
                };
                // Viele Server prozentkodieren entgegen der Norm auch hier.
                let v = match percent_decode_str(&v).decode_utf8() {
                    Ok(d) if v.contains('%') => d.into_owned(),
                    _ => v,
                };
                if !v.is_empty() {
                    plain = Some(v);
                }
            }
            _ => {}
        }
    }
    plain
}

/// Zerlegt an ";" und beachtet dabei Anführungszeichen.
fn split_params(s: &str) -> Vec<&str> {
    let (mut out, mut start, mut quoted, mut esc) = (vec![], 0, false, false);
    for (i, c) in s.char_indices() {
        match c {
            _ if esc => esc = false,
            '\\' if quoted => esc = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

pub fn ext_for_mime(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/x-7z-compressed" => "7z",
        "application/vnd.rar" | "application/x-rar-compressed" => "rar",
        "application/json" => "json",
        "application/x-bittorrent" => "torrent",
        "application/x-msdownload" | "application/vnd.microsoft.portable-executable" => "exe",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "audio/mpeg" => "mp3",
        "audio/ogg" => "ogg",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "text/html" => "html",
        "text/plain" => "txt",
        "text/csv" => "csv",
        _ => return None,
    })
}

/// Legt die Teil-Datei in voller Größe an. Sie wird als "sparse" markiert, sonst müsste
/// NTFS alles vor dem hintersten Segment erst mit Nullen füllen.
pub fn create_part(path: &Path, len: Option<u64>) -> Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| {
            crate::text!(
                "Ordner {} kann nicht angelegt werden",
                "The folder {} cannot be created",
                dir.display()
            )
        })?;
    }
    let file = File::options().create(true).truncate(true).write(true).open(path)?;
    if let Some(len) = len {
        mark_sparse(&file);
        file.set_len(len)?;
    }
    Ok(file)
}

#[cfg(windows)]
fn mark_sparse(file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    let mut returned = 0u32;
    // Schlägt auf FAT/exFAT fehl; das ist nur langsamer, nicht falsch.
    unsafe {
        DeviceIoControl(
            file.as_raw_handle() as _,
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        );
    }
}

#[cfg(not(windows))]
fn mark_sparse(_: &File) {}

/// Kennzeichnet die Datei als "aus dem Internet", wie es Browser tun. Nur dann prüft
/// Windows SmartScreen Programme vor dem ersten Start.
#[cfg(windows)]
pub fn mark_from_web(path: &Path) {
    let mut ads = path.as_os_str().to_owned();
    ads.push(":Zone.Identifier");
    let _ = std::fs::write(PathBuf::from(ads), "[ZoneTransfer]\r\nZoneId=3\r\n");
}

#[cfg(not(windows))]
pub fn mark_from_web(_: &Path) {}

/// Schreibt erst daneben und benennt dann um, damit nie eine halbe Datei übrig bleibt.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dangerous_names_are_defused() {
        assert_eq!(sanitize("..\\..\\Windows\\evil.exe"), "evil.exe");
        assert_eq!(sanitize("../../etc/passwd"), "passwd");
        assert_eq!(sanitize(".."), "download");
        assert_eq!(sanitize("a:b?.txt"), "a_b_.txt");
        assert_eq!(sanitize("NUL.txt"), "_NUL.txt");
        assert_eq!(sanitize("com1"), "_com1");
        assert_eq!(sanitize("name. . "), "name");
        assert_eq!(sanitize("foto\u{202e}gpj.exe"), "fotogpj.exe");
        let long = sanitize(&format!("{}.zip", "ä".repeat(500)));
        assert_eq!(long.chars().count(), MAX_NAME);
        assert!(long.ends_with(".zip"));
    }

    #[test]
    fn disposition_variants() {
        let f = |s| name_from_disposition(s);
        assert_eq!(f("attachment; filename=\"a; b.zip\"").unwrap(), "a; b.zip");
        assert_eq!(f("attachment; filename=plain.txt").unwrap(), "plain.txt");
        assert_eq!(
            f("attachment; filename=\"x.pdf\"; filename*=UTF-8''%C3%9Cbung.pdf").unwrap(),
            "Übung.pdf"
        );
        assert_eq!(f("attachment; filename=\"a%20b.txt\"").unwrap(), "a b.txt");
        assert_eq!(f("inline"), None);
    }

    #[test]
    fn unique_counts_up() {
        let dir = std::env::temp_dir().join(format!("gl-unique-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.tar.gz"), "x").unwrap();
        assert_eq!(unique(&dir, "a.tar.gz"), dir.join("a (1).tar.gz"));
        assert_eq!(unique(&dir, "b.zip"), dir.join("b.zip"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
