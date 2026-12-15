use super::*;
use crate::pacer::Pacer;
use crate::proto::VIDEO_HEADER_LEN;
use crate::transport::RS_PARITY_PREFIX;
use crate::video::FRAME_HEADER_LEN;

fn sender() -> MediaSender {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    tx
}

#[test]
fn protection_quote_matches_publication_including_short_columns_and_headers() {
    for n in [1, 1156, 1157, 1653, 9152, 30_000] {
        let mut tx = sender();
        let job = tx.start_frame(Time::ZERO, 50_000);
        let size = job.service.unwrap().wire_bytes(n);
        let encoded = ownership_key_payload(n + FRAME_HEADER_LEN, (1280, 720));
        let packets = tx
            .finish_frame(Time::ZERO, &job, Some(encoded), false)
            .unwrap();
        assert_eq!(size, Some(Traffic::packets(&packets).wire_bytes()), "{n}");
    }
}

#[test]
fn the_same_rate_and_mtu_can_admit_the_first_step_and_defer_the_next() {
    let mut budget = sender().start_frame(Time::ZERO, 50_000).service.unwrap();
    budget.link_bps = 128_497;
    budget.queue_us = 449;
    assert_eq!(budget.available(200_000), 3205);
    assert_eq!(budget.wire_bytes(1498), Some(2768));
    budget.queue_us = 53_169;
    assert_eq!(budget.available(200_000), 2358);
    assert_eq!(budget.wire_bytes(1653), Some(2923));
    assert_eq!(budget.wire_bytes(9152), Some(11814));
    assert_eq!(budget.wire_bytes(usize::MAX), None);
    assert_eq!(budget.available(53_168), 0);
}

#[test]
fn a_job_owns_one_snapshot_of_all_outbound_traffic() {
    let mut tx = sender();
    let mut pacer = Pacer::new(Time::ZERO);
    let first = tx.start_frame(Time::ZERO, 50_000);
    let packets = tx
        .finish_frame(
            Time::ZERO,
            &first,
            Some(ownership_key_payload(1659, (1280, 720))),
            false,
        )
        .unwrap();
    pacer.push(packets);
    let start = tx.send_budget(&pacer).at(Time(30_000));
    let before = tx.start_frame(start, 50_000);
    let _ = pacer.dispatch(Time(40_000), u64::MAX);
    let after = tx.start_frame(tx.send_budget(&pacer).at(Time(50_000)), 50_000);
    let a = before.service.unwrap();
    let b = after.service.unwrap();
    assert_eq!(a.reserved_bytes, 2923);
    assert_eq!(b.reserved_bytes, 0);
    assert_eq!(a.available(200_000), b.available(200_000) - 2923);
    assert_eq!(a.available(1), 0);
    assert_eq!(before.started, Time(30_000));
}

#[test]
fn unrelated_codecs_and_unsuitable_packet_shapes_keep_their_existing_plan() {
    let mut tx = sender();
    tx.set_fec(Fec::Xor);
    assert!(tx.start_frame(Time::ZERO, 0).service.is_none());
    tx.set_fec(Fec::Rs);
    tx.set_max_payload(VIDEO_HEADER_LEN + RS_PARITY_PREFIX);
    assert!(tx.start_frame(Time::ZERO, 0).service.is_none());
    let mut tile = MediaSender::detached(SenderConfig::default(), Codec::Tile);
    tile.set_fec(Fec::Rs);
    assert!(tile.start_frame(Time::ZERO, 0).service.is_none());
}
