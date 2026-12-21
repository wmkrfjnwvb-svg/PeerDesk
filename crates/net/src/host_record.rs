//! 被控端会话循环里的记录点（M1 的 R3，设计 2.1 节）：只做不用改核心库、直接取得到的那部分——
//! 反馈、帧（含类别、QP、码率）、每帧和每个探测组的测量、带发生时间的决定、每秒的重传汇总、传输、输入、元数据、
//! 开始和结束。决定的种类代码、没编的拍的原因、变化面积、采集数字统计要改核心库（变化面积还要改编码线程的接口），
//! 属于 R5 里还没做的部分。
//!
//! 这里只读会话状态、把它们变成记录交给记录线程；不影响会话怎么走。每个记录的构造都是纯函数，单独测。
//! 时间是从会话开始（握手完成、循环开始）算起的微秒。

#[cfg(any(test, not(feature = "webrtc")))]
use std::borrow::Cow;

#[cfg(any(test, not(feature = "webrtc")))]
use peerdesk_core::estimator::FrameMeasure;
#[cfg(any(test, not(feature = "webrtc")))]
use peerdesk_core::media::{FrameJob, SenderStats};
use peerdesk_core::proto::PeerOs;
#[cfg(any(test, not(feature = "webrtc")))]
use peerdesk_core::record::{Decision, FrameClass, FrameOutcome, Measure, Retransmit, Timing};
use peerdesk_core::record::{EndReason, Frame, InputLevel, Meta, Record, Role, Transport};
use peerdesk_core::time::Time;
#[cfg(any(test, not(feature = "webrtc")))]
use peerdesk_core::video::{EncodeTiming, EncodedFrame};
#[cfg(not(feature = "webrtc"))]
use peerdesk_core::{media::MediaSender, record::Feedback};

use crate::node::QuicStats;
use crate::recorder::{Finishing, RecordSetup, Recorder};

/// 会话开始时已知的、写进文件头的参数。
#[derive(Debug)]
pub(crate) struct Params<'a> {
    /// 会话号（见 `Link::session_id`）；导不出来时为 `None`。
    pub session_id: Option<[u8; 16]>,
    /// 握手协商出的共同能力位。
    pub caps: u32,
    /// 编码格式。
    pub codec: &'a str,
    /// 码率估计器的名字。
    pub estimator: &'a str,
    /// 内容策略的名字。
    pub policy: &'a str,
    /// 帧率设定。
    pub fps: u32,
    /// 起步码率。
    pub start_bps: u64,
    /// 码率上限。
    pub max_bps: u64,
    /// 会话开始时的墙上时间（Unix 微秒）。
    pub wall_start_us: u64,
}

/// 被控端的一份会话记录和它的每秒汇总基线。
#[derive(Debug)]
pub(crate) struct HostJournal {
    rec: Recorder,
    t0: Time,
    #[cfg(not(feature = "webrtc"))]
    last_sender: SenderStats,
    last_quic: QuicStats,
    last_input: u64,
}

impl HostJournal {
    /// 开始记录。打不开（目录建不出来、没有权限、磁盘满）时写日志说明原因，返回 `None`，会话不记录继续。
    pub(crate) fn open(
        setup: &RecordSetup,
        params: &Params<'_>,
        now: Time,
        quic: QuicStats,
    ) -> Option<Self> {
        let mut meta = Meta::new(Role::Host, params.wall_start_us);
        meta.program_version.clone_from(&setup.program_version);
        meta.commit.clone_from(&setup.commit);
        meta.session_id = params.session_id;
        meta.os = Some(PeerOs::current());
        meta.codec = Some(params.codec.to_owned());
        meta.estimator = Some(params.estimator.to_owned());
        meta.policy = Some(params.policy.to_owned());
        meta.fps = Some(params.fps);
        meta.start_bps = Some(params.start_bps);
        meta.max_bps = Some(params.max_bps);
        meta.caps = Some(params.caps);
        match Recorder::start_in_dir(&setup.dir, &meta, setup.retention) {
            Ok(rec) => Some(Self {
                rec,
                t0: now,
                #[cfg(not(feature = "webrtc"))]
                last_sender: SenderStats::default(),
                last_quic: quic,
                last_input: 0,
            }),
            Err(e) => {
                crate::note!(
                    warn,
                    "会话记录没有打开，这次会话不记录（目录 {}）：{e}",
                    setup.dir.display()
                );
                None
            }
        }
    }

