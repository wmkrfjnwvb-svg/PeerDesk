//! 仅非 WebRTC 构建使用的 QUIC 视频与反馈。桌面不编译这个模块。
#[path = "stages.rs"]
mod stages;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use peerdesk_core::frame::Picture;
use peerdesk_core::input::InputEvent;
use peerdesk_core::media::reports::Schedule;
use peerdesk_core::media::{DecodeJob, DecodeWorker, MediaReceiver, DECODE_QUEUE_CAPACITY};
use peerdesk_core::proto::{Caps, Channel, Header};
use peerdesk_core::reaction::{FrameStamp, ReactionTracker, ReactionWindow, Shown};
use peerdesk_core::trace::{Stage, TraceId, Tracer};
use peerdesk_core::transport::Fec;
use peerdesk_core::video::{Codec, VideoDecoder};
use peerdesk_core::Time;
use tokio::sync::mpsc;

use super::{
    reaction_summary, LinkQuality, Output, StartupProbe, Submission, Totals, REACTION_LIMIT_US,
};
use crate::{Link, NetError};

/// 统计日志的一个窗口：上一次写日志时的累计值，以及这一秒里的帧数和最长间隔。
#[derive(Debug, Default)]
struct StatsWindow {
    stages: stages::Window,
    /// 这一秒最慢的一次解码（微秒）。
    decode_us: u64,
    /// 这一秒的操作到画面：新算法（帧上带输入序号）的各次和旧算法（操作后的下一幅画面）的各次。
    reaction: ReactionWindow,
    frames: u32,
    max_gap_us: u64,
    bytes: u64,
    expired: u64,
    recovered: u64,
    bad: u32,
    /// 这一秒的解码耗时（平均 / 最大）。
    decode: crate::diag::Stat,
    /// 这一秒交给界面显示的耗时（转成界面的图片格式等，平均 / 最大）。
    present: crate::diag::Stat,
    /// 上一秒末的累计值（算这一秒的增量）。
    assembled: u32,
    assembly_us: u64,
    nacks: u32,
    skipped: u32,
    duplicates: u64,
    stale: u64,
}

/// 只有普通反馈能装进阶段信封。补确认保留独立标志，不作为一次网络测量。
/// 返回阶段观测新增的线长，单发时包含自己的数据报头。
fn send_feedback<E>(
    now: Time,
    report: Option<peerdesk_core::media::reports::Report>,
    mut stage: Option<(&mut peerdesk_core::stage_feedback::Outbox, usize)>,
    mut send: impl FnMut(u8, &[u8]) -> Result<(), E>,
) -> Result<u64, E> {
    use peerdesk_core::proto::HEADER_LEN;
    use peerdesk_core::stage_feedback::CONTROL_FLAG;

    if let Some(report) = report {
        let flags = report.control_flags();
        if let (0, Some((outbox, limit))) = (flags, stage.as_mut()) {
            if let Some(bytes) = outbox
                .envelope(now, Some(report.body.clone()))
                .and_then(|e| e.encode(*limit))
            {
                send(CONTROL_FLAG, &bytes)?;
                let added = bytes.len() - report.body.len();
                outbox.submitted();
                return Ok(u64::try_from(added).unwrap_or(u64::MAX));
            }
        }
        // 装不下时也先发完整原反馈，不为阶段快照截短到达报告。
        send(flags, &report.body)?;
    }
    if let Some((outbox, limit)) = stage {
        if let Some(bytes) = outbox.envelope(now, None).and_then(|e| e.encode(limit)) {
            send(CONTROL_FLAG, &bytes)?;
            outbox.submitted();
            return Ok(u64::try_from(bytes.len() + HEADER_LEN).unwrap_or(u64::MAX));
        }
    }
    Ok(0)
}

/// 解码线程交回的结果：帧号、画面、解码耗时（微秒）、收到这一帧第一个分片的时间。
type Decoded = (
    u32,
    bool,
    Result<Option<Picture>, peerdesk_core::Error>,
    u64,
    Time,
    stages::Completion,
);

/// 入线程队列时冻结；不是first_seen到完成的混合延迟。
struct DecodeTask {
    job: DecodeJob,
    dispatch_us: u64,
    enqueued: std::time::Instant,
}

struct DecodeQueue {
    jobs: mpsc::Sender<DecodeTask>,
    recovering: bool,
    resume_at: Arc<AtomicU32>,
}

