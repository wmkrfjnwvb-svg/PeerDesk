//! All file and clipboard writers share one allowance per authenticated peer.
//! The media estimate is a conservative starting point, not the service rate
//! of a different QUIC connection. Input, audio and signaling never wait here.
use crate::{node::LinkTap, Fingerprint};
use peerdesk_core::side::{ACTIVE_TARGET_QUEUE_US, TARGET_QUEUE_US};
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::time::{sleep_until, Instant};

const INITIAL_BPS: u64 = 1_000_000;
pub(crate) const CHUNK: usize = 1200;
const MSS: u64 = 1200;
const SETTLE: Duration = Duration::from_millis(50);
const IDLE: Duration = Duration::from_secs(1);
const UNIT: u64 = 8_000_000; // bit-microseconds per byte

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    pub(crate) id: usize,
    pub(crate) rtt: Duration,
    pub(crate) minimum: Duration,
    pub(crate) cwnd: u64,
    pub(crate) acks: u64,
    pub(crate) streamed: u64,
    pub(crate) congestion: u64,
}

struct Path {
    previous: Sample,
    base: Duration,
    recent: Duration,
    epoch: Instant,
    checked: Instant,
    seen: Instant,
    progress: Instant,
    admitted: bool,
    pending: bool,
    limit: u64,
}

fn rtt_us(rtt: Duration) -> u64 {
    u64::try_from(rtt.as_micros())
        .unwrap_or(u64::MAX)
        .max(1_000)
}

impl Path {
    fn new(now: Instant, sample: Sample, start: u64) -> Self {
        let base = if sample.minimum.is_zero() {
            sample.rtt
        } else {
            sample.minimum
        };
        Self {
            previous: sample,
            base,
            recent: sample.rtt,
            epoch: now,
            checked: now,
            seen: now,
            progress: now,
            admitted: false,
            pending: false,
            limit: start,
        }
    }

    // ACKs and STREAM counters are connection-wide. Only consider an ACK
    // after admission and transmission. Never interpret the counts as bytes.
    fn observe(&mut self, now: Instant, sample: Sample, target: u64, start: u64) -> bool {
        let rtt = sample.rtt.max(Duration::from_millis(1));
        self.seen = now;
        self.recent = self.recent.min(rtt);
        // Age out the pre-handover RTT even during a continuous transfer.
        if now.duration_since(self.epoch) >= Duration::from_secs(5) {
            self.base = self.recent;
            self.recent = rtt;
            self.epoch = now;
        }
        self.base = self.base.min(rtt);
        let loss = sample.congestion > self.previous.congestion;
        if !self.pending && self.admitted && sample.streamed > self.previous.streamed {
            self.pending = true;
            self.progress = now;
        }
        let progress = self.pending && sample.acks > self.previous.acks;
        self.previous = sample;
        if !loss && !progress && now.duration_since(self.checked) < rtt {
            return false;
        }
        let queued = rtt.saturating_sub(self.base) > Duration::from_micros(target);
        let stalled = self.pending
            && !progress
            && now.duration_since(self.progress) >= rtt.saturating_mul(3).max(SETTLE);
        if progress {
            self.progress = now;
            self.pending = false;
            self.admitted = false;
        }
        let round = now.duration_since(self.checked) >= rtt;
        if loss || (round && (queued || stalled)) {
            self.limit = (self.limit / 2).max(start.min(48_000)).min(self.limit);
            self.checked = now;
            return true;
        }
        if progress && round && !queued {
            // Increase by at most 1/4 packet per RTT during activity, one
            // packet when quiet. A single sample can at most double the rate.
            let divisor = if target == ACTIVE_TARGET_QUEUE_US {
                4
            } else {
                1
            };
            let step = MSS * UNIT / rtt_us(rtt) / divisor;
            self.limit = self
                .limit
                .saturating_add(step.min(self.limit))
                .min(256 * 1024 * UNIT / rtt_us(rtt));
            self.checked = now;
        }
        false
    }

    fn rate(&self) -> u64 {
        let window = self.previous.cwnd.min(256 * 1024);
        self.limit
            .min(window.saturating_mul(UNIT) / rtt_us(self.previous.rtt))
            .max(1)
    }
}

struct Media {
    busy: bool,
    available: Option<u64>,
}

struct Bucket {
    media: BTreeMap<u64, Media>,
    paths: BTreeMap<usize, Path>,
    settled: Instant,

    // Positive values are debt. Negative credit is bounded to one short burst.
    debt: i128,
    measured: Option<u64>,
}

impl Bucket {
    fn new(now: Instant) -> Self {
        Self {
            media: BTreeMap::new(),
            paths: BTreeMap::new(),
            settled: now,

            debt: 0,
            measured: None,
        }
    }

    fn busy(&self) -> bool {
        self.media.values().any(|m| m.busy)
    }

    fn start_rate(&self) -> u64 {
        match self.media.values().filter_map(|m| m.available).min() {
            Some(0) => 0,
            bps => (bps.unwrap_or(INITIAL_BPS) / 10).max(1),
        }
    }

    fn rate(&self) -> u64 {
        if self.start_rate() == 0 {
            return 0;
        }
        self.measured.unwrap_or_else(|| self.start_rate())
    }

