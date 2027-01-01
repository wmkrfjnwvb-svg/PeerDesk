//! 高刷单阶段实验。只在显式调用此入口时接管源时钟，不生成旧世界的结果指纹。
mod clock;
#[cfg(test)]
mod legacy;
use crate::encode_time::EncodeTime;
use crate::{session, world, Action, CodecKind, Outcome, Scenario};
pub(crate) use clock::Clock;
use peerdesk_core::{
    error::Error,
    media::admission::{Block, Decision},
    Time,
};

pub const RATES: [u32; 5] = [30, 60, 144, 240, 360];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// 旧取整周期，画面每次采集前进一步。
    Legacy,
    /// 按绝对时刻取整，仍按采集次数推进内容。
    Exact,
    /// 按绝对时刻取整，从同一条视频时间线取样。
    Uniform,
}

#[derive(Debug)]
pub struct Capture {
    pub at_us: u64,
    pub video_frame: u32,
    pub effective_fps: u32,
    /// 这一拍已有的调节器状态。未开编也记录，防止只看幸存帧。
    pub limits: peerdesk_core::governor::FpsLimits,
    /// 暂不考虑节拍、需求和编码器，当前在途、关键帧和节奏器能否放行。
    pub transport_ready: bool,
    pub decision: &'static str,
    /// 实际调用编码器的墙钟时间，只用于诊断，不改变仿真时钟。
    pub wall_us: Option<u128>,
    pub budget: Option<Budget>,
}

#[derive(Debug)]
pub struct Budget {
    pub interval_us: u64,
    pub link_bps: u64,
    pub stale: bool,
    pub has_output: bool,
}

#[derive(Debug)]
pub struct Replay {
    pub outcome: Outcome,
    pub duration_us: u64,
    pub captures: Vec<Capture>,
    pub assembled: u32,
    pub decoded: u32,
}

/// 报表仅转写本次决策，不能读取之后的发送端状态。
pub(crate) fn decision(cause: Decision) -> &'static str {
    match cause {
        Decision::Start => "start",
        Decision::Encoding => "encoding",
        Decision::Unchanged => "unchanged",
        Decision::Cadence => "cadence",
        Decision::Network(Block::Reference) => "key_pending",
        Decision::Network(Block::InFlight) => "in_flight",
        Decision::Network(Block::Pacer) => "pacer",
    }
}

/// 只接受固定种子的单阶段软件 H.264 视频。源频率来自模板，发送上限独立指定。
pub fn replay(template: &Scenario, target: u32, mode: Mode) -> Result<Replay, world::WorldError> {
    if let Some(why) = world::env_conflict(template) {
        return Err(world::WorldError::Format(why));
    }
    let valid = matches!(template.phases.as_slice(), [p] if p.action == Action::Video && (1..=120 * template.fps.min(360)).contains(&p.frames));
    if !valid
        || template.codec != CodecKind::H264
        || !RATES.contains(&template.fps)
        || !RATES.contains(&target)
        || template.decode_time != crate::decode_time::DecodeTime::Zero
        || matches!(
            template.encode_time,
            EncodeTime::QsvWindows { .. } | EncodeTime::FieldHw
        )
        || template.encode_output != crate::encode_output::EncodeOutput::Blocking
    {
        return Err(world::WorldError::Format(
            "限 120 秒内单段软件 H.264 视频，编码阻塞交付，解码零耗时，源和目标仅支持 30/60/144/240/360".into(),
        ));
    }
    let mut s = template.clone();
    s.fps = target;
    s.trace = true;
    // 零耗时也走拆开的 start/finish，保留任务的预算和 QP；完成时刻等于开编时刻。
    if s.encode_time == EncodeTime::Zero {
        s.encode_time = EncodeTime::Openh264Office { median_us: 0 };
    }
    let spec = session::Spec {
        s: &s,
        start: Time::ZERO,
        reverse: false,
        extra: 0,
        motion: Some(Clock {
            source: template.fps,
            absolute: mode != Mode::Legacy,
            uniform: mode == Mode::Uniform,
        }),
    };
    let done = session::with_network(&s.network, s.seed, &[spec], false)
        .map_err(world::WorldError::Run)?
        .pop()
        .ok_or(world::WorldError::Run(Error::Inconsistent("缺实验结果")))?;
    Ok(Replay {
        outcome: done.outcome,
        duration_us: done.end.micros(),
        captures: done.captures,
        assembled: done.assembled,
        decoded: done.decoded,
    })
}

#[cfg(test)]
mod tests {
    use crate::{Action, RealisticDesktop};