    fn at(&self, now: Time) -> u64 {
        now.since(self.t0)
    }

    /// 处理完一份反馈：发送端看到的和算出的。发送端还没有观测时不记。
    #[cfg(not(feature = "webrtc"))]
    pub(crate) fn feedback(&self, now: Time, media: &MediaSender) {
        if let Some(obs) = media.last_observation() {
            let f = Feedback::from_observation(&obs, media.rate_bps(), media.rate_state());
            self.rec.record(self.at(now), Record::Feedback(f));
        }
    }

    /// 一个编码任务结束。
    pub(crate) fn frame(&self, now: Time, frame: Frame) {
        self.rec.record(self.at(now), Record::Frame(frame));
    }

    /// 取走码率控制测完的帧和探测组，各记一条测量。时间是对账完成的时刻（记在测量自己带的时间上）。
    #[cfg(not(feature = "webrtc"))]
    pub(crate) fn measures(&self, media: &mut MediaSender) {
        for m in media.take_measures() {
            self.rec
                .record(self.at(m.at), Record::Measure(measure_record(&m)));
        }
    }

    /// 一批决定（见 `MediaSender::take_timed_events`），各记一条，时间是它们发生的时刻。
    #[cfg(not(feature = "webrtc"))]
    pub(crate) fn decisions(&self, events: &[(Time, String)]) {
        for (at, text) in events {
            self.rec
                .record(self.at(*at), Record::Decision(decision_record(text)));
        }
    }

    /// 每秒记录业务 QUIC 和输入。WebRTC 的重传由 RTP 引擎处理，
    /// 不为旧协议生成虚构的全零重传记录。
    pub(crate) fn second(
        &mut self,
        now: Time,
        #[cfg(not(feature = "webrtc"))] sender: SenderStats,
        quic: QuicStats,
        input_total: u64,
    ) {
        let at = self.at(now);
        #[cfg(not(feature = "webrtc"))]
        let last_sender = std::mem::replace(&mut self.last_sender, sender);
        let last_quic = std::mem::replace(&mut self.last_quic, quic);
        let input =
            input_total.saturating_sub(std::mem::replace(&mut self.last_input, input_total));
        #[cfg(not(feature = "webrtc"))]
        self.rec.record(
            at,
            Record::Retransmit(retransmit_delta(&last_sender, &sender)),
        );
        self.rec
            .record(at, Record::Transport(transport_delta(&last_quic, &quic)));
        self.rec.record(at, Record::Input(InputLevel::of(input)));
    }

    /// 会话结束：把最后不足一秒的汇总写进去，交代结束原因，关闭队列。不等记录线程写完。
    pub(crate) fn finish(
        mut self,
        now: Time,
        #[cfg(not(feature = "webrtc"))] sender: SenderStats,
        quic: QuicStats,
        input_total: u64,
        reason: EndReason,
    ) -> Finishing {
        #[cfg(not(feature = "webrtc"))]
        self.second(now, sender, quic, input_total);
        #[cfg(feature = "webrtc")]
        self.second(now, quic, input_total);
        let at = self.at(now);
        self.rec.finish(at, reason)
    }
}

/// 码率控制的一次测量换成记录（换算见 [`Measure::from_frame`]）。
#[cfg(any(test, not(feature = "webrtc")))]
pub(crate) fn measure_record(m: &FrameMeasure) -> Measure {
    Measure::from_frame(m)
}

/// 一条决定的记录：文字原文，和文字日志里 `决定 …` 后面的一样。
#[cfg(any(test, not(feature = "webrtc")))]
pub(crate) fn decision_record(text: &str) -> Decision {
    Decision {
        text: text.to_owned(),
    }
}

/// 这一秒里发送端的重传计数（两次累计值的差）。
#[cfg(any(test, not(feature = "webrtc")))]
pub(crate) fn retransmit_delta(last: &SenderStats, now: &SenderStats) -> Retransmit {
    Retransmit {
        requested: now.nack_requests.saturating_sub(last.nack_requests),
        resent: now.retransmitted.saturating_sub(last.retransmitted),
        capped: now.resend_capped.saturating_sub(last.resend_capped),
        lost_frames: now.lost.saturating_sub(last.lost),
    }
}

