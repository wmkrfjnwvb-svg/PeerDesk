//! 清晰起步两端走完整一趟：换尺寸、推迟显示、结论、提前编和用户操作。字节数和 QP 取自 1440×900 桌面的实测。
use super::*;
use crate::media::planner::Capture;
use crate::pacer::Pacer;

const OW: u64 = 90_000;
const NATIVE: (u16, u16) = (1440, 900);

fn key_frame(bytes: usize, size: (u16, u16), qp: u8) -> EncodedFrame {
    let header = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: size.0,
        height: size.1,
    };
    EncodedFrame {
        payload: header.frame(&vec![0; bytes]),
        key: true,
        qp: Some(qp),
    }
}

struct Pair {
    tx: MediaSender,
    rx: MediaReceiver,
    seq: u32,
    shown: Vec<(u64, u32, (u16, u16))>,
}

impl Pair {
    fn new(rehearsal: bool) -> Self {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_reports(true);
        tx.set_fec(Fec::Rs);
        tx.set_start_probe(true);
        tx.set_sharp_start(true);
        tx.set_sharp_rehearsal(rehearsal);
        let mut rx = MediaReceiver::detached(Time::ZERO, 2_000_000);
        rx.set_reports(true);
        rx.set_fec(Fec::Rs);
        rx.set_sharp_start(true);
        Self {
            tx,
            rx,
            seq: 0,
            shown: Vec::new(),
        }
    }

    /// 同时交网，每包隔 `gap` 到达。返回最后一个包到达的时刻。
    fn carry(&mut self, sent: Time, out: &[Outgoing], gap: u64) -> Time {
        let mut at = sent.plus(OW);
        for packet in out {
            self.tx.on_packet_sent(sent, self.seq, packet);
            let jobs = self
                .rx
                .on_datagram_deferred(at, sent, self.seq, packet.flags, &packet.body)
                .unwrap();
            self.seq += 1;
            for job in jobs {
                let size = (job.header.width, job.header.height);
                if self.rx.start_display(at, job.frame_id) == StartDisplay::Show {
                    self.shown.push((at.micros(), job.frame_id, size));
                }
            }
            if let Some(frame) = self.rx.release_start(at) {
                self.shown.push((at.micros(), frame, (0, 0)));
            }
            at = at.plus(gap);
        }
        at
    }

    fn first(&mut self) -> Vec<Outgoing> {
        self.tx.screen_changed(Time::ZERO);
        let job = self.tx.start_frame(Time::ZERO, 2 * OW);
        assert_eq!((job.scale_permille, job.key_qp), (500, None));
        let half = key_frame(5_400, (720, 450), 49);
        self.tx
            .finish_frame(Time(5_000), &job, Some(half), true)
            .unwrap()
    }

    fn report(&mut self, at: Time) {
        let body = self.rx.feedback_datagram(at);
        self.tx.on_feedback_datagram(at.plus(OW), &body).unwrap();
    }
}

#[test]
fn a_wide_link_defers_the_half_picture_and_shows_the_native_key_first() {
    let mut p = Pair::new(false);
    let out = p.first();
    assert!(out.len() >= 8, "原片不够时校验包补足：{}", out.len());
    let at = p.carry(Time(5_000), &out, 480);
    assert!(p.shown.is_empty(), "半分辨率已解码、先不显示");
    assert!(p.rx.start_release_at().unwrap() <= at.plus(HOLD_LIMIT_US));
    p.report(at);
    let now = at.plus(OW + 1_000);
    let job = p.tx.start_frame(now, 2 * OW);
    assert_eq!(
        (job.scale_permille, job.key_qp, job.frame_id),
        (1000, Some(25), 2)
    );
    let out =
        p.tx.finish_frame(now, &job, Some(key_frame(20_000, NATIVE, 25)), true)
            .unwrap();
    p.carry(now, &out, 480);
    assert_eq!(p.shown.len(), 1);
    assert_eq!((p.shown[0].1, p.shown[0].2), (2, NATIVE));
}

/// 原尺寸首帧（显卡采集、硬件编码）：只有最前 16 个包当包串，夹在中间的粗帧不算清晰帧。
#[test]
fn a_native_first_key_is_held_and_coarse_followers_do_not_replace_it() {
    let mut p = Pair::new(false);
    p.tx.start_at_native_size();
    p.tx.screen_changed(Time::ZERO);
    let job = p.tx.start_frame(Time::ZERO, 2 * OW);
    assert_eq!((job.scale_permille, job.key_qp), (1000, None));
    let first =
        p.tx.finish_frame(Time(5_000), &job, Some(key_frame(40_000, NATIVE, 38)), true)
            .unwrap();
    let at = p.carry(Time(5_000), &first, 480);
    assert!(p.shown.is_empty(), "粗的首帧先不显示");
    // 异步硬编在首帧发布时手上还有一帧：照发，控制端接着等
    let coarse = p.tx.start_frame(Time(20_000), 2 * OW);
    let mut delta = key_frame(1_000, NATIVE, 36);
    delta.key = false;
    let plain = delta.payload.len();
    let out =
        p.tx.finish_frame(Time(20_000), &coarse, Some(delta), true)
            .unwrap();
    assert!(out.iter().map(|o| o.body.len()).sum::<usize>() > plain);
    p.carry(at, &out, 480);
    assert!(p.shown.is_empty(), "粗帧不算清晰帧");
    p.report(at.plus(1_000));
    let now = at.plus(OW + 2_000);
    let job = p.tx.start_frame(now, 2 * OW);
    assert_eq!((job.scale_permille, job.key_qp), (1000, Some(25)));
    let out =
        p.tx.finish_frame(now, &job, Some(key_frame(150_000, NATIVE, 25)), true)
            .unwrap();
    p.carry(now, &out, 480);
    assert_eq!(
        p.shown.iter().map(|s| s.1).collect::<Vec<_>>(),
        vec![job.frame_id]
    );
}