    #[test]
    fn sparse_video_is_pixel_identical_to_the_master() -> Result<(), peerdesk_core::error::Error> {
        let mut dense = RealisticDesktop::new(320, 240, 1)?;
        let mut sparse = dense.clone();
        for frame in 1..=49 {
            dense.step(Action::Video)?;
            if frame % 24 == 1 {
                sparse.video_at(frame)?;
                assert_eq!(sparse.screen(), dense.screen());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod run_tests {
    use super::*;
    use crate::{Action, Phase, Scenario};

    fn template() -> Scenario {
        let mut s = Scenario::fixed(
            "motion",
            vec![Phase {
                action: Action::Video,
                frames: 60,
            }],
        );
        s.width = 320;
        s.height = 240;
        s.fps = 60;
        // 重放总走拆开的编码，清晰起步会多一路提前编；这里只比对时钟和画面
        s.sharp_start = false;
        s
    }

    #[test]
    fn floor_clock_and_per_capture_motion_reproduce_the_reference(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let s = template();
        let before = crate::run(&s)?;
        let run = replay(&s, 60, Mode::Legacy)?;
        assert_eq!(run.duration_us, 999_960);
        assert_eq!(run.outcome.sent_bytes, before.sent_bytes);
        assert_eq!(run.outcome.frames, before.frames);
        assert_eq!(run.outcome.waits_us, before.waits_us);
        assert_eq!(
            run.outcome.phases.first().ok_or("缺阶段")?.snapshot,
            before.phases.first().ok_or("缺阶段")?.snapshot
        );
        Ok(())
    }

    #[test]
    fn supply_snapshot_includes_blocked_opportunities() -> Result<(), Box<dyn std::error::Error>> {
        let run = replay(&template(), 30, Mode::Uniform)?;
        assert!(run
            .captures
            .iter()
            .any(|c| c.decision == "cadence" && c.transport_ready));
        for c in &run.captures {
            assert_eq!(c.effective_fps, c.limits.cpu_fps.min(c.limits.fit_fps));
            if c.decision == "start" {
                assert!(c.transport_ready);
            }
            if matches!(c.decision, "key_pending" | "in_flight" | "pacer") {
                assert!(!c.transport_ready);
            }
        }
        Ok(())
    }

    #[test]
    fn sender_limit_does_not_retime_the_desktop() -> Result<(), Box<dyn std::error::Error>> {
        let s = template();
        let low = replay(&s, 30, Mode::Uniform)?;
        let high = replay(&s, 360, Mode::Uniform)?;
        assert_eq!(low.duration_us, 1_000_000);
        assert_eq!(low.captures.len(), 60);
        for (a, b) in low.captures.iter().zip(&high.captures) {
            assert_eq!((a.at_us, a.video_frame), (b.at_us, b.video_frame));
        }
        assert!(low.captures.iter().any(|c| c.decision == "cadence"));
        assert!(low.outcome.frames < high.outcome.frames);
        assert!(low.decoded > 0 && low.assembled >= low.decoded);
        assert!(replay(&s, 0, Mode::Uniform).is_err());
        let mut wrong = s;
        wrong.codec = CodecKind::H264L0;
        assert!(replay(&wrong, 60, Mode::Uniform).is_err());
        Ok(())
    }
}

/// 原 300 Mbps 压力世界的最短状态重放。只在手工诊断旧因果链时运行，
/// 不把低码率或旧 QP 设为今后的产品验收目标。
#[cfg(test)]
#[test]
#[ignore = "复查 240 fps 第 63 帧的静止区预算"]
fn legacy_240_static_cost() -> Result<(), Error> {
    use crate::RealisticDesktop;
    use peerdesk_media::content::AreaSampler;
    use peerdesk_media::qp::{Coded, Kind, QpControl, WIDE_MAX_QP};

    let mut desk = RealisticDesktop::new(1280, 720, 1)?;
    let mut area = AreaSampler::new();
    let mut qp = QpControl::default();
    let pixels = 1280 * 720;

    // 第 2 帧原尺寸关键帧决定估计密度。输入为 frames.csv 的 payload_bytes 减 6 字节头。
    desk.video_at(17)?;
    area.observe(desk.screen());
    qp.on_frame(Kind::Key, 14_665, 51, pixels, Coded::Whole(area.detail()));

    // 第 3–60 帧的 QP 均高于 30；第 61、62 帧后各格均为 30。
    // 因而可用第 62 帧的细节量、大小与 QP 直接恢复第 63 帧决策前的状态。
    desk.video_at(122)?;
    area.observe(desk.screen());
    qp.on_frame(
        Kind::Change,
        5_084,
        30,
        pixels,
        Coded::Changed(area.changed(), area.detail()),
    );
    qp.set_cap(Some(WIDE_MAX_QP));
    desk.video_at(123)?;
    let delta = area.observe(desk.screen());
    let ask = |budget, mask: &[bool]| {
        qp.next(
            Kind::Change,
            budget,
            209_976,
            pixels,
            Some(delta.by_detail),
            Some(mask),
        )
    };
    assert_eq!(ask(8_752, area.changed()), 30);
    // 只在离线查询中把静止点的补清晰费用清零，其他参数不动。
    assert_eq!(ask(8_752, &vec![true; area.changed().len()]), 28);
    assert_eq!(ask(10_848, area.changed()), 30);
    assert_eq!(ask(10_849, area.changed()), 29);
    Ok(())
}
