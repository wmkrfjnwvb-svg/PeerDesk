//! 非 WebRTC 构建的 QUIC 视频。桌面产品不编译这个模块。

#[path = "clock_log.rs"]
mod clock_log;
#[path = "stages.rs"]
mod stages;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use peerdesk_core::frame::Frame;
use peerdesk_core::proto::{Caps, Channel, Control};
use peerdesk_core::trace::Stage;
use tokio::sync::mpsc;

use super::{
    drain_file_tasks, tick_or_wake, visible_scale, Accepted, HostReport, InputSink, PictureIo,
    PictureSource, ScreenSource, Update, FRAME_DEADLINE_US, STATS_EVERY, STOPPED_BY_HOST,
};
use crate::stream::write_control;
use crate::{Link, NetError};
use peerdesk_core::adaptive::Profile;
use peerdesk_core::estimator::EstimatorKind;
use peerdesk_core::media::{encode_job, FrameJob, MediaSender, Outgoing, SenderConfig};
use peerdesk_core::reaction::{Busy, HostStamper};
use peerdesk_core::temporal::{Hint, ProofFormat, Source};
use peerdesk_core::time::Time;
use peerdesk_core::transport::Fec;
use peerdesk_core::video::{
    Codec, EncodeTiming, EncodedFrame, FrameHeader, TileEncoder, VideoEncoder,
};
use peerdesk_media::H264Encoder;
use tokio::time::MissedTickBehavior;

use crate::host_record::{
    encoded_info, end_reason, frame_record, wall_now_us, HostJournal, Params as RecordParams,
};

/// 码率下限。
const MIN_BPS: u64 = 100_000;

/// 把发送队列里现在可以发的视频分片（和探测包）发出去。节奏器是唯一出口：发送速率由网络控制器给
/// （老的估计器按 `PEERDESK_PACE` 开关）。每个发出的包记进发送历史，等到达报告对账。
fn send_paced(
    source: &PictureSource,
    link: &Link,
    pacer: &mut peerdesk_core::pacer::Pacer,
    pacing: bool,
    media: &mut MediaSender,
) -> Result<(), NetError> {
    let now = link.now();
    let batch = media.dispatch_ready(now, pacer, pacing);
    for o in batch.packets {
        if !source.current() {
            return Err(NetError::Closed(STOPPED_BY_HOST.to_owned()));
        }
        let seq = link.send_flags(Channel::Video, o.flags, &o.body)?;
        media.on_packet_dispatched(link.now(), seq, &o, Some(batch.rate_bps));
    }
    Ok(())
}

/// 网络控制器的定时任务间隔（WebRTC GoogCC 的 `kUpdateIntervalMs`）。
const CC_TICK: Duration = Duration::from_millis(25);

/// 一帧任务、画面、是否变化、采集时间（会话的单调时钟）、画面所属采集代号。
type EncodeJob = (FrameJob, Frame, bool, Time, u64);

/// 证明和编码结果始终随原任务一起交回，不能拿已经更新的采集画面补算。
struct EncodeDone {
    job: FrameJob,
    result:
        Result<(Option<EncodedFrame>, peerdesk_core::video::RefineStatus), peerdesk_core::Error>,
    took: u64,
    convert: u64,
    timing: EncodeTiming,
    changed: bool,
    captured_at: Time,
    hint: Option<Hint>,
}

impl EncodeDone {
    fn finish_logged(
        self,
        media: &mut MediaSender,
        now: Time,
        journal: Option<&HostJournal>,
        clock: &mut Option<clock_log::ClockLog>,
    ) -> Result<Vec<Outgoing>, peerdesk_core::Error> {
        let Some(log) = clock else {
            return self.finish(media, now, journal);
        };
        let completion = clock_log::Completion::new(now, &self);
        let result = self.finish(media, now, journal);
        log.finish(completion, &result);
        result
    }

    /// 正常交付和自然结束的尾帧必须按同一证明和分片规则发送。
    fn finish(
        self,
        media: &mut MediaSender,
        now: Time,
        journal: Option<&HostJournal>,
    ) -> Result<Vec<Outgoing>, peerdesk_core::Error> {
        media.set_encode_time(self.timing.busy_us(self.took), self.timing.hardware);
        if self.timing.dropped {
            media.encoder_dropped(now);
        }
        if let Some(j) = journal {
            j.frame(
                now,
                frame_record(
                    &self.job,
                    self.took,
                    &self.timing,
                    encoded_info(&self.result),
                    self.changed,
                    now.since(self.captured_at),
                ),
            );
        }
        let (encoded, refine) = self.result?;
        let measured = if self.changed && self.timing.hardware && !self.timing.dropped {
            self.timing.qp
        } else {
            None
        };
        media.finish_observed(now, &self.job, encoded, refine, self.hint, measured)
    }
}

/// 只在本次会话的编码线程上保留上一幅源图，避免像素核对阻塞反馈和输入。
struct RgbProof {
    format: ProofFormat,
    history: Option<((u16, u16), Source)>,
}

impl RgbProof {
    fn new(format: ProofFormat) -> Self {
        Self {
            format,
            history: None,
        }
    }