impl DecodeQueue {
    // 会话循环是唯一生产者，读取容量到入队期间可用槽只会增加。不能在此等解码，键鼠也走本循环。
    fn submit(&mut self, jobs: Vec<DecodeJob>, overflow: bool, clock: &Link) -> Result<(), ()> {
        for job in jobs {
            let resume = self.recovering && job.header.codec == Codec::H264 && job.header.key;
            let frame = job.frame_id;
            self.jobs
                .try_send(DecodeTask {
                    // 包括收齐后等待参考帧补齐的时间，不混入解码线程的排队耗时。
                    dispatch_us: clock.now().since(job.assembled_at),
                    job,
                    enqueued: std::time::Instant::now(),
                })
                .map_err(|_| ())?;
            if resume {
                // 直到独立帧确实入队才允许跳过旧链。普通补片、首屏切尺寸均不触发。
                self.resume_at.store(frame, Ordering::Relaxed);
                self.recovering = false;
            }
        }
        self.recovering |= overflow;
        Ok(())
    }
}

/// 启动解码线程。解码一帧要好几毫秒到几十毫秒，放在会话循环里会让本地的键鼠输入排队等它。
/// 任务通道关闭（会话结束）时线程退出。
fn spawn_decoder(
    decoder: Box<dyn VideoDecoder>,
    backend: Arc<Mutex<String>>,
    clock: Arc<Link>,
    mut probe: Option<StartupProbe>,
) -> (DecodeQueue, mpsc::UnboundedReceiver<Decoded>) {
    let (jobs, mut job_rx) = mpsc::channel::<DecodeTask>(DECODE_QUEUE_CAPACITY);
    let resume_at = Arc::new(AtomicU32::new(0));
    let queue = DecodeQueue {
        jobs,
        recovering: false,
        resume_at: Arc::clone(&resume_at),
    };
    let (done_tx, done_rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut worker = DecodeWorker::new(decoder);
        while let Some(task) = job_rx.blocking_recv() {
            if task.job.frame_id < resume_at.load(Ordering::Relaxed) {
                continue;
            }
            let dequeued = std::time::Instant::now();
            let queued = u64::try_from(dequeued.duration_since(task.enqueued).as_micros())
                .unwrap_or(u64::MAX);
            let job = task.job;
            let started = std::time::Instant::now();
            let result = worker.decode(&job);
            let took = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            let completed = clock.now();
            use peerdesk_core::stage_feedback::{DecodeResult, Identity, Record};
            let outcome = match &result {
                Ok(Some(_)) => DecodeResult::Picture,
                Ok(None) => DecodeResult::NoPicture,
                Err(_) => DecodeResult::Failed,
            };
            let snapshot = Record::receive_done(
                Identity {
                    frame: job.frame_id,
                    reference: job.ref_frame,
                    header: job.header,
                },
                outcome,
                Some(job.assembled_at.since(job.first_seen)),
                Some(queued),
                Some(took),
            );
            // 解码器可能中途从硬件换成软件：每帧记下现在用的是哪个
            let name = worker.backend();
            if let Ok(mut b) = backend.lock() {
                if *b != name {
                    *b = name;
                }
            }
            // 参数集可能在没有出图的任务里，仍然按解码顺序读取。
            if probe.as_mut().is_some_and(|check| check(&job)) && matches!(result, Ok(Some(_))) {
                probe = None;
            }
            if done_tx
                .send((
                    job.frame_id,
                    probe.is_none(),
                    result,
                    took,
                    job.first_seen,
                    stages::Completion {
                        stage: snapshot,
                        dispatch_us: task.dispatch_us,
                        completed,
                    },
                ))
                .is_err()
            {
                break;
            }
        }
    });
    (queue, done_rx)
}

pub(super) struct Receipt(Time, stages::Completion);

pub(super) struct Video {
    media: MediaReceiver,
    jobs: DecodeQueue,
    decoded: mpsc::UnboundedReceiver<Decoded>,
    schedule: Schedule,
    stage_on: bool,
    stage_outbox: peerdesk_core::stage_feedback::Outbox,
    stage_added_wire_bytes: u64,
    stamped: bool,
    waiting_input: Option<Time>,
    tracker: ReactionTracker,
    window: StatsWindow,
    last_shown: Time,
    backend: Arc<Mutex<String>>,
    fec: &'static str,
}