/// 2027-01-02 真机（Intel 核显的 Windows 被控）：打开编码器 663 毫秒，编首帧约 10 毫秒。清晰帧同样大小、
/// 不用再打开，预告里不该有这 663 毫秒；以前 15 场里 15 场因此被判“赶不上”。
#[test]
fn opening_the_encoder_is_not_promised_again_for_a_native_sharp_key() {
    let held = |open_us: u64| {
        let mut p = Pair::new(false);
        p.tx.start_at_native_size();
        p.tx.screen_changed(Time::ZERO);
        let job = p.tx.start_frame(Time::ZERO, 2 * OW);
        p.tx.set_open_time(open_us);
        let done = Time(673_000);
        let first =
            p.tx.finish_frame(done, &job, Some(key_frame(18_000, NATIVE, 47)), true)
                .unwrap();
        p.carry(done, &first, 480);
        p.rx.start_release_at().is_some()
    };
    assert!(held(663_000), "清晰帧马上就能编，等它");
    assert!(!held(0), "真的要编这么久时不等");
}

#[test]
fn a_narrow_link_shows_the_half_picture_on_arrival() {
    let mut p = Pair::new(true);
    let out = p.first();
    let job = p.tx.take_sharp_rehearsal(Time(5_000)).unwrap();
    assert_eq!((job.frame_id, job.scale_permille), (2, 1000));
    let data = out.iter().filter(|o| o.flags & FLAG_PARITY == 0).count();
    let at = p.carry(Time(5_000), &out, 9_600);
    let last = 5_000 + OW + u64::try_from(data - 1).unwrap() * 9_600;
    assert_eq!(
        p.shown,
        vec![(last, 1, (720, 450))],
        "收齐就显示，和今天一样"
    );
    assert_eq!(p.tx.sharp_rehearsal(), Rehearsal::Wait);
    p.report(at);
    assert_eq!(p.tx.sharp_rehearsal(), Rehearsal::Discard);
    assert_eq!(p.tx.encode_size(NATIVE), (720, 450));
}

#[test]
fn a_rehearsed_key_is_published_without_a_second_encode() {
    let mut p = Pair::new(true);
    let out = p.first();
    let job = p.tx.take_sharp_rehearsal(Time(5_000)).unwrap();
    assert!(
        p.tx.take_sharp_rehearsal(Time(5_000)).is_none(),
        "只提前编一次"
    );
    let at = p.carry(Time(5_000), &out, 480);
    p.report(at);
    let now = at.plus(OW + 1_000);
    assert_eq!(p.tx.sharp_rehearsal(), Rehearsal::Publish);
    let pacer = Pacer::new(now);
    let plan = p.tx.plan_frame(now, &pacer, true, Capture::Changed, false);
    assert!(plan.into_start().is_none(), "成品马上要发，不另编一帧");
    let out =
        p.tx.finish_frame(now, &job, Some(key_frame(20_000, NATIVE, 25)), true)
            .unwrap();
    p.carry(now, &out, 480);
    assert_eq!((p.shown.len(), p.shown[0].2), (1, NATIVE));
}

#[test]
fn a_blinking_cursor_keeps_the_sharp_key_but_an_operation_takes_over() {
    for (capture, kept) in [
        (Capture::Changed, true),
        (Capture::Interactive, true),
        (Capture::Operation { age_us: 0 }, false),
    ] {
        let mut p = Pair::new(true);
        let out = p.first();
        p.tx.take_sharp_rehearsal(Time(5_000)).unwrap();
        let at = p.carry(Time(5_000), &out, 480);
        p.report(at);
        let now = at.plus(OW + 1_000);
        p.tx.screen_changed(now);
        let _ = p.tx.plan_frame(now, &Pacer::new(now), true, capture, false);
        let want = if kept {
            Rehearsal::Publish
        } else {
            Rehearsal::Discard
        };
        assert_eq!(p.tx.sharp_rehearsal(), want, "{capture:?}");
    }
    let mut p = Pair::new(false);
    let out = p.first();
    let at = p.carry(Time(5_000), &out, 480);
    p.rx.note_start_operation(at);
    assert_eq!(p.rx.release_start(at), Some(1), "控制端马上显示手上的");
}

#[test]
fn a_lost_verdict_falls_back_to_the_usual_start() {
    let mut p = Pair::new(false);
    let out = p.first();
    let at = p.carry(Time(5_000), &out, 480);
    // 老接收端、或结论没带到：确认照常，里面没有结论
    let body = encode_feedback_v2(
        &Feedback {
            floor: 1,
            delivered: 1,
            ..Feedback::default()
        },
        &[],
        None,
    );
    let heard = at.plus(OW);
    p.tx.on_feedback_datagram(heard, &body).unwrap();
    assert!(p.tx.admission(heard).key_pending, "短等一下结论");
    p.tx.on_tick(heard.plus(50_000));
    assert!(!p.tx.admission(heard.plus(50_000)).key_pending);
    assert_eq!(p.tx.encode_size(NATIVE), (720, 450));
    // 接收端到时限自己显示
    let until = p.rx.start_release_at().unwrap();
    assert_eq!(p.rx.release_start(until), Some(1));
}
