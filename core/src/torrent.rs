//! Torrents und Magnet-Links über librqbit.

use std::{
    collections::HashMap,
    num::NonZeroU32,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ListOnlyResponse, ManagedTorrent, Session,
    SessionOptions, limits::LimitsConfig,
};
use parking_lot::Mutex;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use crate::{
    files,
    http::{Fail, Live, TorrentLive},
    text,
};

/// librqbit überträgt in Blöcken von 16 KiB; ein kleineres Limit würde ihn anhalten.
const MIN_LIMIT: u64 = 32 << 10;

#[derive(Default)]
pub struct Torrents {
    session: OnceCell<Arc<Session>>,
    handles: Mutex<HashMap<u64, Arc<ManagedTorrent>>>,
    limits: Mutex<(u64, u64)>,
}

/// Was nach dem Auflösen feststeht und gespeichert werden soll.
pub struct Resolved {
    pub name: String,
    pub path: PathBuf,
    pub total: u64,
}

fn bps(v: u64) -> Option<NonZeroU32> {
    NonZeroU32::new(match v {
        0 => 0,
        v => v.clamp(MIN_LIMIT, u32::MAX as u64) as u32,
    })
}

impl Torrents {
    pub fn set_limits(&self, down: u64, up: u64) {
        *self.limits.lock() = (down, up);
        if let Some(s) = self.session.get() {
            s.ratelimits.set_download_bps(bps(down));
            s.ratelimits.set_upload_bps(bps(up));
        }
    }

    /// Die Sitzung startet erst mit dem ersten Torrent. Es wird kein Port geöffnet:
    /// Wir verbinden uns nur nach außen, darum fragt auch die Firewall nicht nach.
    async fn session(&self, default_dir: &Path) -> Result<Arc<Session>> {
        self.session
            .get_or_try_init(|| async {
                let (down, up) = *self.limits.lock();
                Session::new_with_opts(
                    default_dir.to_path_buf(),
                    SessionOptions {
                        listen: None,
                        persistence: None,
                        ratelimits: LimitsConfig { download_bps: bps(down), upload_bps: bps(up) },
                        ..Default::default()
                    },
                )
                .await
                .context(text!("Torrent-Sitzung konnte nicht starten", "The torrent session could not start"))
            })
            .await
            .cloned()
    }