    fn settle(&mut self, now: Instant) {
        let rate = self.rate();
        let elapsed = now.saturating_duration_since(self.settled);
        let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        let credit = if self.measured.is_some() && elapsed < SETTLE {
            // A timer may wake a little late. Preserve that time for the next
            // few packets, but never save an entire idle interval for later.
            rate.saturating_mul(3_000).min(64 * 1024 * UNIT)
        } else {
            0
        };
        self.debt = (self.debt - i128::from(rate.saturating_mul(us))).max(-i128::from(credit));
        self.settled = self.settled.max(now);
    }

    // Invalidate accumulated credit, but never raise an existing congestion
    // limit just because sending video resumed or its estimate fell.
    fn restrict(&mut self, upper: u64) {
        for path in self.paths.values_mut() {
            path.limit = path.limit.min(upper);
        }
        self.measured = self.paths.values().map(Path::rate).min();
        self.debt = self.debt.max(0);
    }

    fn restart(&mut self) {
        self.paths.clear();
        self.measured = None;
        self.debt = self.debt.max(0);
    }

    fn observe(&mut self, now: Instant, sample: Sample) {
        let start = self.start_rate();
        if start == 0 || sample.cwnd == 0 {
            self.debt = self.debt.max(0);
            self.paths.remove(&sample.id);
            return;
        }
        let target = if self.busy() {
            ACTIVE_TARGET_QUEUE_US
        } else {
            TARGET_QUEUE_US
        };
        self.paths.retain(|_, p| now.duration_since(p.seen) < IDLE);
        if self.paths.is_empty() {
            self.debt = self.debt.max(0);
        }
        let path = self
            .paths
            .entry(sample.id)
            .or_insert_with(|| Path::new(now, sample, start));
        if path.observe(now, sample, target, start) {
            self.debt = self.debt.max(0);
        }
        // Independent RTT baselines and updates. Every writer pays into
        // the same bucket at the slowest active path's rate.
        let rate = self.paths.values().map(Path::rate).min();
        if rate < self.measured {
            self.debt = self.debt.max(0);
        }
        self.measured = rate;
    }

    fn reserve(&mut self, now: Instant, len: u32, sample: Sample) -> Option<Instant> {
        self.settle(now);
        self.observe(now, sample);
        let rate = self.rate();
        if rate == 0 || sample.cwnd == 0 {
            return Some(now + SETTLE);
        }
        if self.debt > 0 {
            let debt = u64::try_from(self.debt).unwrap_or(u64::MAX);
            return Some(now + Duration::from_micros(debt.div_ceil(rate)).min(SETTLE));
        }
        if let Some(path) = self.paths.get_mut(&sample.id) {
            path.admitted = true;
        }
        self.debt += i128::from(u64::from(len) * UNIT);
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
    pub(super) fn register(key: Fingerprint, sender: bool) -> Self {
        let mut state = registry();
        let id = state.next;
        state.next = state.next.wrapping_add(1);
        let now = Instant::now();
        let bucket = state.peers.entry(key).or_insert_with(|| Bucket::new(now));
        bucket.settle(now);
        if sender {
            bucket.restrict(bucket.start_rate());
        }
        bucket.media.insert(
            id,
            Media {
                busy: sender,
                available: None,
            },
        );
        Self { key, id }
    }

    pub(super) fn update(&self, available: Option<u64>) {
        if let Some(bucket) = registry().peers.get_mut(&self.key) {
            let now = Instant::now();
            bucket.settle(now);
            let before = bucket.start_rate();
            if let Some(m) = bucket.media.get_mut(&self.id) {
                let lost = m.available.is_some() && available.is_none();
                m.available = available;
                let after = bucket.start_rate();
                if before == 0 || after == 0 {
                    bucket.restart();
                } else if lost || after < before.saturating_mul(3) / 4 {
                    bucket.restrict(after);
                } else if after < before {
                    // A sequence of smaller cuts must be honored as well.
                    for path in bucket.paths.values_mut() {
                        path.limit = u64::try_from(
                            u128::from(path.limit) * u128::from(after) / u128::from(before),
                        )
                        .unwrap_or(path.limit)
                        .max(1);
                    }
                    bucket.debt = bucket.debt.max(0);
                    bucket.measured = bucket.paths.values().map(Path::rate).min();
                }
            }
        }
    }

    pub(super) fn video(&self, busy: bool) {
        if let Some(bucket) = registry().peers.get_mut(&self.key) {
            if let Some(media) = bucket.media.get_mut(&self.id) {
                if media.busy == busy {
                    return;
                }
                media.busy = busy;
                if busy {
                    let now = Instant::now();
                    bucket.settle(now);
                    bucket.restrict(bucket.start_rate());
                }
            }
        }
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        let mut state = registry();
        if let Some(bucket) = state.peers.get_mut(&self.key) {
            bucket.settle(Instant::now());
            if bucket
                .media
                .remove(&self.id)
                .is_some_and(|m| m.available == Some(0))
            {
                bucket.restart();
            }
            if bucket.media.is_empty() {
                state.peers.remove(&self.key);
            }
        }
    }
}

pub(crate) fn active(peer: &Fingerprint) -> bool {
    registry().peers.contains_key(peer)
}

pub(crate) async fn acquire(peer: &Fingerprint, len: u32, tap: &LinkTap) {
    loop {
        let sample = tap.sample();
        let wait = registry()
            .peers
            .get_mut(peer)
            .and_then(|bucket| bucket.reserve(Instant::now(), len, sample));
        let Some(ready) = wait else { return };
        // No future reservations are made by pending, potentially cancelled writes.
        sleep_until(ready).await;
    }
}

#[cfg(test)]
mod tests;
