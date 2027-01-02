//! Short-lived authorization for a registered host. No wall-clock dependency.
use peerdesk_core::auth::{peer_slot, PeerTickets};
use std::time::Instant;

#[derive(Clone)]
pub struct PeerLease {
    issued: Instant,
    remaining: u64,
    tickets: [String; 2],
}
impl std::fmt::Debug for PeerLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PeerLease([redacted])")
    }
}
impl PeerLease {
    pub fn new([current, next]: [String; 2], remaining: u64) -> Option<Self> {
        if !(1..=120).contains(&remaining) || peer_slot(&current)? == peer_slot(&next)? {
            return None;
        }
        Some(Self {
            issued: Instant::now(),
            remaining,
            tickets: [current, next],
        })
    }
    pub(super) fn live(&self) -> PeerTickets {
        self.at(self.issued.elapsed().as_secs())
    }
    /// 写日志用：租约多旧了、这一轮还剩多久、现在认哪几张票据（轮次和短编号）。
    pub(super) fn describe(&self) -> String {
        let age = self.issued.elapsed().as_secs();
        let live = self.live();
        let tags: Vec<String> = [false, true]
            .iter()
            .filter_map(|odd| crate::connlog::ticket_tag(live.select(*odd)?))
            .collect();
        format!(
            "lease_age_s={age} lease_left_s={} live={}",
            i64::try_from(self.remaining).unwrap_or(0) - i64::try_from(age).unwrap_or(i64::MAX),
            if tags.is_empty() {
                "none".to_owned()
            } else {
                tags.join(",")
            }
        )
    }
    fn at(&self, elapsed: u64) -> PeerTickets {
        let mut live = PeerTickets::default();
        if elapsed < 105 {
            if elapsed < self.remaining + 5 {
                live.insert(self.tickets[0].clone());
            }
            if elapsed + 12 >= self.remaining {
                live.insert(self.tickets[1].clone());
            }
        }
        live
    }
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    #[test]
    fn overlap_is_short_and_stale_leases_fail_closed() {
        let even = format!("p0.{}", "a".repeat(64));
        let odd = format!("p1.{}", "b".repeat(64));
        let Some(lease) = PeerLease::new([even.clone(), odd.clone()], 40) else {
            panic!("valid fixture")
        };
        let mut current = PeerTickets::default();
        current.insert(even);
        let mut next = PeerTickets::default();
        next.insert(odd.clone());
        let mut both = current.clone();
        both.insert(odd);
        assert_eq!(lease.at(27), current);
        assert_eq!(lease.at(28), both);
        assert_eq!(lease.at(44), both);
        assert_eq!(lease.at(45), next);
        assert_eq!(lease.at(104), next);
        assert_eq!(lease.at(105), PeerTickets::default());
    }
    #[test]
    fn lease_rejects_invalid_or_duplicate_slots() {
        let even = format!("p0.{}", "a".repeat(64));
        let odd = format!("p1.{}", "b".repeat(64));
        for seconds in [0, 121] {
            assert!(PeerLease::new([even.clone(), odd.clone()], seconds).is_none());
        }
        assert!(PeerLease::new([even.clone(), even.clone()], 120).is_none());
        assert!(PeerLease::new([even.clone(), "password".into()], 30).is_none());
        let lease = PeerLease::new([even.clone(), odd], 30).unwrap();
        assert!(!format!("{lease:?}").contains(&even));
    }
}