    /// Lädt einen Torrent bis zum Ende. `known_path` ist gesetzt, wenn er schon einmal lief.
    #[allow(clippy::too_many_arguments)]
    pub async fn run(
        &self,
        id: u64,
        url: &str,
        meta_file: &Path,
        dir: &Path,
        known_path: Option<PathBuf>,
        live: &Live,
        cancel: &CancellationToken,
        resolved: impl FnOnce(Resolved),
    ) -> Result<(), Fail> {
        let session = self.session(dir).await?;
        let existing = self.handles.lock().get(&id).cloned();
        let handle = match existing {
            Some(h) => {
                session.unpause(&h).await?;
                h
            }
            None => {
                *live.phase.lock() =
                    Some(text!("Suche Torrent-Informationen …", "Looking for torrent information …"));
                let work = self.open(&session, url, meta_file, dir, known_path, resolved);
                let h = tokio::select! {
                    _ = cancel.cancelled() => return Err(Fail::Cancelled),
                    h = work => h?,
                };
                self.handles.lock().insert(id, h.clone());
                h
            }
        };

        loop {
            let s = handle.stats();
            let checking = matches!(s.state, librqbit::TorrentStatsState::Initializing { .. });
            let mut t = TorrentLive { total: s.total_bytes, have: s.progress_bytes, ..Default::default() };
            if let Some(l) = &s.live {
                t.down = l.download_speed.as_bytes();
                t.up = l.upload_speed.as_bytes();
                t.peers = l.snapshot.peer_stats.live;
            }
            *live.torrent.lock() = Some(t);
            *live.phase.lock() =
                checking.then(|| text!("Prüfe vorhandene Daten …", "Checking existing data …"));

            if let Some(e) = s.error {
                self.close(id, false).await;
                return Err(Fail::Fatal(text!("Torrent-Fehler: {e}", "Torrent error: {e}")));
            }
            if s.finished && !checking {
                // Fertig heißt fertig: kein weiteres Verteilen, Dateien werden freigegeben.
                self.close(id, false).await;
                return Ok(());
            }
            tokio::select! {
                _ = cancel.cancelled() => {
                    if session.pause(&handle).await.is_err() {
                        self.close(id, false).await;
                    }
                    return Err(Fail::Cancelled);
                }
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }

    async fn open(
        &self,
        session: &Arc<Session>,
        url: &str,
        meta_file: &Path,
        dir: &Path,
        known_path: Option<PathBuf>,
        resolved: impl FnOnce(Resolved),
    ) -> Result<Arc<ManagedTorrent>> {
        let source = match tokio::fs::read(meta_file).await {
            Ok(bytes) => AddTorrent::from_bytes(bytes),
            Err(_) if url.starts_with("magnet:") => AddTorrent::from_url(url),
            Err(_) => bail!(text!(
                "Die Torrent-Datei fehlt. Bitte neu hinzufügen.",
                "The torrent file is missing. Please add it again."
            )),
        };
        let info = list(session, source).await?;
        tokio::fs::write(meta_file, &info.torrent_bytes).await?;

        let paths = check_paths(&info)?;
        let name = info.info.name().map(|n| files::sanitize(&n)).unwrap_or_else(|| "Torrent".into());
        let single = paths.len() == 1;
        let path = known_path.unwrap_or_else(|| match &paths[..] {
            // Einzelne Datei direkt in den Zielordner, falls der Name frei ist.
            [one] if !dir.join(one).exists() => dir.join(one),
            _ => files::unique(dir, &name),
        });
        // Bei einer einzelnen Datei zeigt `path` auf sie selbst, sonst auf den Ordner.
        let out = if single && path.ends_with(&paths[0]) && path.parent() == Some(dir) {
            dir.to_path_buf()
        } else {
            path.clone()
        };
        resolved(Resolved { name, path, total: info.info.lengths().total_length() });

        let added = session
            .add_torrent(
                AddTorrent::from_bytes(info.torrent_bytes),
                Some(AddTorrentOptions {
                    overwrite: true,
                    output_folder: Some(out.to_string_lossy().into_owned()),
                    initial_peers: Some(info.seen_peers),
                    ..Default::default()
                }),
            )
            .await?;
        match added {
            AddTorrentResponse::Added(_, h) => Ok(h),
            _ => bail!(text!("Dieser Torrent ist schon in der Liste", "This torrent is already in the list")),
        }
    }

    /// Entfernt den Torrent aus der Sitzung und gibt seine Dateien frei.
    pub async fn close(&self, id: u64, delete_files: bool) {
        let handle = self.handles.lock().remove(&id);
        if let (Some(h), Some(s)) = (handle, self.session.get()) {
            let _ = s.delete(h.id().into(), delete_files).await;
        }
    }
}

async fn list(session: &Arc<Session>, source: AddTorrent<'_>) -> Result<ListOnlyResponse> {
    let opts = AddTorrentOptions { list_only: true, ..Default::default() };
    match session.add_torrent(source, Some(opts)).await? {
        AddTorrentResponse::ListOnly(l) => Ok(l),
        _ => bail!(text!("Dieser Torrent ist schon in der Liste", "This torrent is already in the list")),
    }
}

/// Lehnt Torrents ab, deren Dateinamen aus dem Zielordner ausbrechen würden.
fn check_paths(info: &ListOnlyResponse) -> Result<Vec<PathBuf>> {
    info.info
        .iter_file_details()
        .map(|f| {
            let p = f.filename.to_pathbuf();
            if !is_safe(&p) {
                bail!(text!(
                    "Der Torrent enthält einen unzulässigen Dateinamen: {}",
                    "The torrent contains a file name that is not allowed: {}",
                    p.display()
                ));
            }
            Ok(p)
        })
        .collect()
}

fn is_safe(p: &Path) -> bool {
    p.components().count() > 0
        && p.components().all(|c| match c {
            Component::Normal(s) => !s.to_string_lossy().contains([':', '\\', '/']),
            _ => false,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_paths_are_rejected() {
        assert!(is_safe(Path::new("Ordner/datei.iso")));
        assert!(!is_safe(Path::new("../evil.exe")));
        assert!(!is_safe(Path::new("a/../../evil.exe")));
        assert!(!is_safe(Path::new("datei.txt:versteckt")));
        #[cfg(windows)]
        {
            assert!(!is_safe(Path::new("..\\..\\evil.exe")));
            assert!(!is_safe(Path::new("C:\\Windows\\evil.exe")));
        }
        assert!(!is_safe(Path::new("")));
    }

    #[test]
    fn small_limits_do_not_stall() {
        assert_eq!(bps(0), None);
        assert_eq!(bps(1000).unwrap().get(), 32 << 10);
    }
}
