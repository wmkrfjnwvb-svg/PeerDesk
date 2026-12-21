//! 每个经认证的远端共享一个出站文件额度，包括独立 FILES 连接。
//! 这里只在读文件后写入流前限量。输入、信令、音频不进入这个队列。
//! 没有活动视频时不干预 QUIC。撤销最后一个媒体授权即撤销对应额度。
use crate::Fingerprint;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::{sleep_until, Instant};

const INITIAL_BPS: u64 = 1_000_000;
pub(crate) const CHUNK: usize = 1200;
const FILE_SHARE: u64 = 10;

struct Bucket {
    // One directional estimate per live desktop. Do not add estimates for a
    // shared bottleneck, nor assume the download rate for an upload.
    rates: BTreeMap<u64, u64>,
    settled: Instant,
    // Bit-microseconds remaining on the one chunk already admitted.
    debt: u64,
}

impl Bucket {
    fn settle(&mut self, now: Instant) -> u64 {
        let bps = self.rates.values().copied().min().unwrap_or(0) / FILE_SHARE;
        let elapsed = u64::try_from(now.saturating_duration_since(self.settled).as_micros())
            .unwrap_or(u64::MAX);
        self.debt = self.debt.saturating_sub(elapsed.saturating_mul(bps));
        self.settled = self.settled.max(now);
        bps
    }

    fn reserve(&mut self, now: Instant, len: u32) -> Option<Instant> {
        let bps = self.settle(now);
        if bps == 0 {
            return Some(now + Duration::from_millis(50));
        }
        if self.debt > 0 {
            return Some(now + Duration::from_micros(self.debt.div_ceil(bps)));
        }
        self.debt = u64::from(len).saturating_mul(8_000_000);
        None
    }
}

#[derive(Default)]
struct Registry {
    next: u64,
    peers: BTreeMap<Fingerprint, Bucket>,
}

fn registry() -> MutexGuard<'static, Registry> {
    static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct Active {
    key: Fingerprint,
    id: u64,
}

impl Active {
    pub(super) fn register(key: Fingerprint) -> Self {
        let mut state = registry();
        let id = state.next;
        state.next = state.next.wrapping_add(1);
        let now = Instant::now();
        let bucket = state.peers.entry(key).or_insert_with(|| Bucket {
            rates: BTreeMap::new(),
            settled: now,
            debt: 0,
        });
        bucket.settle(now);
        bucket.rates.insert(id, INITIAL_BPS);
        Self { key, id }
    }

    pub(super) fn update(&self, available: Option<u64>, window: u64, rtt: Duration) {
        // With no outbound estimate (a receive-only PC), the local QUIC
        // window is only an upper bound. Do not ramp up bulk on idle video.
        let rtt_us = u64::try_from(rtt.as_micros()).unwrap_or(u64::MAX);
        let window_rate = window.saturating_mul(8_000_000).checked_div(rtt_us);
        let rate = available.unwrap_or_else(|| window_rate.unwrap_or(INITIAL_BPS).min(INITIAL_BPS));
        if let Some(bucket) = registry().peers.get_mut(&self.key) {
            bucket.settle(Instant::now());
            bucket.rates.insert(self.id, rate);
        }
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        let mut state = registry();
        if let Some(bucket) = state.peers.get_mut(&self.key) {
            bucket.settle(Instant::now());
            bucket.rates.remove(&self.id);
            if bucket.rates.is_empty() {
                state.peers.remove(&self.key);
            }
        }
    }
}

pub(crate) fn active(peer: &Fingerprint) -> bool {
    registry().peers.contains_key(peer)
}

pub(crate) async fn acquire(peer: &Fingerprint, len: u32) {
    loop {
        let now = Instant::now();
        let wait = registry()
            .peers
            .get_mut(peer)
            .and_then(|bucket| bucket.reserve(now, len));
        let Some(ready) = wait else { return };
        // Never sleep across authorization changes without rechecking. No
        // future reservations are made by pending, potentially cancelled writes.
        sleep_until(ready.min(now + Duration::from_millis(50))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zero_rate_does_not_create_future_debt() {
        let now = Instant::now();
        let mut bucket = Bucket {
            rates: BTreeMap::from([(1, 0)]),
            settled: now,
            debt: 0,
        };
        assert!(bucket.reserve(now, 1200).is_some());
        assert_eq!(bucket.debt, 0);
        bucket.rates.insert(1, 10);
        assert!(bucket.reserve(now, 1200).is_none());
        let later = now + Duration::from_secs(1);
        bucket.settle(later);
        bucket.rates.insert(1, 10_000_000);
        assert_eq!(
            bucket.reserve(later, 1200),
            Some(later + Duration::from_micros(9599))
        );
    }

    #[test]
    fn shared_bottleneck_no_stored_burst() {
        let now = Instant::now();
        let mut bucket = Bucket {
            rates: BTreeMap::from([(1, 8_000_000), (2, 4_000_000)]),
            settled: now,
            debt: 0,
        };
        assert_eq!(bucket.reserve(now, 1000), None);
        assert_eq!(
            bucket.reserve(now, 1000),
            Some(now + Duration::from_millis(20))
        );
        let later = now + Duration::from_secs(4);
        assert_eq!(bucket.reserve(later, 1000), None);
        assert_eq!(
            bucket.reserve(later, 1000),
            Some(later + Duration::from_millis(20))
        );
    }
}