impl Video {
    #[allow(clippy::unnecessary_wraps)]
    pub fn open(
        link: &Arc<Link>,
        caps: Caps,
        deadline_us: u64,
        decoder: Box<dyn VideoDecoder>,
        probe: Option<StartupProbe>,
    ) -> Result<Self, NetError> {
        let backend = Arc::new(Mutex::new(decoder.backend()));
        let mut media = MediaReceiver::detached(link.now(), deadline_us);
        media.set_keyframe_grace(caps.has(Caps::H264));
        if let Some(format) = caps.h264_proof() {
            media.enable_rgb_format(format);
        }
        media.set_reports(caps.has(Caps::TRANSPORT_CC));
        // 不看 PROBE_TRAIN，Accept 第 24 位还承担被控端系统编码。
        media.set_probe_ids(caps.has(Caps::PROBE_ID));
        media.set_fec(if caps.has(Caps::FEC_RS) {
            Fec::Rs
        } else {
            Fec::Xor
        });
        let (jobs, decoded) = spawn_decoder(decoder, Arc::clone(&backend), Arc::clone(link), probe);
        Ok(Self {
            media,
            jobs,
            decoded,
            schedule: Schedule::new(link.now()),
            stage_on: caps.has(Caps::STAGE_TIMING),
            stage_outbox: peerdesk_core::stage_feedback::Outbox::default(),
            stage_added_wire_bytes: 0,
            stamped: caps.has(Caps::INPUT_STAMP),
            waiting_input: None,
            tracker: ReactionTracker::new(),
            window: StatsWindow::default(),
            last_shown: link.now(),
            backend,
            fec: if caps.has(Caps::FEC_RS) { "RS" } else { "XOR" },
        })
    }

    pub async fn recv(&mut self) -> Result<Output, NetError> {
        let (id, ready, result, decode_us, first, completion) = self
            .decoded
            .recv()
            .await
            .ok_or(NetError::Closed("解码线程结束".to_owned()))?;
        match &result {
            Ok(Some(_)) => self.media.decode_succeeded(),
            Ok(None) => {}
            Err(_) => self.media.decode_failed(),
        }
        if self.stage_on {
            self.stage_outbox
                .offer(completion.stage, completion.completed);
        }
        Ok(Output {
            id,
            ready,
            result,
            decode_us,
            first_packet: Some(first),
            receipt: Receipt(first, completion),
        })
    }

    pub fn submitted(&mut self, receipt: Receipt, event: Submission) {
        let window = &mut self.window;
        window.stages.add(
            receipt.1,
            event.submitted,
            event.delivered.then_some((event.ready, event.present_us)),
        );
        if !event.delivered {
            return;
        }
        window.decode_us = window.decode_us.max(event.decode_us);
        window.decode.add(event.decode_us);
        if !event.ready {
            return;
        }
        window.frames = window.frames.saturating_add(1);
        window.max_gap_us = window.max_gap_us.max(event.at.since(self.last_shown));
        self.last_shown = event.at;
        if let Some(at) = self.waiting_input.take() {
            let took = event.at.since(at);
            if took <= REACTION_LIMIT_US {
                window.reaction.add_next_frame(took);
            }
        }
        window.present.add(event.present_us);
        let shown = Shown {
            frame_id: event.id,
            first_packet: receipt.0,
            decoded: event.at,
            shown: event.submitted,
        };
        for r in self.tracker.shown(shown) {
            window.reaction.add(r);
        }
    }

    pub fn input(&mut self, now: Time, seq: u32, event: &InputEvent) {
        if matches!(
            event,
            InputEvent::Key { down: true, .. } | InputEvent::MouseButton { down: true, .. }
        ) && self.waiting_input.is_none()
        {
            self.waiting_input = Some(now);
        }
        if self.stamped && peerdesk_core::reaction::counts(event) {
            self.tracker.sent(now, seq);
        }
    }

    pub fn expects_stamp(&self, payload: &[u8]) -> bool {
        self.stamped && payload.first() == Some(&peerdesk_core::reaction::TAG)
    }

    pub fn stamp(&mut self, payload: &[u8]) -> bool {
        let Ok(stamp) = FrameStamp::decode(payload) else {
            return false;
        };
        for r in self.tracker.stamp(stamp) {
            self.window.reaction.add(r);
        }
        true
    }

    pub fn datagram(&mut self, link: &Link, header: &Header, payload: &[u8]) -> Result<bool, ()> {
        self.schedule.received();
        let Ok((jobs, overflow)) = self.media.on_datagram_deferred_bounded(
            link.now(),
            header.send_time,
            header.seq,
            header.flags,
            payload,
            self.jobs.jobs.capacity(),
        ) else {
            return Ok(false);
        };
        self.jobs.submit(jobs, overflow, link)?;
        Ok(true)
    }

