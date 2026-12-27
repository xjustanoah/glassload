use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use parking_lot::Mutex;
use tokio::time::Instant;

/// Gemeinsames Tempolimit für alle HTTP-Verbindungen.
///
/// Jeder Aufruf reserviert seinen Platz auf einer Zeitachse und wartet, bis er dran
/// ist. Über den Tag verteilt kommt so genau die eingestellte Rate heraus.
#[derive(Default)]
pub struct Limiter {
    rate: AtomicU64,
    next: Mutex<Option<Instant>>,
}

impl Limiter {
    pub fn set(&self, bytes_per_sec: u64) {
        if self.rate.swap(bytes_per_sec, Ordering::Relaxed) != bytes_per_sec {
            *self.next.lock() = None;
        }
    }

    pub async fn take(&self, bytes: usize) {
        let rate = self.rate.load(Ordering::Relaxed);
        if rate == 0 {
            return;
        }
        let until = {
            let mut next = self.next.lock();
            let now = Instant::now();
            let slot = next.unwrap_or(now).max(now);
            let end = slot + Duration::from_secs_f64(bytes as f64 / rate as f64);
            *next = Some(end);
            end
        };
        tokio::time::sleep_until(until).await;
    }
}