/// 这一秒里 QUIC 的计数（两次累计值的差；拥塞窗口和 MTU 是当前值）。
pub(crate) fn transport_delta(last: &QuicStats, now: &QuicStats) -> Transport {
    Transport {
        app_sent: now.app_sent.saturating_sub(last.app_sent),
        frames_sent: now
            .datagram_frames_sent
            .saturating_sub(last.datagram_frames_sent),
        too_large: now.app_too_large.saturating_sub(last.app_too_large),
        lost_packets: now.lost_packets.saturating_sub(last.lost_packets),
        congestion_events: now.congestion_events.saturating_sub(last.congestion_events),
        cwnd_bytes: now.cwnd,
        mtu: now.mtu,
    }
}

/// 编出的帧的信息：（码流字节数，是不是关键帧，QP）。
#[cfg(any(test, not(feature = "webrtc")))]
pub(crate) type EncodedInfo = (usize, bool, Option<u8>);

/// 编码结果里出了帧的话，是它的信息；没出帧或编码出错为 `None`。
#[cfg(any(test, not(feature = "webrtc")))]
pub(crate) fn encoded_info(
    result: &Result<
        (Option<EncodedFrame>, peerdesk_core::video::RefineStatus),
        peerdesk_core::Error,
    >,
) -> Option<EncodedInfo> {
    let (encoded, _) = result.as_ref().ok()?;
    encoded.as_ref().map(|e| (e.payload.len(), e.key, e.qp))
}

/// 一个编码任务结束时的帧记录。`encoded` 见 [`encoded_info`]；`changed` 是交任务时画面变没变；
/// `captured_ago_us` 是采集时间在现在之前多少微秒。
#[cfg(any(test, not(feature = "webrtc")))]
pub(crate) fn frame_record(
    job: &FrameJob,
    took_us: u64,
    timing: &EncodeTiming,
    encoded: Option<EncodedInfo>,
    changed: bool,
    captured_ago_us: u64,
) -> Frame {
    let (outcome, key, qp) = match encoded {
        // 硬件编码出的帧本身不带 QP，编码器从码流里读出的片 QP 在 `timing` 里（12-05 实测的记录因此没有 QP，
        // 看不出大帧超预算时 QP 是不是已经顶到宽带上限）
        Some((bytes, key, qp)) => (
            FrameOutcome::Sent {
                bytes: u32::try_from(bytes).unwrap_or(u32::MAX),
            },
            key,
            qp.or(timing.qp),
        ),
        None if timing.dropped => (FrameOutcome::DroppedByEncoder, false, None),
        None => (FrameOutcome::NoOutput, false, None),
    };
    Frame {
        frame_id: job.frame_id,
        captured_ago_us: Some(captured_ago_us),
        class: FrameClass::of(key, changed),
        key_reason: Cow::Borrowed(timing.key_reason),
        budget_bytes: u32::try_from(job.budget).ok(),
        outcome,
        scale_permille: Some(job.scale_permille),
        size: (timing.width > 0 && timing.height > 0).then_some((timing.width, timing.height)),
        timing: Some(Timing {
            took_us,
            scale_us: timing.scale_us,
            convert_us: timing.convert_us,
            wait_us: timing.wait_us,
            encode_us: timing.encode_us,
        }),
        hardware: timing.hardware,
        qp,
        rate_bps: Some(job.rate_bps),
        link_bps: Some(job.link_bps),
        interval_us: Some(job.interval_us),
    }
}

/// 会话为什么结束。`failed` 是本端自己出的错（编码线程没了、编码或分片出错）；
/// 其余按连接的状态分：对端退出程序、网络断了、否则是正常结束。
pub(crate) const fn end_reason(failed: bool, peer_quit: bool, link_lost: bool) -> EndReason {
    if failed {
        EndReason::Failed
    } else if peer_quit {
        EndReason::PeerQuit
    } else if link_lost {
        EndReason::LinkLost
    } else {
        EndReason::Normal
    }
}

