//! H.264 首图实验。只接受本地输入和媒体发送端可见的信息。
//! 首帧预览、超时退避与分片顺序分开运行，不改接收、判丢和静止细化。

use peerdesk_core::cc::report::PacketKind;
use peerdesk_core::media::{FrameJob, Outgoing, SenderConfig, FLAG_PARITY};
use peerdesk_core::proto::{HEADER_LEN, VIDEO_HEADER_LEN};
use peerdesk_core::scale::encode_size;
use peerdesk_core::transport::RS_PARITY_PREFIX;
use peerdesk_core::video::FRAME_HEADER_LEN;
use peerdesk_core::Time;
use peerdesk_media::qp::QpControl;

use super::{CapturedInput, Error};

/// 只在真实 H.264 软件编码实验中选一种干预。世界输入和默认策略保持原样。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Bootstrap {
    /// 原路径。
    #[default]
    Off,
    /// 首图按一个最大数据报的总字节数估算，含纠错。
    Preview,
    /// 首图超时后同源重试多留一个实测等待窗。
    Retry,
    /// 首图超时后，下一次重试从已有的最短原片开始。
    ShortFirst,
}

impl Bootstrap {
    /// 两个实验入口共用相同的运行参数。未识别的参数交给调用者处理。
    #[must_use]
    pub fn from_flag(flag: &str) -> Option<Self> {
        if flag == "--preview-idr" {
            Some(Self::Preview)
        } else if flag == "--retry-window" {
            Some(Self::Retry)
        } else if flag == "--short-first" {
            Some(Self::ShortFirst)
        } else {
            None
        }
    }
}

/// 只记本地实际发出的媒体原包。反馈一旦结算了帧、内容或路径变化，就由会话丢弃本状态。
#[derive(Debug)]
pub(super) struct Retry {
    first: Option<(u32, Time)>,
    action: RetryAction,
}

#[derive(Debug, Clone, Copy)]
enum RetryAction {
    WaitUntil(Time),
    OriginalOrder,
    ShortFirst,
}

impl Retry {
    pub(super) fn new(mode: Bootstrap) -> Option<Self> {
        let action = match mode {
            Bootstrap::Off | Bootstrap::Preview => return None,
            Bootstrap::Retry => RetryAction::WaitUntil(Time::ZERO),
            Bootstrap::ShortFirst => RetryAction::OriginalOrder,
        };
        Some(Self {
            first: None,
            action,
        })
    }

    fn original(packet: &Outgoing) -> bool {
        matches!(packet.kind, PacketKind::Media) && packet.flags & FLAG_PARITY == 0
    }

    /// 媒体分片在前、校验在后。只旋转原片前缀，不改分片号、编码顺序、缓存或校验。
    pub(super) fn order(&self, packets: &mut [Outgoing]) {
        if !matches!(self.action, RetryAction::ShortFirst) {
            return;
        }
        let Some((index, _)) = packets
            .iter()
            .enumerate()
            .take_while(|(_, p)| Self::original(p))
            .min_by_key(|(_, p)| p.body.len())
        else {
            return;
        };
        if let Some(prefix) = packets.get_mut(..=index) {
            prefix.rotate_right(1);
        }
    }

    pub(super) fn sent(&mut self, now: Time, packet: &Outgoing) {
        if let Some((frame, _)) = packet.fragment {
            if Self::original(packet) {
                self.first.get_or_insert((frame, now));
            }
        }
    }

    /// 发送端已经判丢才调用。等多久只取刚过去的一轮，不按失败次数累乘。
    pub(super) fn timeout(&mut self, now: Time, id: u32) {
        if let Some((frame, sent)) = self.first.take() {
            if frame == id {
                self.action = match self.action {
                    RetryAction::WaitUntil(_) => RetryAction::WaitUntil(now.plus(now.since(sent))),
                    RetryAction::OriginalOrder | RetryAction::ShortFirst => RetryAction::ShortFirst,
                };
            }
        }
    }

    pub(super) fn ready(&self, now: Time) -> bool {
        match self.action {
            RetryAction::WaitUntil(deadline) => now >= deadline,
            RetryAction::OriginalOrder | RetryAction::ShortFirst => true,
        }
    }
}

