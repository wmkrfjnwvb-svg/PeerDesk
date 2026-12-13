use super::*;

const RATE: u64 = 800_000;

fn group() -> ProbeCluster {
    ProbeCluster {
        id: 8,
        target_bps: u64::from(PROBE_PACKET_BYTES) * 800,
        packets: 2,
    }
}

fn media(frame: u32, n: usize) -> Vec<Outgoing> {
    (0u16..)
        .zip(pkt(n))
        .map(|(i, mut p)| {
            p.flags = 0;
            p.fragment = Some((frame, i));
            p
        })
        .collect()
}

fn running() -> Pacer {
    let mut p = Pacer::new(Time::ZERO);
    let mut queued = media(7, 7);
    queued[6].flags = crate::media::FLAG_PARITY;
    p.push(queued);
    assert_eq!(p.dispatch(Time::ZERO, RATE).packets.len(), 5);
    p.push_after_started(group());
    p
}

#[test]
fn outstanding_tail_keeps_its_own_due_time() {
    let mut p = running();
    assert_eq!(p.next_due(Time::ZERO, RATE), Some(Time(2010)));
    let before = p.dispatch(Time::ZERO, RATE);
    assert!(before.packets.is_empty());
    assert_eq!(before.credit.after, -200);
    let sixth = p.dispatch(Time(2010), RATE);
    assert_eq!(sixth.packets.len(), 1);
    assert_eq!(sixth.packets[0].fragment, Some((7, 5)));
    assert_eq!(sixth.credit.after, -999);
}

#[test]
fn one_frame_does_not_extend_to_a_later_publication() {
    let mut p = running();
    p.push(media(8, 2));
    let done = p.dispatch(Time(100_000), RATE);
    assert_eq!(done.packets.len(), 3);
    assert_eq!(done.packets[0].fragment, Some((7, 5)));
    assert_eq!(done.packets[1].fragment, Some((7, 6)));
    assert_eq!(done.packets[2].kind, PacketKind::Probe(8));
    assert_eq!(done.credit.after, 2800);
    assert_eq!(p.next_due(Time(100_000), RATE), Some(Time(110_000)));
    let remainder = p.dispatch(Time(110_000), RATE);
    assert_eq!(remainder.packets[0].kind, PacketKind::Probe(8));
    assert_eq!(remainder.packets[1].fragment, Some((8, 0)));
    assert!(p.is_empty());
}

#[test]
fn cancellation_new_frame_and_intervening_retry_do_not_hold_a_probe() {
    let mut canceled = running();
    assert_eq!(canceled.retain(|_| false), 2);
    let mut new = Pacer::new(Time::ZERO);
    new.push(media(8, 2));
    new.push_after_started(group());
    let mut retry = running();
    let mut packets = media(7, 1);
    packets[0].kind = PacketKind::Retransmit;
    retry.push_front(packets);
    for mut p in [canceled, new, retry] {
        assert_eq!(p.next_due(Time::ZERO, RATE), Some(Time::ZERO));
        let started = p.dispatch(Time::ZERO, RATE);
        assert_eq!(started.packets.len(), 1);
        assert_eq!(started.packets[0].kind, PacketKind::Probe(8));
    }
}