    pub fn feedback(
        &mut self,
        now: Time,
        link: &Link,
        tracer: &mut Tracer,
        trace: TraceId,
    ) -> Result<(), NetError> {
        let check = self.schedule.poll(&mut self.media, now);
        for frame_id in check.expired {
            tracer.record(now, trace, Stage::FrameExpired, u64::from(frame_id));
        }
        let stage = if self.stage_on && self.stage_outbox.dirty() {
            Some((&mut self.stage_outbox, link.max_payload()))
        } else {
            None
        };
        let added = send_feedback(now, check.report, stage, |flags, body| {
            link.send_flags(Channel::Control, flags, body).map(drop)
        })?;
        self.stage_added_wire_bytes = self.stage_added_wire_bytes.saturating_add(added);
        Ok(())
    }

    pub fn snapshot(&mut self, now: Time, link: &Link, pending: usize) -> (LinkQuality, Vec<u64>) {
        let mut window = std::mem::take(&mut self.window);
        let stamped = self.stamped;
        let gap = window.max_gap_us.max(now.since(self.last_shown));
        let reassembly = self.media.reassembly();
        let stats = self.media.stats();
        window.reaction.add_unanswered(self.tracker.expire(now));
        let (reactions, reaction_label) = if stamped {
            (window.reaction.totals(), "操作到画面")
        } else {
            (
                window.reaction.next_frame(),
                "操作到画面（旧算法：操作后的下一幅画面，对方版本不带输入序号）",
            )
        };
        crate::note!(info, target: "peerdesk::stats",
            "接收 帧 {} 画面 {} kbps 最长间隔 {} ms 作废 {} 纠错恢复 {} 坏帧 {} RTT {} ms 输入未确认 {} {} {} 次 中位 {} ms 最大 {} ms",
            window.frames,
            stats.video_bytes.saturating_sub(window.bytes) * 8 / 1000,
            gap / 1000,
            reassembly.expired.saturating_sub(window.expired),
            reassembly.recovered.saturating_sub(window.recovered),
            stats.bad.saturating_sub(window.bad),
            link.rtt().as_millis(),
            pending,
            reaction_label,
            reactions.len(),
            reaction_summary(reactions).0,
            reaction_summary(reactions).1,
        );
        window.stages.log();
        // 新算法的分段，和旧算法的数放在一起对照
        if let Some(line) = window.reaction.line().filter(|_| stamped) {
            crate::note!(info, target: "peerdesk::stats", "{line}");
        }
        // 接收端各步骤（见 crate::diag）：收齐一帧用了多久、请求了多少重传、解码和显示各花多少
        let assembled = stats.assembled.saturating_sub(window.assembled);
        crate::note!(info, target: "peerdesk::stats",
            "接收端 收齐 {} 帧，收齐用时 平均 {} ms、最长 {} ms；发出重传请求 {} 片；重复分片 {}，过期分片 {}；\
             等关键帧跳过 {} 帧；解码 {} ms（{} 次）；交给界面显示 {} ms",
            assembled,
            crate::diag::tenth_ms(stats.assembly_us_sum.saturating_sub(window.assembly_us).checked_div(u64::from(assembled)).unwrap_or(0)),
            crate::diag::tenth_ms(self.media.take_assembly_max()),
            stats.nacks_sent.saturating_sub(window.nacks),
            reassembly.duplicates.saturating_sub(window.duplicates),
            reassembly.stale.saturating_sub(window.stale),
            stats.skipped.saturating_sub(window.skipped),
            window.decode.ms(),
            window.decode.count(),
            window.present.ms(),
        );
        let fb = self.media.last_feedback().unwrap_or_default();
        let quality = LinkQuality {
            rtt_ms: u32::try_from(link.rtt().as_millis()).unwrap_or(u32::MAX),
            loss_permille: fb.loss_permille,
            queue_ms: fb.queue_delay_us / 1000,
            fps: window.frames,
            reaction_ms: (!reactions.is_empty())
                .then(|| u32::try_from(reaction_summary(reactions).0).unwrap_or(u32::MAX)),
            reaction_next_frame_ms: (!window.reaction.next_frame().is_empty()).then(|| {
                u32::try_from(reaction_summary(window.reaction.next_frame()).0).unwrap_or(u32::MAX)
            }),
            recv_kbps: u32::try_from(stats.video_bytes.saturating_sub(window.bytes) * 8 / 1000)
                .unwrap_or(u32::MAX),
            video_bytes: stats.video_bytes,
            decode_ms: u32::try_from(window.decode_us / 1000).unwrap_or(u32::MAX),
            decoder: self.backend.lock().map(|n| n.clone()).unwrap_or_default(),
            fec: self.fec,
            ..LinkQuality::default()
        };
        self.window = StatsWindow {
            bytes: stats.video_bytes,
            expired: reassembly.expired,
            recovered: reassembly.recovered,
            bad: stats.bad,
            assembled: stats.assembled,
            assembly_us: stats.assembly_us_sum,
            nacks: stats.nacks_sent,
            skipped: stats.skipped,
            duplicates: reassembly.duplicates,
            stale: reassembly.stale,
            ..StatsWindow::default()
        };
        (quality, reactions.to_vec())
    }