    fn hint(
        &mut self,
        job: &FrameJob,
        frame: &Frame,
        timing: &EncodeTiming,
        encoded: Option<&EncodedFrame>,
    ) -> Option<Hint> {
        // 硬件出队可能是前次任务，不能用码流读出的片 QP 替当前源图背书。
        let Frame::Rgb(rgb) = frame else {
            self.history = None;
            return None;
        };
        if timing.hardware || timing.dropped {
            self.history = None;
            return None;
        }
        // 软件静止等待没有发布新帧，下一次仍可与上次实际发布的画面比较。
        let encoded = encoded?;
        let previous = self.history.take();
        let size = peerdesk_core::scale::encode_size(frame.size(), job.scale_permille, job.view);
        let header = FrameHeader {
            codec: Codec::H264,
            key: encoded.key,
            width: size.0,
            height: size.1,
        };
        if timing.qp != encoded.qp
            || (timing.width, timing.height) != size
            || !FrameHeader::parse(&encoded.payload)
                .is_ok_and(|(h, data)| h == header && !data.is_empty())
        {
            return None;
        }
        let mut source = previous
            .filter(|(last, _)| *last == size)
            .map_or_else(|| Source::with_format(self.format), |(_, source)| source);
        let hint = source.for_frame(job.frame_id, rgb, Some(encoded))?;
        self.history = Some((size, source));
        Some(hint)
    }
}

/// 启动编码线程。编码要好几毫秒到几十毫秒，放在会话循环里会让输入和反馈排队等它。
/// 任务通道关闭（会话结束）时线程退出。
fn spawn_encoder(
    mut encoder: Box<dyn VideoEncoder>,
    backend: Arc<Mutex<String>>,
    format: Option<ProofFormat>,
) -> (
    std::sync::mpsc::Sender<EncodeJob>,
    mpsc::UnboundedReceiver<EncodeDone>,
) {
    let (jobs, job_rx) = std::sync::mpsc::channel::<EncodeJob>();
    let (done_tx, done_rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut proof = None;
        let mut last_generation = None;
        while let Ok((job, frame, changed, captured_at, generation)) = job_rx.recv() {
            if last_generation.replace(generation) != Some(generation) {
                proof = format.map(RgbProof::new);
            }
            let started = std::time::Instant::now();
            let result = encode_job(encoder.as_mut(), &job, &frame, changed);
            let timing = encoder.timing();
            let hint = proof.as_mut().and_then(|history| {
                let (encoded, _) = result.as_ref().ok()?;
                history.hint(&job, &frame, &timing, encoded.as_ref())
            });
            let took = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            // 编码器可能中途从硬件换成软件：每帧记下现在用的是哪个
            let name = encoder.backend();
            if let Ok(mut b) = backend.lock() {
                if *b != name {
                    *b = name;
                }
            }
            let convert = encoder.convert_micros();
            if done_tx
                .send(EncodeDone {
                    job,
                    result,
                    took,
                    convert,
                    timing,
                    changed,
                    captured_at,
                    hint,
                })
                .is_err()
            {
                break;
            }
        }
    });
    (jobs, done_rx)
}

