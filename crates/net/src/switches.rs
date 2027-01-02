//! 被控端那些默认打开的改动，这一场实际开了哪些、没开的为什么没开。
//!
//! 2027-01-02 实机测了一整轮，清晰起步一场都没启用：发布版声明的能力少了一位，日志里又没有任何一行提到它。
//! 所以开关只在这里读一次，照着它设给发送端，也照着它写进 `low_latency` 那一行；发布配置两端协商下来，
//! 每一项都得是开的（`peerdesk-client` 的 `remote.rs` 有测试）。加新开关时加进 [`HostSwitches::list`]，日志和测试就都有了。
use std::fmt;

use peerdesk_core::media::MediaSender;
use peerdesk_core::proto::Caps;

/// 一项改动这一场开没开。关着的时候是原因。
pub type Switch = Result<(), &'static str>;

const BY_ENV: &str = "本机环境变量关的";

/// 环境变量的值：`0` 关，别的值和没设都算开。
fn on(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Switch {
    if env(name).is_some_and(|v| v.trim() == "0") {
        return Err(BY_ENV);
    }
    Ok(())
}

/// 开着的前提下还要协商到这些能力。
fn needs(switch: Switch, caps: Caps, needed: &[(Caps, &'static str)]) -> Switch {
    switch?;
    needed
        .iter()
        .find(|(cap, _)| !caps.has(*cap))
        .map_or(Ok(()), |(_, why)| Err(why))
}

/// 清晰起步开没开。`local` 是本机配置里的能力（还没按环境变量去掉），`caps` 是协商的结果。
///
/// 结论要随到达报告的反馈带回，只有 H.264 分得出粗细，所以三位都要有。
pub fn sharp_start(env: &dyn Fn(&str) -> Option<String>, local: Caps, caps: Caps) -> Switch {
    let declared = if local.has(Caps::SHARP_START) {
        on(env, "PEERDESK_SHARP_START")
    } else {
        Err("本机没声明这项能力")
    };
    needs(
        declared,
        caps,
        &[
            (Caps::SHARP_START, "对端没声明这项能力，或在对端关了"),
            (Caps::TRANSPORT_CC, "没有到达报告"),
            (Caps::H264, "不是 H.264"),
        ],
    )
}

/// 被控端这一场的开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostSwitches {
    /// 清晰起步（两端协商）。
    pub sharp_start: Switch,
    /// 起步探测。
    pub start_probe: Switch,
    /// 运行中探测，探测结果带组号。
    pub probe_ids: Switch,
    /// 按控制端的解码耗时留帧间隔。
    pub decode_adapt: Switch,
    /// 迟到的帧不推迟后面的节拍。
    pub steady_slots: Switch,
    /// 丢过包时小帧多发一份。
    pub small_copy: Switch,
    /// 最后一帧没有回音就重发一片。
    pub tail_probe: Switch,
    /// 确认丢在回来的路上时重发一片去催。
    pub ack_probe: Switch,
    /// 随机丢包不当限速器。
    pub limiter_proof: Switch,
    /// 宽网上的小帧不把容量往下降。
    pub size_proof: Switch,
    /// 关键帧丢过包才送得慢，不因此停在半分辨率。
    pub key_loss_proof: Switch,
    /// 大片变化每帧占线短一些。
    pub short_changes: Switch,
    /// 一帧就能补到清晰时直接补到。
    pub direct_refine: Switch,
    /// 对端不支持清晰起步时，也拿首帧最前几个包量链路。
    pub start_train: Switch,
}

impl HostSwitches {
    /// `env` 取环境变量，`local`、`caps` 同 [`sharp_start`]。
    #[must_use]
    pub fn new(env: &dyn Fn(&str) -> Option<String>, local: Caps, caps: Caps) -> Self {
        const TRAIN: (Caps, &str) = (Caps::PROBE_TRAIN, "对端测不了探测包串");
        Self {
            sharp_start: sharp_start(env, local, caps),
            start_probe: needs(on(env, "PEERDESK_START_PROBE"), caps, &[TRAIN]),
            probe_ids: needs(
                Ok(()),
                caps,
                &[TRAIN, (Caps::PROBE_ID, "对端的探测结果不带组号")],
            ),
            // 解码耗时随阶段计时带回来，没有它这一项打开了也没有数据可用
            decode_adapt: needs(
                on(env, "PEERDESK_DECODE_ADAPT"),
                caps,
                &[(Caps::STAGE_TIMING, "对端不报解码耗时")],
            ),
            steady_slots: on(env, "PEERDESK_STEADY_SLOTS"),
            small_copy: on(env, "PEERDESK_SMALL_COPY"),
            tail_probe: on(env, "PEERDESK_TAIL_PROBE"),
            ack_probe: on(env, "PEERDESK_ACK_PROBE"),
            limiter_proof: on(env, "PEERDESK_LIMITER_PROOF"),
            size_proof: on(env, "PEERDESK_SIZE_PROOF"),
            key_loss_proof: on(env, "PEERDESK_KEY_LOSS_PROOF"),
            short_changes: on(env, "PEERDESK_SHORT_CHANGES"),
            direct_refine: on(env, "PEERDESK_DIRECT_REFINE"),
            start_train: needs(
                on(env, "PEERDESK_START_TRAIN"),
                caps,
                &[(Caps::TRANSPORT_CC, "对端不回到达报告")],
            ),
        }
    }

    /// 每一项的名字和状态。拆开整个结构体：加了字段不写进来编译不过。
    pub const fn list(&self) -> [(&'static str, Switch); 14] {
        let Self {
            sharp_start,
            start_probe,
            probe_ids,
            decode_adapt,
            steady_slots,
            small_copy,
            tail_probe,
            ack_probe,
            limiter_proof,
            size_proof,
            key_loss_proof,
            short_changes,
            direct_refine,
            start_train,
        } = *self;
        [
            ("sharp_start", sharp_start),
            ("start_probe", start_probe),
            ("probe_ids", probe_ids),
            ("decode_adapt", decode_adapt),
            ("steady_slots", steady_slots),
            ("small_copy", small_copy),
            ("tail_probe", tail_probe),
            ("ack_probe", ack_probe),
            ("limiter_proof", limiter_proof),
            ("size_proof", size_proof),
            ("key_loss_proof", key_loss_proof),
            ("short_changes", short_changes),
            ("direct_refine", direct_refine),
            ("start_train", start_train),
        ]
    }

    /// 没开的项和原因。
    pub fn off(&self) -> impl Iterator<Item = (&'static str, &'static str)> {
        self.list()
            .into_iter()
            .filter_map(|(name, switch)| switch.err().map(|why| (name, why)))
    }

    /// 照着设给发送端。核心库里这些都默认关。
    pub(crate) fn apply(&self, media: &mut MediaSender) {
        media.set_start_probe(self.start_probe.is_ok());
        media.set_probe_ids(self.probe_ids.is_ok());
        media.set_steady_slots(self.steady_slots.is_ok());
        // 两个只能同开同关：单开后一个，一帧解 50 毫秒以上时冻结更多
        media.set_slow_decode(self.decode_adapt.is_ok());
        media.set_decode_pacing(self.decode_adapt.is_ok());
        media.set_small_copies(self.small_copy.is_ok());
        media.set_tail_probe(self.tail_probe.is_ok());
        media.set_ack_probe(self.ack_probe.is_ok());
        media.set_size_proof(self.size_proof.is_ok());
        media.set_key_loss_proof(self.key_loss_proof.is_ok());
        media.set_limiter_proof(self.limiter_proof.is_ok());
        media.set_short_changes(self.short_changes.is_ok());
        media.set_direct_refine(self.direct_refine.is_ok());
        media.set_sharp_start(self.sharp_start.is_ok());
        if self.sharp_start.is_err() {
            media.set_start_train(self.start_train.is_ok());
        }
    }
}

/// `sharp_start=1 … size_proof=0（本机环境变量关的）`。
impl fmt::Display for HostSwitches {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, (name, switch)) in self.list().into_iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{name}={}", Shown(switch))?;
        }
        Ok(())
    }
}