    pub fn finish(self, _now: Time) -> Totals {
        let stats = self.media.reassembly();
        let totals = self.media.stats();
        self.window.stages.log();
        Totals {
            stage_added_wire_bytes: self.stage_added_wire_bytes,
            frames_delivered: u64::from(totals.decoded),
            frames_expired: stats.expired,
            video_bytes: totals.video_bytes,
            bad_frames: u64::from(totals.bad),
            recovered: stats.recovered,
            reactions: if self.stamped {
                self.window.reaction.totals().to_vec()
            } else {
                self.window.reaction.next_frame().to_vec()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn delivery_only_stays_separate_and_stage_pays_its_own_header() {
        use peerdesk_core::adaptive::Feedback;
        use peerdesk_core::media::reports::{Reason, Report, DELIVERY_ONLY};
        use peerdesk_core::proto::HEADER_LEN;
        use peerdesk_core::stage_feedback::{DecodeResult, Identity, Outbox, Record, CONTROL_FLAG};
        use peerdesk_core::video::{Codec, FrameHeader};
        use peerdesk_core::Time;

        let identity = Identity {
            frame: 2,
            reference: 1,
            header: FrameHeader {
                codec: Codec::H264,
                key: false,
                width: 640,
                height: 360,
            },
        };
        let record = Record::receive_done(identity, DecodeResult::Picture, None, None, Some(42));
        let now = Time(100);
        let mut stage = Outbox::default();
        stage.offer(record, now);
        let separate = stage.envelope(now, None).unwrap().encode(1200).unwrap();
        let body = peerdesk_core::media::encode_feedback_v2(
            &Feedback {
                floor: 2,
                delivered: 3,
                ..Feedback::default()
            },
            &[],
            None,
        );
        let report = |reason| {
            Some(Report {
                reason,
                body: body.clone(),
            })
        };
        let combined = stage
            .envelope(now, Some(body.clone()))
            .unwrap()
            .encode(1200)
            .unwrap();
        let split = |flags| vec![(flags, body.clone()), (CONTROL_FLAG, separate.clone())];
        for (reason, limit, expected) in [
            (Reason::Confirmation, 1200, split(DELIVERY_ONLY)),
            (Reason::Settled, separate.len(), split(0)),
            (Reason::Settled, 1200, vec![(CONTROL_FLAG, combined)]),
        ] {
            let mut outbox = Outbox::default();
            outbox.offer(record, now);
            let mut sent = Vec::new();
            let added =
                super::send_feedback(now, report(reason), Some((&mut outbox, limit)), |f, b| {
                    sent.push((f, b.to_vec()));
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert!(!outbox.dirty());
            assert_eq!(sent, expected);
            let wire: usize = sent.iter().map(|(_, b)| HEADER_LEN + b.len()).sum();
            assert_eq!(
                usize::try_from(added).unwrap(),
                wire - HEADER_LEN - body.len()
            );
        }
        let confirmation = || report(Reason::Confirmation);
        assert_eq!(
            super::send_feedback(now, confirmation(), None, |f, _| Err(f)),
            Err(DELIVERY_ONLY)
        );
        let failed = super::send_feedback(now, confirmation(), Some((&mut stage, 1200)), |f, _| {
            (f != CONTROL_FLAG).then_some(()).ok_or(f)
        });
        assert_eq!(failed, Err(CONTROL_FLAG));
        assert!(stage.dirty());
    }
}