/// 单个最大数据报的字节内，若开启纠错，给一片原片留一片校验。
/// 兼容旧 XOR 的较短前缀，和实际分片器一样按较大的 RS 头预留。
#[derive(Debug, Clone, Copy)]
pub(super) struct Preview {
    payload: usize,
    qp: u8,
}

impl Preview {
    pub(super) fn new(cfg: SenderConfig) -> Self {
        let max = cfg
            .max_payload
            .saturating_sub(VIDEO_HEADER_LEN + RS_PARITY_PREFIX);
        let payload = if cfg.profile.fec_permille == 0 {
            max
        } else {
            max.saturating_sub(HEADER_LEN + VIDEO_HEADER_LEN) / 2
        };
        Self {
            payload,
            qp: cfg.policy.max_qp,
        }
    }

    /// 用同一个关键帧密度模型估计可保留的最大尺寸。原有半尺寸仅作上限。
    /// 不把预估当成实际码长；超额仍按现有协议分片，后续看真实发送结果。
    pub(super) fn apply(self, job: &mut FrameJob, input: &CapturedInput) -> Result<(), Error> {
        let CapturedInput::Pixels(screen) = input else {
            return Err(Error::InvalidArgument("预览首图需要真实 RGB 画面"));
        };
        let native = (screen.width(), screen.height());
        let target =
            u64::try_from(self.payload.saturating_sub(FRAME_HEADER_LEN)).unwrap_or(u64::MAX);
        let qp = QpControl::new(self.qp);
        let mut low = 1;
        let mut high = job.scale_permille;
        while low < high {
            let mid = low + (high - low).div_ceil(2);
            let (w, h) = encode_size(native, mid, job.view);
            if qp.key_bytes(u64::from(w) * u64::from(h), self.qp) <= target {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        job.scale_permille = low;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{encode_time::EncodeTime, run, Action, NetworkPlan, Phase, Scenario};
    use peerdesk_core::{adaptive::Profile, sim::Link};

    fn startup(rate_bps: u64) -> Scenario {
        let mut s = Scenario::fixed(
            "静止首图",
            vec![Phase {
                frames: 90,
                action: Action::Idle,
            }],
        );
        s.width = 1440;
        s.height = 900;
        s.profile = Profile::WIRELESS;
        s.encode_time = EncodeTime::Openh264Office { median_us: 150_000 };
        s.network = NetworkPlan::Layout1(vec![(
            0,
            Link {
                rate_bps: Some(rate_bps),
                delay_us: 90_000,
                jitter_us: 3_000,
                max_queue_us: 200_000,
                ..Link::ideal()
            },
        )]);
        s
    }

    #[test]
    fn preview_arrives_in_a_short_window() -> Result<(), Error> {
        let mut s = startup(2_000);
        assert_eq!(s.bootstrap, Bootstrap::Off);
        assert_eq!(run(&s)?.first_picture_ms, None);
        s.bootstrap = Bootstrap::Preview;
        let o = run(&s)?;
        assert_eq!(o.bad, 0);
        assert!(o.first_picture_ms.is_some_and(|ms| ms < 3_000.0));
        assert!(o.first_shown_psnr.is_some_and(|db| db.is_finite()));
        Ok(())
    }

    #[test]
    fn preview_still_refines_and_rejects_incompatible_modes() -> Result<(), Error> {
        let mut s = startup(9_998_000);
        s.bootstrap = Bootstrap::Preview;
        let o = run(&s)?;
        assert_eq!(o.bad, 0);
        assert!(o
            .first_shown_psnr
            .zip(o.phases.first())
            .is_some_and(|(db, phase)| phase.end_psnr > db));
        s.temporal = true;
        assert!(matches!(run(&s), Err(Error::InvalidArgument(_))));
        s.temporal = false;
        s.encode_time = EncodeTime::Zero;
        assert!(matches!(run(&s), Err(Error::InvalidArgument(_))));
        Ok(())
    }

    #[test]
    fn preview_reserves_wire_headers_and_a_repair_copy() {
        let mut cfg = SenderConfig {
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        };
        let max_wire = cfg.max_payload + HEADER_LEN;
        let header = HEADER_LEN + VIDEO_HEADER_LEN;
        assert_eq!(
            2 * (Preview::new(cfg).payload + header) + RS_PARITY_PREFIX,
            max_wire
        );
        cfg.profile.fec_permille = 0;
        assert_eq!(
            Preview::new(cfg).payload + header + RS_PARITY_PREFIX,
            max_wire
        );
    }

    #[test]
    fn only_actual_original_media_bounds_a_retry() -> Result<(), Error> {
        let mut retry =
            Retry::new(Bootstrap::Retry).ok_or(Error::InvalidArgument("缺少首图实验"))?;
        let mut packet = Outgoing {
            fragment: Some((7, 0)),
            body: vec![],
            flags: FLAG_PARITY,
            kind: PacketKind::Media,
        };
        retry.sent(Time(1), &packet);
        packet.flags = 0;
        packet.kind = PacketKind::Retransmit;
        retry.sent(Time(2), &packet);
        packet.kind = PacketKind::Media;
        retry.sent(Time(3), &packet);
        retry.sent(Time(4), &packet);
        assert!(retry.ready(Time(4)));
        retry.timeout(Time(6), 7);
        assert!(!retry.ready(Time(8)));
        assert!(retry.ready(Time(9)));
        retry.timeout(Time(10), 8);
        assert!(retry.ready(Time(10)));
        Ok(())
    }

    #[test]
    fn retry_saves_unconfirmed_bytes_and_leaves_healthy_path_unchanged() -> Result<(), Error> {
        let mut s = startup(2_000);
        let old = run(&s)?;
        s.bootstrap = Bootstrap::Retry;
        let new = run(&s)?;
        assert!(new.sent_bytes < old.sent_bytes);
        assert!(new.frames > 1);
        let mut fast = startup(9_998_000);
        let before = run(&fast)?;
        fast.bootstrap = Bootstrap::Retry;
        assert_eq!(
            crate::fingerprint(&before),
            crate::fingerprint(&run(&fast)?)
        );
        Ok(())
    }

    #[test]
    fn changed_screen_preempts_an_unconfirmed_retry_window() -> Result<(), Error> {
        let mut s = startup(2_000);
        s.bootstrap = Bootstrap::Retry;
        s.phases = vec![
            Phase {
                frames: 30,
                action: Action::Idle,
            },
            Phase {
                frames: 12,
                action: Action::Idle,
            },
        ];
        // 0.867 s 首次超时，等到约 1.62 s；1.4 s 截止，原样时只应有首轮。
        assert_eq!(run(&s)?.frames, 1);
        if let Some(last) = s.phases.last_mut() {
            last.action = Action::Switching;
        }
        assert!(run(&s)?.frames > 1);
        Ok(())
    }

    #[test]
    fn short_first_preserves_the_fragments_and_the_repair_copy() -> Result<(), Error> {
        let mut retry =
            Retry::new(Bootstrap::ShortFirst).ok_or(Error::InvalidArgument("缺少首图实验"))?;
        let raw = |frag: u16, len: usize| Outgoing {
            fragment: Some((2, frag)),
            body: vec![0; len],
            flags: 0,
            kind: PacketKind::Media,
        };
        let parity = Outgoing {
            flags: FLAG_PARITY,
            ..raw(0, 1)
        };
        let mut batch = vec![raw(0, 5), raw(1, 5), raw(2, 2), parity.clone()];
        let original = batch.clone();
        retry.order(&mut batch);
        assert_eq!(batch, original);
        let mut first = raw(0, 5);
        first.fragment = Some((1, 0));
        retry.sent(Time(10), &first);
        retry.timeout(Time(20), 1);
        assert!(retry.ready(Time(20)));
        retry.order(&mut batch);
        assert_eq!(batch, [raw(2, 2), raw(0, 5), raw(1, 5), parity]);
        retry.order(&mut batch);
        assert_eq!(batch.first(), Some(&raw(2, 2)));
        Ok(())
    }
}