/// 文件头里要用的墙上时间。
pub(crate) fn wall_now_us() -> u64 {
    crate::framelog::unix_us()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn job() -> FrameJob {
        FrameJob {
            changed: true,
            frame_id: 7,
            budget: 40_000,
            delayed_window: None,
            protection: (0, 0),
            service: None,
            burst_limit: None,
            change_headroom: None,
            change_gap_us: None,
            lost: Vec::new(),
            feedback: None,
            scale_permille: 750,
            view: None,
            rate_stale: false,
            rate_bps: 4_800_000,
            link_bps: 6_000_000,
            started: Time::ZERO,
            interval_us: 16_666,
        }
    }

    #[test]
    fn counters_are_deltas_and_current_values() {
        let last = SenderStats {
            nack_requests: 10,
            retransmitted: 8,
            resend_capped: 1,
            lost: 2,
            ..SenderStats::default()
        };
        let now = SenderStats {
            nack_requests: 15,
            retransmitted: 12,
            resend_capped: 1,
            lost: 3,
            ..SenderStats::default()
        };
        let r = retransmit_delta(&last, &now);
        assert_eq!(
            (r.requested, r.resent, r.capped, r.lost_frames),
            (5, 4, 0, 1)
        );
        // 计数倒退（不该发生）：按 0，不溢出
        assert_eq!(retransmit_delta(&now, &last).requested, 0);

        let q0 = QuicStats {
            app_sent: 100,
            datagram_frames_sent: 90,
            app_too_large: 1,
            lost_packets: 2,
            congestion_events: 1,
            cwnd: 10_000,
            mtu: 1200,
            ..QuicStats::default()
        };
        let q1 = QuicStats {
            app_sent: 160,
            datagram_frames_sent: 148,
            app_too_large: 1,
            lost_packets: 5,
            congestion_events: 2,
            cwnd: 30_000,
            mtu: 1452,
            ..QuicStats::default()
        };
        let t = transport_delta(&q0, &q1);
        assert_eq!((t.app_sent, t.frames_sent, t.too_large), (60, 58, 0));
        assert_eq!((t.lost_packets, t.congestion_events), (3, 1));
        assert_eq!((t.cwnd_bytes, t.mtu), (30_000, 1452));
    }

    #[test]
    fn frame_records_carry_what_the_loop_knows() {
        let timing = EncodeTiming {
            scale_us: 1_000,
            convert_us: 3_000,
            encode_us: 9_000,
            wait_us: 500,
            hardware: true,
            width: 1280,
            height: 720,
            key_reason: "有帧丢了（接收端解不了后面的帧）",
            ..EncodeTiming::default()
        };
        let f = frame_record(
            &job(),
            14_000,
            &timing,
            Some((38_000, true, Some(31))),
            true,
            4_200,
        );
        assert_eq!(
            (f.frame_id, f.sent_bytes(), f.class),
            (7, Some(38_000), FrameClass::Key)
        );
        assert_eq!(f.key_reason, "有帧丢了（接收端解不了后面的帧）");
        assert_eq!(
            (f.budget_bytes, f.scale_permille),
            (Some(40_000), Some(750))
        );
        assert_eq!(
            (f.size, f.captured_ago_us),
            (Some((1280, 720)), Some(4_200))
        );
        assert_eq!(f.timing.unwrap().wait_us, 500);
        assert!(f.hardware);
        assert_eq!(
            (f.qp, f.rate_bps, f.link_bps, f.interval_us),
            (Some(31), Some(4_800_000), Some(6_000_000), Some(16_666))
        );
        // 硬件编码：帧不带 QP，用编码器从码流里读的
        let read = EncodeTiming {
            qp: Some(27),
            ..timing
        };
        let f = frame_record(&job(), 1, &read, Some((9_000, false, None)), true, 0);
        assert_eq!(f.qp, Some(27));
        // 没出帧：没有字节；没变化也没出关键帧是补清晰；尺寸不知道
        let none = frame_record(&job(), 1_000, &EncodeTiming::default(), None, false, 0);
        assert_eq!(
            (none.outcome, none.class, none.size),
            (FrameOutcome::NoOutput, FrameClass::Refine, None)
        );
        // 硬件编码器的码控把帧丢了：和“没东西要发”分开
        let dropped = EncodeTiming {
            dropped: true,
            ..EncodeTiming::default()
        };
        let lost = frame_record(&job(), 1_000, &dropped, None, true, 0);
        assert_eq!(lost.outcome, FrameOutcome::DroppedByEncoder);
        assert_eq!(lost.sent_bytes(), None);
        let content = frame_record(
            &job(),
            1,
            &EncodeTiming::default(),
            Some((10, false, None)),
            true,
            0,
        );
        assert_eq!(content.class, FrameClass::Content);
        assert_eq!(content.qp, None, "硬件编码器不知道 QP");
        // 没出帧：没有 QP，码率照样记
        assert_eq!((none.qp, none.rate_bps), (None, Some(4_800_000)));
        // 预算大得装不进 u32：不知道
        let mut huge = job();
        huge.budget = usize::MAX;
        assert_eq!(
            frame_record(&huge, 1, &EncodeTiming::default(), None, false, 0).budget_bytes,
            None
        );
    }

    #[test]
    fn encoded_info_reads_the_result() {
        let ok: Result<
            (Option<EncodedFrame>, peerdesk_core::video::RefineStatus),
            peerdesk_core::Error,
        > = Ok((
            Some(EncodedFrame {
                payload: vec![0; 12],
                key: true,
                qp: Some(28),
            }),
            false.into(),
        ));
        assert_eq!(encoded_info(&ok), Some((12, true, Some(28))));
        assert_eq!(encoded_info(&Ok((None, true.into()))), None);
        assert_eq!(
            encoded_info(&Err(peerdesk_core::Error::InvalidArgument("x"))),
            None
        );
    }

    #[test]
    fn a_measure_keeps_send_times_relative_and_receive_times_raw() {
        use peerdesk_core::record::{MeasureVerdict, UnusedWhy};
        let m = FrameMeasure {
            at: Time(1_000_000),
            probe: false,
            id: 9,
            sent: 20,
            arrived: 19,
            lost: 1,
            bytes: 24_000,
            first_send: Some(Time(940_000)),
            last_send: Some(Time(949_000)),
            first_recv: Some(Time(7_654_321_000)),
            last_recv: Some(Time(7_654_346_000)),
            dispatch_bps: Some(7_200_000),
            trial_limit_bytes_per_s: Some(1_000_000),
            matched_send_bps: None,
            observation: None,
            jitter_us: 800,
            verdict: MeasureVerdict::Unused(UnusedWhy::Band),
            sample_bps: 6_000_000,
            stretch_us: 16_000,
            capacity_before_bps: 8_000_000,
            capacity_after_bps: 8_000_000,
            rate_after_bps: 5_600_000,
        };
        let r = measure_record(&m);
        assert_eq!(
            (r.id, r.probe, r.sent, r.arrived, r.lost),
            (9, false, 20, 19, 1)
        );
        assert_eq!(
            r.first_send_ago_us,
            Some(60_000),
            "记录时间 − 第一个包发出的时间"
        );
        assert_eq!(r.send_span_us, 9_000);
        assert_eq!(r.first_recv_us, Some(7_654_321_000), "接收端时钟，原样");
        assert_eq!(r.recv_span_us, 25_000);
        assert_eq!(
            (r.verdict, r.sample_bps, r.stretch_us, r.rate_after_bps),
            (m.verdict, 6_000_000, 16_000, 5_600_000)
        );
        // 一个包都没到、一个包都没发：没有到达时间，跨度 0
        let none = FrameMeasure {
            first_send: None,
            last_send: None,
            first_recv: None,
            last_recv: None,
            ..m
        };
        let r = measure_record(&none);
        assert_eq!((r.first_send_ago_us, r.first_recv_us), (None, None));
        assert_eq!((r.send_span_us, r.recv_span_us), (0, 0));
        assert_eq!(decision_record("码率 1 → 2").text, "码率 1 → 2");
    }

    #[test]
    fn the_end_reason_follows_the_cause() {
        assert_eq!(end_reason(true, true, true), EndReason::Failed);
        assert_eq!(end_reason(false, true, true), EndReason::PeerQuit);
        assert_eq!(end_reason(false, false, true), EndReason::LinkLost);
        assert_eq!(end_reason(false, false, false), EndReason::Normal);
    }

    #[test]
    fn a_journal_that_cannot_open_says_so_and_returns_none() {
        let dir = std::env::temp_dir().join(format!("peerdesk-hostrec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("file");
        std::fs::write(&blocker, b"x").unwrap();
        let setup = RecordSetup {
            dir: blocker.join("records"),
            retention: crate::recorder::Retention::default(),
            program_version: None,
            commit: None,
        };
        let params = Params {
            session_id: None,
            caps: 0,
            codec: "h264",
            estimator: "gcc-v1",
            policy: "office",
            fps: 60,
            start_bps: 1,
            max_bps: 2,
            wall_start_us: 0,
        };
        assert!(HostJournal::open(&setup, &params, Time::ZERO, QuicStats::default()).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
