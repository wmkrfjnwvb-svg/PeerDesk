//! 原生画面会话。只有认证、画面权限和新协议均成立才进入这里。
//! WebRTC 独占视频流控、发包和恢复。这里仅投递桌面状态，处理业务和记录观测。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::proto::{Caps, Channel, Control};
use peerdesk_core::stage_feedback::receipt::LastDecode;
use peerdesk_core::stats::{HostStats, UNKNOWN};
use peerdesk_core::Time;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use super::{
    drain_file_tasks, tick_or_wake, visible_scale, Accepted, HostOptions, HostReport, InputSink,
    PictureIo, PictureSource, ScreenSource, Update, STATS_EVERY, STOPPED_BY_HOST,
};
use crate::framelog::{unix_us, FrameLog};
use crate::host_record::{end_reason, wall_now_us, HostJournal, Params};
use crate::stream::write_control;
use crate::NetError;

const PROFILE: &str = "webrtc";
const ESTIMATOR: &str = "googcc";

fn view_size(packed: u32) -> Option<(u16, u16)> {
    let [w0, w1, h0, h1] = packed.to_be_bytes();
    let (w, h) = (u16::from_be_bytes([w0, w1]), u16::from_be_bytes([h0, h1]));
    (w > 0 && h > 0).then_some((w, h))
}

#[derive(Default)]
struct Measurement {
    // 与 PDSR 的帧记录一致，只计原生引擎接受的编码输出。RTP 线路统计走原生事件。
    accepted_frames: u32,
    accepted_bytes: u64,
    last_source: Option<u64>,
    distinct: u32,
    work_us: u64,
    jobs: u64,
    bytes: u64,
    rate_bps: u64,
    fps_cap: u32,
    backend: String,
    size: Option<(u16, u16)>,
    visible: (u16, u16),
}

impl Measurement {
    fn collect(
        &mut self,
        host: &mut crate::rtc::Host,
        now: Time,
        journal: Option<&HostJournal>,
        frames: &mut FrameLog,
    ) {
        for record in host.desktop.take_records() {
            let mut frame = record.frame;
            self.work_us = self.work_us.saturating_add(record.took_us);
            self.jobs = self.jobs.saturating_add(1);
            self.backend = record.backend;
            if let Some(rate) = frame.rate_bps {
                self.rate_bps = rate;
            }
            frame.captured_ago_us = record
                .captured_at
                .filter(|at| *at <= now)
                .map(|at| now.since(at));
            if let Some(len) = frame.sent_bytes() {
                if self.last_source.is_none_or(|source| record.source > source) {
                    self.last_source = Some(record.source);
                    self.distinct = self.distinct.saturating_add(1);
                }
                self.size = frame.size;
                self.accepted_frames = self.accepted_frames.saturating_add(1);
                self.accepted_bytes = self.accepted_bytes.saturating_add(u64::from(len));
                self.bytes = self.bytes.saturating_add(u64::from(len));
                if frames.enabled() {
                    if let Some(age) = frame.captured_ago_us {
                        frames.encoded(frame.frame_id, unix_us().saturating_sub(age));
                    }
                }
            }
            if let Some(log) = journal {
                log.frame(now, frame);
            }
        }
    }

