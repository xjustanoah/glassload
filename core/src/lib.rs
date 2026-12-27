//! Kern des Download-Managers, unabhängig von der Oberfläche.

pub mod engine;
pub mod files;
pub mod http;
pub mod ipc;
pub mod limiter;
pub mod model;
pub mod native_host;
pub mod torrent;

pub use engine::Engine;
pub use model::*;
