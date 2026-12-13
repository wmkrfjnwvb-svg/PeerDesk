//! 实际经过重组和帧位图，不假设解码线程已经显示。对端时钟不参与反馈决定。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::media::decode_feedback_v2;
use crate::transport::{fragment, VideoPacket};
use crate::video::{Codec, FrameHeader};
use crate::wire::Writer;

fn frame(id: u32, codec: Codec) -> Vec<VideoPacket> {
    let bytes = FrameHeader {
        codec,
        key: id == 1,
        width: 32,
        height: 32,
    }
    .frame(&[0; 24]);
    fragment(id, (id - 1).max(1), &bytes, 16).unwrap()
}

fn receive(
    rx: &mut MediaReceiver,
    schedule: &mut Schedule,
    us: u64,
    seq: u32,
    p: &VideoPacket,
) -> usize {
    let mut body = Writer::new();
    p.header.encode(&mut body);
    body.bytes(&p.data);
    schedule.received();
    rx.on_datagram_deferred(Time(us), Time::ZERO, seq, 0, &body.into_vec())
        .unwrap()
        .len()
}

// 1 的第一片已到，缺的第二片挡住 2。静默请求后，1 的末片在同一个收包事件释放两帧。
fn repaired(quiet_request: bool, blocked: bool, codec: Codec) -> (MediaReceiver, Schedule) {
    let mut rx = MediaReceiver::detached(Time::ZERO, 500_000);
    rx.set_reports(true);
    rx.set_keyframe_grace(true);
    let mut schedule = Schedule::new(Time::ZERO);
    let a = frame(1, codec);
    let b = frame(2, codec);
    assert_eq!((a.len(), b.len()), (2, 2));
    receive(&mut rx, &mut schedule, 1_000, 0, &a[0]);
    if blocked {
        receive(&mut rx, &mut schedule, 3_000, 2, &b[0]);
        receive(&mut rx, &mut schedule, 4_000, 3, &b[1]);
    }
    let first = schedule.poll(&mut rx, Time(20_000)).report.unwrap();
    assert_eq!(first.reason, Reason::Received);
    if quiet_request {
        let nack = schedule.poll(&mut rx, Time(40_000)).report.unwrap();
        assert_eq!(nack.reason, Reason::Missing);
        let (_, requests, _) = decode_feedback_v2(&nack.body).unwrap();
        assert!(requests.contains(&(1, 1)));
    }
    let count = receive(&mut rx, &mut schedule, 52_000, 4, &a[1]);
    if blocked {
        assert_eq!(count, 2);
    } else {
        receive(&mut rx, &mut schedule, 55_000, 5, &b[0]);
        receive(&mut rx, &mut schedule, 56_000, 6, &b[1]);
    }
    let settled = schedule.poll(&mut rx, Time(60_000)).report.unwrap();
    assert_eq!(settled.reason, Reason::Settled);
    let (fb, _, _) = decode_feedback_v2(&settled.body).unwrap();
    assert!(fb.confirms(1) && fb.confirms(2));
    assert_eq!(rx.stats().decoded, 0);
    (rx, schedule)
}

#[test]
fn released_chain_reconfirms_once_without_replaying_loss_progress_or_arrivals() {
    let (mut rx, mut schedule) = repaired(true, true, Codec::H264);
    assert!(schedule.poll(&mut rx, Time(60_000)).report.is_none());
    let ack = schedule
        .poll(&mut rx, Time(80_000))
        .report
        .expect("确认同次释放的参考与后继");
    let (fb, requests, report) = decode_feedback_v2(&ack.body).unwrap();
    assert!(fb.confirms(1) && fb.confirms(2));
    assert!(requests.is_empty() && report.is_none());
    assert_eq!(fb.recv_bytes_per_s, 0);
    assert!(schedule.poll(&mut rx, Time(100_000)).report.is_none());
}

#[test]
fn a_floor_jump_or_other_codec_does_not_prove_a_requested_h264_chain() {
    for (request, blocked, codec) in [
        (true, false, Codec::H264),
        (false, true, Codec::H264),
        (true, true, Codec::Tile),
    ] {
        let (mut rx, mut schedule) = repaired(request, blocked, codec);
        assert!(schedule.poll(&mut rx, Time(80_000)).report.is_none());
    }
}

#[test]
fn normal_traffic_coalesces_and_a_reported_decode_failure_cancels_the_confirmation() {
    let (mut rx, mut schedule) = repaired(true, true, Codec::H264);
    schedule.received();
    let next = schedule.poll(&mut rx, Time(80_000)).report.unwrap();
    assert_eq!(next.reason, Reason::Received);
    assert!(schedule.poll(&mut rx, Time(100_000)).report.is_none());
    let (mut rx, mut schedule) = repaired(true, true, Codec::H264);
    rx.decode_failed();
    assert!(schedule.poll(&mut rx, Time(80_000)).report.is_none());
}