    fn second(
        &mut self,
        rtt_ms: Option<u64>,
        opts: &HostOptions,
        elapsed_us: u64,
        router_ms: Option<u32>,
    ) -> HostStats {
        let kbps = self.bytes.saturating_mul(8_000) / elapsed_us.max(1);
        let fps = u64::from(self.distinct)
            .saturating_mul(1_000_000)
            .saturating_add(elapsed_us / 2)
            / elapsed_us.max(1);
        let rate = u32::try_from(self.rate_bps / 1000).unwrap_or(u32::MAX);
        if let (Some(hook), Some(size)) = (&opts.on_picture, self.size) {
            (hook.0)(
                visible_scale(self.visible, size),
                u32::try_from(fps).unwrap_or(u32::MAX),
                rtt_ms
                    .and_then(|ms| u32::try_from(ms).ok())
                    .unwrap_or(u32::MAX),
                rate,
            );
        }
        let size = self.size.unwrap_or_default();
        let stats = HostStats {
            encoder: self.backend.clone(),
            width: size.0,
            height: size.1,
            fps: u16::try_from(fps).unwrap_or(u16::MAX),
            fps_cap: u16::try_from(self.fps_cap).unwrap_or(u16::MAX),
            encode_ms: u16::try_from(self.work_us.checked_div(self.jobs).unwrap_or(0) / 1000)
                .unwrap_or(u16::MAX),
            target_kbps: rate,
            sent_kbps: u32::try_from(kbps).unwrap_or(u32::MAX),
            // 旧字段只描述 PeerDesk RS。原生纠错状态从 RTP 统计读取。
            fec_permille: UNKNOWN,
            profile: PROFILE.to_owned(),
            router_ms: router_ms
                .and_then(|ms| u16::try_from(ms).ok())
                .unwrap_or(UNKNOWN),
        };
        self.distinct = 0;
        self.work_us = 0;
        self.jobs = 0;
        self.bytes = 0;
        stats
    }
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
        ..
    } = accepted;
    let mut source = PictureSource::new(source);
    if !source.current() {
        link.close(STOPPED_BY_HOST);
        return Err(NetError::Closed(STOPPED_BY_HOST.to_owned()));
    }
    let mut heartbeat = tokio::time::interval(Duration::from_millis(33));
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // 即使还在 ICE 建连，也要轮询本地授权。撤权就取消握手和握手拥有的媒体会话。
    let started = {
        let setup = crate::rtc::start_host(&link, &opts);
        tokio::pin!(setup);
        loop {
            tokio::select! {
                result = &mut setup => break result,
                _ = heartbeat.tick() => {
                    if !source.current() {
                        link.close(STOPPED_BY_HOST);
                        return Err(NetError::Closed(STOPPED_BY_HOST.to_owned()));
                    }
                }
            }
        }
    };
    let mut host = match started {
        Ok(host) => host,
        Err(e) => {
            link.close(if crate::rtc::path_failed(&e) {
                crate::rtc::MEDIA_LOST
            } else {
                "webrtc-start"
            });
            return Err(e);
        }
    };
    // 控制流由唯一写任务持有，防止阻塞视频和撤权检查。队列满时结束会话，
    // 不在同一条流上继续写被取消的半包。
    let (outgoing, mut replies) = mpsc::channel::<Control>(8);
    let mut control = JoinSet::new();
    control.spawn(async move {
        while let Some(message) = replies.recv().await {
            write_control(&mut ctrl_send, &message).await?;
        }
        let _ = ctrl_send.finish();
        Ok::<(), NetError>(())
    });
    let mut io = PictureIo::new(sink);
    let wake = Arc::new(tokio::sync::Notify::new());
    let notify = Arc::clone(&wake);
    source
        .inner
        .on_new_frame(Arc::new(move || notify.notify_one()));
    let mut frames = FrameLog::from_env();
    let mut journal = opts.record.as_ref().and_then(|setup| {
        let params = Params {
            session_id: link.session_id().ok(),
            caps: caps.0,
            codec: "h264",
            estimator: ESTIMATOR,
            policy: opts.policy.name,
            fps: opts.fps.min(60),
            start_bps: opts.start_bps,
            max_bps: opts.max_bps,
            wall_start_us: wall_now_us(),
        };
        HostJournal::open(setup, &params, link.now(), link.quic_stats())
    });
    let send_stats = caps.has(Caps::HOST_STATS);
    let router_ms = Arc::new(AtomicU32::new(u32::MAX));
    let router =
        send_stats.then(|| tokio::spawn(crate::gateway::watch_router(Arc::clone(&router_ms))));
    let mut counts = Measurement::default();
    let mut window_at = link.now();
    let mut stats =
        tokio::time::interval_at(tokio::time::Instant::now() + STATS_EVERY, STATS_EVERY);
    stats.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut target = None;
    let mut logged_source = None;
    let mut injected = 0;
    let mut failed = false;
    crate::note!(info, "画面采用 WebRTC H.264，业务采用 QUIC");
    let end = loop {
        if !source.current() {
            break STOPPED_BY_HOST.to_owned();
        }
        let now = link.now();
        counts.collect(&mut host, now, journal.as_ref(), &mut frames);
        let due = Duration::from_micros(host.desktop.next_due().since(now));
        tokio::select! {
            result = control.join_next() => {
                if let Some(Ok(Err(e))) = result {
                    failed = link.rtc_local_failure(&e);
                    break e.to_string();
                }
                failed = true;
                break "控制流写入已结束".to_owned();
            }
            error = host.failed() => {
                failed = link.rtc_local_failure(&error);
                break error.to_string();
            }
            event = io.next(&link, &opts, caps, &mut ctrl_rx) => match event {
                Ok(Update::Input(seq)) if caps.has(Caps::INPUT_STAMP) => injected = seq,
                Ok(Update::Ping(nonce)) => {
                    if outgoing.try_send(Control::Pong { nonce }).is_err() {
                        failed = true;
                        break "控制流应答积压".to_owned();
                    }
                }
                Ok(Update::Continue | Update::Input(_)) => {}
                Err(end) => break end,
            },
            _ = stats.tick() => {
                let at = link.now();
                let ms = router_ms.load(Ordering::Relaxed);
                let rtc_stats = host.stats();
                let snapshot = counts.second(rtc_stats.rtt_ms, &opts, at.since(window_at), (ms != u32::MAX).then_some(ms));
                window_at = at;
                crate::note!(info, target: "peerdesk::stats",
                    "rtc_host distinct_fps={} encode_ms={} target_kbps={} accepted_kbps={} accepted_frames={} rtp_frames_sent={:?} tx_bytes={} rx_bytes={}",
                    snapshot.fps, snapshot.encode_ms, snapshot.target_kbps, snapshot.sent_kbps,
                    counts.accepted_frames, rtc_stats.frames_sent, rtc_stats.tx_bytes, rtc_stats.rx_bytes);
                if let Some(line) = source.inner.stats_line() {
                    crate::note!(info, target: "peerdesk::stats", "{line}");
                }
                if send_stats {
                    if let Ok(body) = snapshot.encode() {
                        let _ = link.send(Channel::Control, &body);
                    }
                }
                if let Some(j) = &mut journal {
                    j.second(at, link.quic_stats(), io.input_events.saturating_add(io.input_denied));
                }
            }
            () = tick_or_wake(&mut heartbeat, &wake, Some(due)) => {
                let (frame, seq) = match source.frame() {
                    Ok((Some(frame), seq)) => (frame, seq),
                    Ok((None, _)) => break "画面来源结束".to_owned(),
                    Err(reason) => break reason.to_owned(),
                };
                let at = link.now();
                let size = source.inner.native_size();
                let view = view_size(io.view.load(Ordering::Relaxed));
                counts.visible = peerdesk_core::scale::fit(size.unwrap_or_else(|| frame.size()), view);
                let sample = host.desktop.offer(
                    at, frame, seq, source.inner.capture_generation(), size, view, injected,
                );
                if let Some(size) = host.desktop.target_size() {
                    if target.replace(size) != Some(size) {
                        source.inner.set_target_size(size);
                    }
                }
                let busy = host.desktop.busy();
                host.video_busy(busy);
                io.video_share.set(busy);
                if let Some(sample) = sample {
                    if !source.current() {
                        break STOPPED_BY_HOST.to_owned();
                    }
                    counts.fps_cap = sample.fps;
                    if sample.changed && frames.enabled() && logged_source != Some(sample.source) {
                        logged_source = Some(sample.source);
                        frames.changed(unix_us().saturating_sub(at.since(sample.captured_at)));
                    }
                    if let Err(e) = host.submit(sample) {
                        failed = true;
                        break e.to_string();
                    }
                }
            }
        }
    };
    // 不等文件完成再释放视频。旧授权下的排队任务和引用必须一起终止。
    drop(io.input);
    let _ = io.stop_clip.send(true);
    counts.collect(&mut host, link.now(), journal.as_ref(), &mut frames);
    let sent = host.stats().frames_sent;
    crate::note!(info, target: "peerdesk::stats",
        "rtc_host_end accepted_frames={} accepted_bytes={} rtp_frames_sent_last_sample={sent:?}",
        counts.accepted_frames, counts.accepted_bytes);
    let signaling = host.stop();
    // 此时已不再取图、注入或发包。系统采集器析构需要 join 采集线程，
    // 与控制流告别并行，不占用运行时线程，也不阻塞对端收到 Bye。
    let capture = tokio::task::spawn_blocking(move || drop(source));
    if let Some(task) = router {
        task.abort();
    }
    let end = if link.peer_quit() {
        crate::node::END_PEER_QUIT.to_owned()
    } else {
        end
    };
    if let Some(j) = journal {
        let reason = end_reason(failed, link.peer_quit(), link.lost_reason().is_some());
        drop(j.finish(
            link.now(),
            link.quic_stats(),
            io.input_events.saturating_add(io.input_denied),
            reason,
        ));
    }
    frames.flush();
    let bye = session.close(link.now(), &mut tracer);
    // 与 Pong 共用唯一的写任务。排队、完整写出 Bye 和 FIN、等待对端确认
    // 共用原有的 500 ms。若主循环已经收到 Bye，控制端随后的 FIN 也会结束等待。
    let _ = tokio::time::timeout(Duration::from_millis(500), async {
        let queued = outgoing.send(bye).await.is_ok();
        drop(outgoing);
        if queued && matches!(control.join_next().await, Some(Ok(Ok(())))) {
            while let Some(message) = ctrl_rx.recv().await {
                if matches!(message, Control::Bye) {
                    break;
                }
            }
        }
    })
    .await;
    drop(control);
    drop(signaling);
    let files = drain_file_tasks(io.file_tasks).await;
    link.close("bye");
    // 先让对端结束。主机必须回收旧采集器之后才能交还画面会话。
    capture
        .await
        .map_err(|e| NetError::Io(format!("结束画面采集失败：{e}")))?;
    Ok(HostReport {
        peer_stage: None,
        last_decode: LastDecode::NotNegotiated,
        peer: *link.peer_fingerprint(),
        suite: Some(suite),
        // 兼容的整数报告只给出最近一次原生采样的下界，不把已接受的编码任务记成已发送 RTP。
        frames_sent: sent.map_or(0, |frames| u32::try_from(frames).unwrap_or(u32::MAX)),
        video_bytes: counts.accepted_bytes,
        frames_repaired: 0,
        final_rate_bps: counts.rate_bps,
        profile: PROFILE,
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
    use super::view_size;

    #[test]
    fn zero_in_either_dimension_removes_the_view_constraint() {
        assert_eq!(view_size(0), None);
        assert_eq!(view_size(1920 << 16), None);
        assert_eq!(view_size(1080), None);
        assert_eq!(view_size((1920 << 16) | 1080), Some((1920, 1080)));
    }
}