/// 日志里一项开关的写法：`1`，或者 `0（原因）`。
pub(crate) struct Shown(pub Switch);

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Ok(()) => f.write_str("1"),
            Err(why) => write!(f, "0（{why}）"),
        }
    }
}

/// 读真的环境变量。
pub(crate) fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNSET: &dyn Fn(&str) -> Option<String> = &|_| None;

    #[test]
    fn everything_is_on_by_default_and_named_once_in_the_log() {
        let all = HostSwitches::new(UNSET, Caps::ALL, Caps::ALL);
        assert_eq!(all.off().count(), 0);
        let line = all.to_string();
        for (name, _) in all.list() {
            assert_eq!(line.matches(&format!("{name}=1")).count(), 1, "{line}");
        }
    }

    #[test]
    fn a_zero_turns_off_only_its_own_switch_and_the_log_says_why() {
        for (name, _) in HostSwitches::new(UNSET, Caps::ALL, Caps::ALL).list() {
            // 带组号的探测没有单独的环境变量，只看协商
            if name == "probe_ids" {
                continue;
            }
            let variable = format!("PEERDESK_{}", name.to_uppercase());
            let env = |asked: &str| (asked == variable).then(|| "0".to_owned());
            let got = HostSwitches::new(&env, Caps::ALL, Caps::ALL);
            assert_eq!(got.off().collect::<Vec<_>>(), [(name, BY_ENV)]);
            assert!(got.to_string().contains(&format!("{name}=0（{BY_ENV}）")));
        }
    }

    #[test]
    fn a_missing_capability_is_reported_as_the_reason() {
        let without = |cap: Caps| Caps(Caps::ALL.0 & !cap.0);
        let off = |local, caps| {
            HostSwitches::new(UNSET, local, caps)
                .off()
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
        };
        for cap in [Caps::SHARP_START, Caps::H264] {
            assert_eq!(off(Caps::ALL, without(cap)), ["sharp_start"]);
        }
        assert_eq!(
            off(Caps::ALL, without(Caps::TRANSPORT_CC)),
            ["sharp_start", "start_train"]
        );
        assert_eq!(
            sharp_start(UNSET, without(Caps::SHARP_START), Caps::ALL),
            Err("本机没声明这项能力")
        );
        assert_eq!(
            off(Caps::ALL, without(Caps::STAGE_TIMING)),
            ["decode_adapt"]
        );
        assert_eq!(
            off(Caps::ALL, without(Caps::PROBE_TRAIN)),
            ["start_probe", "probe_ids"]
        );
        assert_eq!(off(Caps::ALL, without(Caps::PROBE_ID)), ["probe_ids"]);
    }
}