#[allow(clippy::too_many_lines)]
pub(super) async fn serve(
    accepted: Accepted,
    source: Box<dyn ScreenSource>,
    sink: Box<dyn InputSink>,
) -> Result<HostReport, NetError> {
    let Accepted {
        link,
        opts,
        mut session,
        mut ctrl_send,
        mut ctrl_rx,
        suite,
        caps,
        mut tracer,
        trace,
        purpose: _,
    } = accepted;
    let mut source = PictureSource::new(source);
    // 测量用的逐帧时间日志（PEERDESK_FRAME_LOG，默认关）
    let mut frame_log = crate::framelog::FrameLog::from_env();

    let mut ticker = tokio::time::interval(Duration::from_micros(1_000_000 / u64::from(opts.fps)));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // 画面一变就取、就编，不等节拍（节拍平均多等半个间隔，60 Hz 时约 8 ms、最多 16.7 ms：
    // 2026-11-29 Windows 被控实测，“注入→画面变了”里就含着这一段）。节拍还在：补清晰、检查超时照旧按它走。
    let frame_wake = Arc::new(tokio::sync::Notify::new());
    {
        let wake = Arc::clone(&frame_wake);
        source
            .inner
            .on_new_frame(Arc::new(move || wake.notify_one()));
    }
    let mut io = PictureIo::new(sink);
    let rtt_us = u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX);
    // 两端都支持 H.264 就用它，否则用块编码。
    let encoder: Box<dyn VideoEncoder> = if caps.common(Caps::H264) == Caps::H264 {
        Box::new(H264Encoder::with_max_bps(opts.fps, opts.max_bps).with_policy(&opts.policy))
    } else {
        Box::new(TileEncoder::new())
    };
    let codec = encoder.codec();
    let backend = Arc::new(Mutex::new(String::new()));
    let (jobs, encoded_rx) = spawn_encoder(encoder, Arc::clone(&backend), caps.h264_proof());
    // 详情面板：对方支持时每秒发一次本机状态；本机到路由器的往返在后台测
    let send_stats = caps.has(Caps::HOST_STATS);
    let router_ms = Arc::new(std::sync::atomic::AtomicU32::new(u32::MAX));
    let router_task =
        send_stats.then(|| tokio::spawn(crate::gateway::watch_router(Arc::clone(&router_ms))));
    let mut screen_size = (0u16, 0u16);
    let mut media = MediaSender::detached(
        SenderConfig {
            fps: opts.fps,
            start_bps: opts.start_bps,
            min_bps: MIN_BPS,
            max_bps: opts.max_bps,
            profile: Profile::select(rtt_us, false, false),
            deadline_us: FRAME_DEADLINE_US,
            max_payload: link.max_payload(),
            estimator: EstimatorKind::PRODUCT,
            policy: opts.policy,
        },
        codec,
    );
    let motion = media.enable_office_motion();
    crate::note!(
        info, target: "peerdesk::stats",
        "内容策略：{} codec={codec:?} capture_hz={} motion_target={} max_bps={} office_preview={motion}",
        opts.policy.name, opts.fps, if motion { 30 } else { opts.fps }, opts.max_bps
    );
    media.set_reports(true);
    let stage_on = caps.has(Caps::STAGE_TIMING);
    if stage_on {
        media.enable_stage_timing();
    }
    let mut peer_stage = peerdesk_core::stage_feedback::Latest::default();
    // 画面静止时定期探测链路，会话开始先探测再出第一幅画面（对端能测填充包的包串速率时）
    media.set_idle_probe(caps.has(Caps::PROBE_TRAIN));
    // 环境变量 PEERDESK_START_PROBE=0 关掉起步探测（真实程序平台做对照用，见 scripts/trace-lab.py）
    let start_probe = std::env::var("PEERDESK_START_PROBE").map_or(true, |v| v != "0");
    media.set_start_probe(start_probe && caps.has(Caps::PROBE_TRAIN));
    // 对端的反馈里探测结果带组号：打开运行中探测（应用受限时降过码率之后核实、码率偏低时往上探）
    media.set_probe_ids(caps.has(Caps::PROBE_TRAIN) && caps.has(Caps::PROBE_ID));
    // 双方都支持 RS 纠错时用它（老版本只认异或）
    media.set_fec(if caps.has(Caps::FEC_RS) {
        Fec::Rs
    } else {
        Fec::Xor
    });
    let mut encoded_rx = encoded_rx;
    // 判断画面变没变：来源会报告变化计数时用它；否则和上一幅比较。
    let mut last_seq: Option<u64> = None;
    let mut last_screen: Option<Frame> = None;
    // 告诉采集端的编码尺寸（变了才再告诉）
    let mut target_size: Option<(u16, u16)> = None;
    // 编码线程正在编一帧时不再派新的；这期间画面变了先记下，编完再编最新的那一幅（不排队）。
    let mut encoding = false;
    let mut pending_change = false;
    let mut stages = stages::Stages::default();
    // 操作到画面（见 peerdesk_core::reaction）：帧包含到第几个输入、本端各段的时间。本端的统计行总是有；
    // 戳只在对方也支持时发。`encoding_changed` 是正在编的那一帧画面变没变（没变的是补清晰等）。
    let send_stamps = caps.has(Caps::INPUT_STAMP);
    let mut stamper = HostStamper::new();
    let mut encoding_changed = false;

    // 每秒一行统计写进日志，用户发日志就能看到真实效果。
    let mut stats_tick = tokio::time::interval(STATS_EVERY);
    // 发送节奏（实验，默认关闭：关闭时队列每次一下发空，和原来一样）。见 peerdesk_core::pacer。
    let pacing = opts.pacing;
    let mut pacer = peerdesk_core::pacer::Pacer::new(link.now());
    let mut pace_tick = tokio::time::interval(Duration::from_millis(2));
    let mut cc_tick = tokio::time::interval(CC_TICK);
    cc_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    pace_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    stats_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_stats = media.stats();
    let mut last_encode_us = 0u64;
    let mut encode_window = crate::diag::EncodeWindow::default();
    let mut last_budget = 0usize;
    let mut picture_scale = None;
    let mut last_quic = link.quic_stats();
    // 这一秒里编码和准备画面的总耗时、帧数（统计行用平均值，单帧的值跳得厉害）
    let mut window = (0u64, 0u64, 0u64);
    // 会话记录：握手完成、循环开始时打开（见 crate::host_record）。本端自己出的错记在 `failed` 里，决定结束原因。
    let mut journal = opts.record.as_ref().and_then(|setup| {
        let params = RecordParams {
            session_id: link.session_id().ok(),
            caps: caps.0,
            codec: if codec == Codec::H264 { "h264" } else { "tile" },
            estimator: media.estimator(),
            policy: opts.policy.name,
            fps: opts.fps,
            start_bps: opts.start_bps,
            max_bps: opts.max_bps,
            wall_start_us: wall_now_us(),
        };
        HostJournal::open(setup, &params, link.now(), last_quic)
    });
    let mut failed = false;

    let mut clock = clock_log::ClockLog::from_env(motion);
    let mut media_peer = link.remote_addr();
    let mut check_route = |media: &mut MediaSender,
                           pacer: &mut peerdesk_core::pacer::Pacer,
                           clock: &mut Option<clock_log::ClockLog>| {
        if motion {
            let peer = link.remote_addr();
            if peer != media_peer {
                media_peer = peer;
                media.change_route(link.now(), pacer);
                if let Some(log) = clock {
                    log.change_route();
                }
            }
        }
    };
    let end = loop {
        check_route(&mut media, &mut pacer, &mut clock);
        io.video_share.set(encoding || !pacer.is_empty());
        let scheduled = if pending_change && !encoding {
            let now = link.now();
            media
                .pending_wake(now, &pacer, pacing)
                .map(|t| Duration::from_micros(t.since(now)))
        } else {
            None
        };
        tokio::select! {
            // 按顺序检查：先处理收到的数据报（输入、反馈）和控制消息，最后才采集、编码下一帧。
            // 编码可能要好几毫秒；不这样排，编码期间到达的输入要排在后面。
            biased;
            event = io.next(&link, &opts, caps, &mut ctrl_rx) => match event {
                Ok(Update::Input(seq)) => stamper.injected(link.now(), seq),
                Ok(Update::Feedback(flags, payload)) => {
                    check_route(&mut media, &mut pacer, &mut clock);
                    match media.on_control_feedback(link.now(), flags, &payload, &mut peer_stage) {
                        Ok(result) => {
                            if result.stage == peerdesk_core::media::StageDisposition::Rejected {
                                io.bad_datagrams = io.bad_datagrams.saturating_add(1);
                            }
                            if result.stage == peerdesk_core::media::StageDisposition::Accepted {
                                if let Some(sample) = peer_stage.get() {
                                    stages.received(sample);
                                }
                            }
                            let network = result.effect.network().is_some();
                            if network {
                                if let Some(j) = &journal {
                                    j.feedback(link.now(), &media);
                                    j.measures(&mut media);
                                }
                            }
                            result.effect.apply(&mut media, &mut pacer);
                            if network {
                                if let Err(e) = send_paced(&source, &link, &mut pacer, pacing, &mut media) {
                                    break e.to_string();
                                }
                            }
                        }
                        Err(_) => io.bad_datagrams = io.bad_datagrams.saturating_add(1),
                    }
                },
                Ok(Update::Ping(nonce)) => {
                    if let Err(e) = write_control(&mut ctrl_send, &Control::Pong { nonce }).await {
                        break e.to_string();
                    }
                }
                Ok(Update::Continue) => {}
                Err(end) => break end,
            },
            // 编码线程交回一帧：切片发出。
            done = encoded_rx.recv() => {
                encoding = false;
                // 编的这段时间里画面又变了：马上去编最新的那一幅，不等下一个节拍
                if pending_change {
                    frame_wake.notify_one();
                }
                if !source.current() {
                    break STOPPED_BY_HOST.to_owned();
                }
                let Some(done) = done else {
                    failed = true;
                    break "编码线程结束".to_owned();
                };
                last_encode_us = done.took;
                window = (window.0.saturating_add(done.took), window.1.saturating_add(done.convert), window.2 + 1);
                encode_window.add(done.took, &done.timing, encoded_info(&done.result).map(|info| info.0));
                last_budget = done.job.budget;
                let frame_id = done.job.frame_id;
                let scale = done.job.scale_permille;
                let view = done.job.view;
                media.set_max_payload(link.max_payload());
                let returned = link.now();
                let changed = done.changed;
                let encode_us = done.timing.encode_us;
                let out = match done.finish_logged(&mut media, returned, journal.as_ref(), &mut clock) {
                    Ok(out) => out,
                    Err(e) => {
                        failed = true;
                        break e.to_string();
                    }
                };
                let kind = if out.is_empty() { 'n' } else if changed { 'c' } else { 'r' };
                stages.finish(frame_id, kind, returned, last_encode_us, encode_us, link.now());
                if frame_log.enabled() {
                    let bytes = out.iter().map(|o| o.body.len()).sum::<usize>();
                    frame_log.compressed(frame_id, crate::framelog::unix_us(), u64::try_from(bytes).unwrap_or(u64::MAX));
                }
                // 这一帧第一次带上新输入（或者是它后面重复的几帧）：戳先于画面的分片发出
                if let Some(stamp) = stamper.encoded(link.now(), frame_id).filter(|_| send_stamps) {
                    let _ = link.send(Channel::Control, &stamp.encode());
                }
                if out.is_empty() {
                    continue;
                }
                if opts.on_picture.is_some() {
                    // 小窗口本来就看不到的像素不作为低清凭据。
                    let visible = peerdesk_core::scale::fit(screen_size, view);
                    let actual = peerdesk_core::scale::encode_size(screen_size, scale, view);
                    picture_scale = Some(visible_scale(visible, actual));
                }
                pacer.push(out);
                if let Err(e) = send_paced(&source, &link, &mut pacer, pacing, &mut media) { break e.to_string(); }
                tracer.record(link.now(), trace, Stage::FrameSent, u64::from(media.stats().frames));
            }
            _ = cc_tick.tick() => {
                // 网络控制器的定时任务：应用受限的预算、定期探测；要探测时交给节奏器发
                media.on_tick(link.now());
                if let Some(j) = &journal {
                    j.measures(&mut media);
                }
                for cluster in media.take_probes_for(&pacer) {
                    pacer.push_probe(cluster);
                }
                if let Err(e) = send_paced(&source, &link, &mut pacer, pacing, &mut media) { break e.to_string(); }
            }
            _ = pace_tick.tick(), if !pacer.is_empty() => {
                if let Err(e) = send_paced(&source, &link, &mut pacer, pacing, &mut media) { break e.to_string(); }
            }
            _ = stats_tick.tick() => {
                stages.flush();
                let now = media.stats();
                // 这一秒的平均编码耗时；这一秒没编码（画面静止）时沿用上一帧的
                let (encode_us, convert_us) = match window {
                    (sum, conv, n) if n > 0 => (sum / n, conv / n),
                    _ => (last_encode_us, 0),
                };
                window = (0, 0, 0);
                crate::note!(info, target: "peerdesk::stats",
                    "发送 帧 {} 关键帧 {} 画面 {} kbps 线上 {} kbps 目标 {} kbps 帧率上限 {} 编码 {} ms（其中准备画面 {} ms） 在途 {} KB 丢失 {} 重传 {} RTT {} ms 估计器 {} 纠错 {}‰ 画像 {}",
                    now.frames.saturating_sub(last_stats.frames),
                    now.keyframes.saturating_sub(last_stats.keyframes),
                    now.video_bytes.saturating_sub(last_stats.video_bytes) * 8 / 1000,
                    now.wire_bytes.saturating_sub(last_stats.wire_bytes) * 8 / 1000,
                    media.rate_bps() / 1000,
                    media.fps(),
                    encode_us / 1000,
                    convert_us / 1000,
                    media.in_flight() / 1024,
                    now.lost.saturating_sub(last_stats.lost),
                    now.retransmitted.saturating_sub(last_stats.retransmitted),
                    link.rtt().as_millis(),
                    media.estimator(),
                    media.fec_permille(),
                    media.profile_name(),
                );
                {
                    let (local, remote, queue, interval, spare) = media.office_capacity().summary(link.now());
                    let interval = motion.then_some(interval);
                    let spare = motion && spare;
                    crate::note!(info, target: "peerdesk::stats",
                      "office_capacity codec={codec:?} capture_hz={} task_us={local:?} decode_us={remote:?} decode_queue_us={queue:?} motion_interval_us={interval:?} spare={spare} fps_limit={}",
                      opts.fps, media.fps());
                }
                // 各模块这一秒的细节（见 crate::diag）：采集、编码、发送端、码率估计、QUIC，加上各模块的决定
                if let Some(line) = source.inner.stats_line() {
                    crate::note!(info, target: "peerdesk::stats", "{line}");
                }
                if let Some(line) = encode_window.take_line() {
                    crate::note!(info, target: "peerdesk::stats", "{line}");
                }
                if let Some(line) = stamper.take_line() {
                    crate::note!(info, target: "peerdesk::stats", "{line}");
                }
                crate::note!(info, target: "peerdesk::stats",
                    "发送端 每帧预算 {} KB，在途 {} KB，排队待发 {} KB；收到重传请求 {} 片，重传 {} 片，\
                     没重传（刚重传过、可能还在路上）{} 片，没重传（这轮额度用完）{} 片；判定丢帧 {}",
                    last_budget / 1024,
                    media.in_flight() / 1024,
                    pacer.queued_bytes() / 1024,
                    now.nack_requests.saturating_sub(last_stats.nack_requests),
                    now.retransmitted.saturating_sub(last_stats.retransmitted),
                    now.resend_skipped.saturating_sub(last_stats.resend_skipped),
                    now.resend_capped.saturating_sub(last_stats.resend_capped),
                    now.lost.saturating_sub(last_stats.lost),
                );
                if let Some(line) = media.controller_line() {
                    crate::note!(info, target: "peerdesk::stats", "{line}");
                } else if let Some(o) = media.last_observation() {
                    crate::note!(info, target: "peerdesk::stats",
                        "码率估计 最近反馈：排队 {} ms，延迟趋势 {} ms，丢包 {}‰，送达 {} kbps，包串测速 {} kbps",
                        o.feedback.queue_delay_us / 1000,
                        crate::diag::signed_tenths(o.ext.trend_tenth_ms),
                        o.feedback.loss_permille,
                        u64::from(o.feedback.recv_bytes_per_s) * 8 / 1000,
                        u64::from(o.ext.train_bytes_per_s) * 8 / 1000,
                    );
                }
                let quic = link.quic_stats();
                crate::note!(info, target: "peerdesk::stats", "{}", crate::diag::quic_line(&last_quic, &quic));
                last_quic = quic;
                if let Some(j) = journal.as_mut() {
                    j.second(link.now(), now, quic, io.input_events.saturating_add(io.input_denied));
                }
                let events = media.take_timed_events();
                if let Some(j) = &journal {
                    j.decisions(&events);
                }
                for (_, event) in events {
                    crate::note!(info, target: "peerdesk::stats", "决定 {event}");
                }
                if let (Some(hook), Some(scale)) = (&opts.on_picture, picture_scale) {
                    (hook.0)(scale,
                        now.frames.saturating_sub(last_stats.frames),
                        u32::try_from(link.rtt().as_millis()).unwrap_or(u32::MAX),
                        u32::try_from(media.rate_bps() / 1_000).unwrap_or(u32::MAX));
                }
                if send_stats {
                    let stats = peerdesk_core::stats::HostStats {
                        encoder: backend.lock().map(|b| b.clone()).unwrap_or_default(),
                        width: screen_size.0,
                        height: screen_size.1,
                        fps: u16::try_from(now.frames.saturating_sub(last_stats.frames)).unwrap_or(u16::MAX),
                        fps_cap: u16::try_from(media.fps()).unwrap_or(u16::MAX),
                        encode_ms: u16::try_from(encode_us / 1000).unwrap_or(u16::MAX),
                        target_kbps: u32::try_from(media.rate_bps() / 1000).unwrap_or(u32::MAX),
                        sent_kbps: u32::try_from(now.video_bytes.saturating_sub(last_stats.video_bytes) * 8 / 1000).unwrap_or(u32::MAX),
                        fec_permille: media.fec_permille(),
                        profile: media.profile_name().to_owned(),
                        router_ms: u16::try_from(router_ms.load(std::sync::atomic::Ordering::Relaxed)).unwrap_or(peerdesk_core::stats::UNKNOWN),
                    };
                    if let Ok(bytes) = stats.encode() {
                        let _ = link.send(Channel::Control, &bytes);
                    }
                }
                last_stats = now;
            }
            () = tick_or_wake(&mut ticker, &frame_wake, scheduled) => {
                let reading = link.now();
                let (frame, seq) = match source.frame() {
                    Ok(frame) => frame,
                    Err(reason) => break reason.to_owned(),
                };
                let Some(frame) = frame else {
                    // 来源自然结束时发完最后一帧。等待编码期间撤权则连尾帧也不能发。
                    let last = if encoding { encoded_rx.recv().await } else { None };
                    if let Some(done) = last {
                        if !source.current() {
                            break STOPPED_BY_HOST.to_owned();
                        }
                        media.set_max_payload(link.max_payload());
                        let returned = link.now();
                        let out = done.finish_logged(&mut media, returned, journal.as_ref(), &mut clock).unwrap_or_default();
                        for o in out {
                            if !source.current() {
                                break;
                            }
                            drop(link.send_flags(Channel::Video, o.flags, &o.body));
                        }
                    }
                    break "画面来源结束".to_owned();
                };
                let generation = source.inner.capture_generation();
                screen_size = frame.size();
                let captured = crate::framelog::unix_us();
                let captured_at = link.now();
                let changed = match seq {
                    Some(seq) => last_seq.replace(seq) != Some(seq),
                    None => {
                        let changed = !last_screen.as_ref().is_some_and(|l| l.same_content(&frame));
                        if changed {
                            last_screen = Some(frame.clone());
                        }
                        changed
                    }
                };
                pending_change |= changed;
                if changed {
                    media.screen_changed(link.now());
                    frame_log.changed(captured);
                    stamper.changed(captured_at, Busy::of(encoding, encoding_changed));
                }
                // 每一轮都检查迟迟没有确认的帧（不能只在编帧时查：关键帧没确认时根本不编帧）
                let checked = link.now();
                media.expire_unacked(checked);
                if let Some(log) = &mut clock {
                    log.source(generation);
                }
                // 控制端窗口大小（变了的话画面不动也要按新尺寸编一帧）
                let packed = io.view.load(std::sync::atomic::Ordering::Relaxed);
                media.set_view(Some((
                    u16::try_from(packed >> 16).unwrap_or(0),
                    u16::try_from(packed & 0xffff).unwrap_or(0),
                )));
                // 编码尺寸告诉采集端：能在显卡上缩放的来源之后就按它采（变了才告诉）
                let native = source.inner.native_size();
                if target_size.is_none() {
                    media.align_first_capture(&frame, native);
                }
                let target = peerdesk_core::scale::even_size(
                    media.encode_size(native.unwrap_or(screen_size)),
                );
                if target_size.replace(target) != Some(target) {
                    source.inner.set_target_size(target);
                }
                // 在途数据超过上限：这一帧不编，变化攒着，等确认之后编最新的画面。
                // （被在途上限、节奏器拦下时 request_frame 记一次“网络受限”，码率控制据此判断发送端是不是应用受限）
                let allocation = media.send_budget(&pacer);
                let pacer_busy = media.pacer_busy(allocation, pacing);
                use peerdesk_core::media::admission::Decision;
                if encoding {
                    if let Some(log) = &mut clock {
                        let demand = media.frame_demand(pending_change);
                        let slot = media.timeline_busy(checked, demand, changed, pacer_busy);
                        log.observe(checked, changed.then_some(captured_at), demand, slot, media.timeline_limits(checked), None);
                    }
                    if pending_change { stages.blocked(captured_at, Decision::Encoding); }
                    continue;
                }
                let demand = media.frame_demand(pending_change);
                let now = link.now();
                let limits = clock.as_ref().map(|_| media.timeline_limits(now));
                let opportunity = media.request_capture(now, demand, changed, false, pacer_busy);
                let decision = opportunity.decision();
                let mut observe = |enqueue| {
                    if let (Some(log), Some(limits)) = (&mut clock, limits) {
                        log.observe(now, changed.then_some(captured_at), demand, opportunity, limits, enqueue);
                    }
                };
                if decision != Decision::Start {
                    observe(None);
                }
                if pending_change && decision != Decision::Start {
                    stages.blocked(captured_at, decision);
                }
                match decision {
                    Decision::Start => {}
                    Decision::Network(_) => {
                        stamper.gated();
                        continue;
                    }
                    Decision::Cadence | Decision::Encoding | Decision::Unchanged => continue,
                }
                let rtt = u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX);
                let job = media.start_frame(allocation.at(link.now()), rtt);
                frame_log.encoded(job.frame_id, captured);
                stamper.dispatched(link.now(), job.frame_id);
                encoding_changed = std::mem::take(&mut pending_change);
                stages.start(reading, captured_at, link.now(), allocation.committed());
                let job_started = job.started;
                let before = limits.map(|_| link.now());
                if jobs.send((job, frame, encoding_changed, captured_at, generation)).is_err() {
                    observe(None);
                    failed = true;
                    break "编码线程结束".to_owned();
                }
                observe(before.map(|before| clock_log::Enqueue {
                    after: link.now(),
                    before,
                    job_started,
                }));
                encoding = true;
            }
        }
    };

    // 先关闭编码线程的任务通道，避免在等待文件排空期间持有旧画面。
    drop(jobs);
    drop(encoded_rx);
    let clock_writer = clock.map(clock_log::ClockLog::close);
    drop(last_screen);
    // 后面的文件排空、关流可能耗时，不能把它们计入媒体循环的观测年龄。
    let last_decode = media.last_decode(link.now());
    stages.flush();
    // 对端是因为退出程序而关闭的连接：说清楚，界面显示“对方退出了”，而不是网络错误
    let end = if link.peer_quit() {
        crate::node::END_PEER_QUIT.to_owned()
    } else {
        end
    };
    // 会话记录收尾：最后不足一秒的汇总和结束记录；不等记录线程写完（它自己收尾、改名、清理）。
    if let Some(j) = journal.take() {
        // 最后不足一秒的测量和决定
        j.measures(&mut media);
        j.decisions(&media.take_timed_events());
        let reason = end_reason(failed, link.peer_quit(), link.lost_reason().is_some());
        drop(j.finish(
            link.now(),
            media.stats(),
            link.quic_stats(),
            io.input_events.saturating_add(io.input_denied),
            reason,
        ));
    }
    // 正常退出也要在等待网络收尾之前放开键鼠。
    drop(io.input);
    frame_log.flush();
    let bye = session.close(link.now(), &mut tracer);
    let _ = write_control(&mut ctrl_send, &bye).await;
    let _ = ctrl_send.finish();

    let _ = io.stop_clip.send(true);
    // 停采集可能要等待线程退出，先放开按键、通知对端和剪贴板。
    drop(source);
    if let Some(t) = &router_task {
        t.abort();
    }
    let files = drain_file_tasks(io.file_tasks).await;
    link.close("bye");
    if let Some(writer) = clock_writer {
        match tokio::time::timeout(Duration::from_secs(2), writer).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(e))) => log::warn!("PEERDESK_CLOCK_LOG: write failed: {e}"),
            Ok(Err(_)) => log::warn!("PEERDESK_CLOCK_LOG: writer exited without status"),
            Err(_) => log::warn!("PEERDESK_CLOCK_LOG: writer shutdown timed out"),
        }
    }
    Ok(HostReport {
        peer_stage: peer_stage.get(),
        last_decode,
        peer: *link.peer_fingerprint(),
        suite: Some(suite),
        frames_sent: media.stats().frames,
        video_bytes: media.stats().video_bytes,
        frames_repaired: media.stats().lost,
        final_rate_bps: media.rate_bps(),
        profile: media.profile().name,
        input_events: io.input_events,
        input_denied: io.input_denied,
        bad_datagrams: io.bad_datagrams,
        files,
        end,
        trace: tracer.dump(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn software_encoder() -> Box<dyn VideoEncoder> {
        Box::new(H264Encoder::new(30).with_hardware(|_, _, _, _| Err("只用软件".into())))
    }

    #[test]
    fn h264_worker_proves_only_negotiated_software_rgb() {
        use peerdesk_core::screen::Screen;

        for caps in [Caps::H264, Caps::H264.with(Caps::H264_SAME_SOURCE)] {
            let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
            let (jobs, mut done) = spawn_encoder(
                software_encoder(),
                Arc::new(Mutex::new(String::new())),
                caps.h264_proof(),
            );
            let frame = Frame::rgb(Screen::new(320, 192, 0x123456));
            let job = tx.start_frame(Time::ZERO, 1000);
            jobs.send((job, frame, true, Time::ZERO, 0)).unwrap();
            drop(jobs);
            let output = done.blocking_recv().unwrap();
            let packets = output.finish(&mut tx, Time::ZERO, None).unwrap();
            let mut rx =
                peerdesk_core::media::MediaReceiver::detached(Time::ZERO, FRAME_DEADLINE_US);
            if let Some(format) = caps.h264_proof() {
                rx.enable_rgb_format(format);
            }
            let mut received = Vec::new();
            for (seq, p) in (1..).zip(packets) {
                received.extend(
                    rx.on_datagram_deferred(Time::ZERO, Time::ZERO, seq, p.flags, &p.body)
                        .unwrap(),
                );
            }
            assert_eq!(received.len(), 1);
            assert_eq!(received[0].hint.is_some(), caps.has(Caps::H264_SAME_SOURCE));
        }
    }

    #[test]
    fn capture_restart_severs_proof_without_stopping_software_encoding() {
        use peerdesk_core::screen::Screen;

        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let format = ProofFormat::StationaryBand;
        let (jobs, mut done) = spawn_encoder(
            software_encoder(),
            Arc::new(Mutex::new(String::new())),
            Some(format),
        );
        let rgb = Arc::new(Screen::new(320, 192, 0x123456));
        for (id, generation) in [(1, 7), (2, 7), (3, 8)] {
            let mut job = tx.start_frame(Time::ZERO, 1000);
            job.frame_id = id;
            if id > 1 {
                job.lost.push(id - 1);
            }
            jobs.send((job, Frame::Rgb(rgb.clone()), true, Time::ZERO, generation))
                .unwrap();
            let output = done.blocking_recv().unwrap();
            let encoded = output.result.unwrap().0.unwrap();
            let fresh = Source::with_format(format)
                .for_frame(id, &rgb, Some(&encoded))
                .unwrap();
            if id == 2 {
                assert_ne!(output.hint.unwrap(), fresh);
            } else {
                assert_eq!(output.hint, Some(fresh));
            }
        }
    }

    #[test]
    fn h264_proof_does_not_bridge_a_resolution_change() {
        use peerdesk_core::screen::Screen;

        let rgb = Arc::new(Screen::new(320, 192, 0));
        let frame = Frame::Rgb(rgb.clone());
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let mut encoder = software_encoder();
        let mut history = RgbProof::new(ProofFormat::StationaryBand);
        for (id, scale) in [(1, 500), (2, 1000), (3, 500)] {
            let mut job = tx.start_frame(Time::ZERO, 1000);
            job.frame_id = id;
            job.scale_permille = scale;
            let (encoded, _) = encode_job(encoder.as_mut(), &job, &frame, true).unwrap();
            let encoded = encoded.as_ref().unwrap();
            let fresh = Source::with_format(ProofFormat::StationaryBand)
                .for_frame(id, &rgb, Some(encoded))
                .unwrap();
            assert_eq!(
                history.hint(&job, &frame, &encoder.timing(), Some(encoded)),
                Some(fresh)
            );
        }
    }

    #[test]
    fn h264_proof_restarts_after_invalid_evidence() {
        use peerdesk_core::frame::{Nv12, TestGpuFrame};
        use peerdesk_core::screen::Screen;

        let rgb = Frame::rgb(Screen::new(16, 16, 0));
        let gpu = Arc::new(TestGpuFrame::new(Nv12::new(16, 16, vec![0; 384]).unwrap()));
        let timing = EncodeTiming {
            width: 16,
            height: 16,
            qp: Some(25),
            ..EncodeTiming::default()
        };
        let encoded = EncodedFrame {
            key: true,
            qp: timing.qp,
            payload: FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 16,
                height: 16,
            }
            .frame(&[1]),
        };
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let mut job = tx.start_frame(Time::ZERO, 1000);
        job.scale_permille = 1000;
        for (frame, sample, output) in [
            (Frame::Gpu(gpu.clone()), timing, encoded.clone()),
            (
                rgb.clone(),
                EncodeTiming {
                    hardware: true,
                    ..timing
                },
                encoded.clone(),
            ),
            (
                rgb.clone(),
                EncodeTiming {
                    dropped: true,
                    ..timing
                },
                encoded.clone(),
            ),
            (
                rgb.clone(),
                EncodeTiming {
                    qp: Some(26),
                    ..timing
                },
                encoded.clone(),
            ),
            (
                rgb.clone(),
                timing,
                EncodedFrame {
                    qp: None,
                    ..encoded.clone()
                },
            ),
            (
                rgb.clone(),
                timing,
                EncodedFrame {
                    payload: vec![],
                    ..encoded.clone()
                },
            ),
            (Frame::rgb(Screen::new(32, 32, 0)), timing, encoded.clone()),
        ] {
            let mut history = RgbProof::new(ProofFormat::StationaryBand);
            job.frame_id = 1;
            let first = history.hint(&job, &rgb, &timing, Some(&encoded)).unwrap();
            job.frame_id = 2;
            assert_eq!(history.hint(&job, &rgb, &timing, None), None);
            let repeated = history.hint(&job, &rgb, &timing, Some(&encoded)).unwrap();
            assert_ne!(first, repeated);
            job.frame_id = 3;
            assert_eq!(history.hint(&job, &frame, &sample, Some(&output)), None);
            assert_eq!(
                history.hint(&job, &rgb, &timing, Some(&encoded)),
                Some(first)
            );
        }
        assert_eq!(gpu.reads(), 0);
    }
}
