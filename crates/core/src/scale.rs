//! 编码分辨率：带宽不明时先用半分辨率出第一幅画面，确认带宽够了再升回原尺寸。
//!
//! 为什么（2026-11-24 实测）：720p 满屏文字的关键帧，OpenH264 第一帧怎么也压不到 90 KB 以下
//! （初始 QP 由打开时的码率决定，放开 QP 上限、降低起始码率都只到 93 KB）。400 kbps 的链路上
//! 光传就要 1.9 秒以上，真实二进制 8 秒 0 帧、仿真里第一幅画面要 3.4–4.8 秒。半分辨率的关键帧
//! 约四分之一大小，零点几秒就能看到画面。
//!
//! 规则（v1）：
//! - 开始时用 [`START_PERMILLE`]（半分辨率）：连接时还不知道带宽（设计文档 3.4 节“估计值不可信时，
//!   大画面先用较低画质发出”）。
//! - 当前尺寸的关键帧送到之后，按它的大小推算原尺寸关键帧有多大（实测约 3 倍，见 [`UP_KEY_GROWTH_PERMILLE`]），
//!   按实测的链路速度 [`UP_WITHIN_US`] 内送得完、链路也撑得住原尺寸的变化帧（[`UP_MIN_BPS_PER_MEGAPIXEL`]）
//!   就升回原尺寸。局域网上几百毫秒内就升上去。
//! - 升上去之后不再降（v1）。降分辨率作为最后手段、按结果（冻结、关键帧送不到）判断，以后加。
//!
//! 接收端不用知道缩放：帧头写的就是编码后的尺寸，控制端按窗口拉伸显示；键鼠坐标按画面归一化，不受影响。

use crate::time::Time;
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};

/// 换路后本次确认所需的整图载荷和原尺寸像素预算。
#[derive(Clone, Copy)]
pub(crate) struct MotionTarget {
    pub bytes: u64,
    pub min_bps: u64,
    pub now: Time,
}

/// 原尺寸。
pub const FULL_PERMILLE: u16 = 1000;
/// 开始时的比例：半分辨率。
pub const START_PERMILLE: u16 = 500;
/// 画面在变时：推算的原尺寸关键帧能在这么长时间内送完才升回原尺寸（微秒）。
/// 0.5 秒时仿真里蜂窝链路一直停在半分辨率（文字看不清）；0.8 秒时窄带宽看视频最长等待 919 ms，0.65 秒时 868 ms。
pub const UP_WITHIN_US: u64 = 650_000;
/// 画面停下这么久之后（微秒），可以在后台慢慢送原尺寸的关键帧：画面本来就不动，慢一点不造成卡顿。
pub const IDLE_AFTER_US: u64 = 500_000;
/// 画面停下时：原尺寸关键帧在这么长时间内送得完就升（微秒）。“静止后必须补清晰”，半分辨率的字看不清。
/// 只在停够 [`LONG_IDLE_US`]（在看内容）时允许这么长；操作之间的短暂停顿用 [`QUICK_IDLE_UP_WITHIN_US`]。
pub const IDLE_UP_WITHIN_US: u64 = 5_000_000;
/// 停了这么久（微秒）算在看内容：升回原尺寸的关键帧可以慢慢送。
pub const LONG_IDLE_US: u64 = 3_000_000;
/// 短暂停顿时：原尺寸关键帧要在这么长时间内送得完才升（微秒）。停 1 秒就接着操作很常见，升级关键帧
/// 没送完，下一次操作的帧只能排在它后面：微软轨迹 ms-09261（约 340 kbps）上打字等了 1019 ms。
/// 5 秒 → 1.5 秒：8 条轨迹卡顿 61 → 45 次、最长卡顿平均 836 → 452 ms（ms-02626 7 次 → 0、ms-09261 13 次 → 2），
/// 代价是极窄链路上短暂停顿时字留在半分辨率（这三条停下后最差 PSNR 低 1–2 dB，本来也都没补清晰）。
/// 1.5 秒 → 0.5 秒（2026-12-04）：升上去以后每一帧都按原尺寸编，面积 4 倍、帧也大 4 倍；150–340 kbps 的链路上
/// 原尺寸的帧只能编到 QP 46–51，既不清楚也慢（ms-09261 每场冻结 6.2 次，关掉这次升级 1.3 次）。
/// 原尺寸关键帧 0.5 秒送得完，说明之后的原尺寸变化帧也送得动。停够 [`LONG_IDLE_US`] 的照旧（在看内容，清晰优先）。
pub const QUICK_IDLE_UP_WITHIN_US: u64 = 500_000;
/// 原尺寸关键帧比半分辨率的大几倍（千分比）。按面积是 4 倍，实测小（2026-12-05，144 场微软轨迹，
/// 640×360 → 1280×720 的办公内容）：12 条轨迹里 9 条中位 2.84–2.87 倍，一条 2.04 倍；只有一次 6.1 倍
/// （窄带上停下后补清晰的原尺寸关键帧，QP 低）。取 3 倍。
pub const UP_KEY_GROWTH_PERMILLE: u64 = 3000;
/// 画面在变和短暂停顿时升回原尺寸，链路至少要这么快：原尺寸每百万像素这么多 bit/s。
/// 关键帧送得完只说明一帧送得动；升上去以后每个变化帧都按原尺寸编。微软轨迹里 250–350 kbps 的几条
/// （720p，每百万像素 270–380 kbps）原尺寸的帧只能编到 QP 46–51，又糊又卡（见 [`QUICK_IDLE_UP_WITHIN_US`]）；
/// 0.9 Mbps 以上的几条（每百万像素 ≥ 0.98 Mbps）升上去正常。取中间：720p 约 600 kbps、1080p 约 1.35 Mbps、
/// 2880×1800 约 3.4 Mbps。停够 [`LONG_IDLE_US`] 的不看这一条（在看内容，清晰优先，变化帧的事等画面动了再说）。
pub const UP_MIN_BPS_PER_MEGAPIXEL: u64 = 650_000;
/// 关键帧的送达速度达到发出时节奏器速率的这么多（千分比），就算“被我们自己的节奏限住了”：
/// 链路至少这么快，可能快得多，不能拿它当链路速度（一个信号只表示一件事）。明显低于节奏才是链路本身的速度。
/// 起步关键帧按起步码率的节奏发（700 kbps × 1.75），30 Mbps 的链路上也只量得出约 1 Mbps，2880×1800 因此一直
/// 停在半分辨率；窄带（250–300 kbps）上量出来只有节奏的约四分之一。两边差得远，取一半。
pub const PACED_SHARE_PERMILLE: u64 = 500;
/// 关键帧至少这么多个数据报，送达速度才能说明“链路本身就这么慢”；更少的只当下限。
/// 一两个包的帧没有到达跨度可量，从发出到确认的时间主要是双方调度、等反馈，不是在链路上传输
/// （2026-12-05：CI 的调试构建里回环会话 823 字节、一个包的半分辨率关键帧 19.6 ms 才确认，算出 399 kbps，
/// 当成链路速度，起步探测随后证明链路至少 29 Mbps 也一直停在 640×360）。
/// 和 WebRTC 的带宽探测一样：至少 5 个包、发 15 ms（`bitrate_prober.cc` 的 `kMinProbePacketsSent`、`kMinProbeDurationMs`）。
pub const KEY_MEASURE_MIN_PACKETS: u64 = 5;
/// 关键帧按发出时的节奏至少要发这么久（微秒），送达速度才能说明链路慢：比这短的，等反馈、调度的十几毫秒
/// 就能让它看起来慢于节奏的一半（见 [`KEY_MEASURE_MIN_PACKETS`]）。不限速时只看包数。
pub const KEY_MEASURE_MIN_US: u64 = 15_000;

/// 编码分辨率的决定。不做 IO，时间由调用方传入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScalePolicy {
    permille: u16,
    /// 最近一个关键帧：(按什么比例编的, 字节数, 原尺寸有多少像素)。
    last_key: Option<(u16, u64, u64)>,
    /// 签收随参考链保留，切路后须另取传输证据。
    key_received: bool,
    /// 换路后由当前路径原片独立证实的服务量，只给交互停止后的回清使用。
    idle_sample: Option<(u64, Time)>,
    /// 最近一个关键帧的实测送达速度（比特每秒）：链路真实能送多快（码率估计在会话开始时
    /// 还是起始值，真实 400 kbps 的链路上会按 4 Mbps 算、过早升回原尺寸）。
    delivered_bps: Option<u64>,
    /// 当前路径见过的最小往返（微秒）。关键帧从发出到确认的时间扣掉它才是传输时间。
    min_rtt_us: Option<u64>,
    /// 最近一个关键帧发出时节奏器的速率（比特每秒）；`None` 是不限速。
    key_paced_bps: Option<u64>,
    /// 最近一次送达速度是链路本身的速度（明显慢于节奏，见 [`PACED_SHARE_PERMILLE`]），而不只是“至少这么快”。
    link_limited: bool,
    /// 独立下界已达到本关键帧的像素需求。只存该资格的截止时刻，不另估码率。
    confirmed_until: Option<Time>,
    /// 关键帧在途期间出现损失，借用后继下界时只准在静止窗口后台补清晰。
    loss_during_key: bool,
    since: Option<Time>,
    /// 画面上一次变化的时间（不是编帧的时间：窄带宽上画面在变时也会因为在途上限、降帧率而一阵子不编帧）。
    last_change: Option<Time>,
    /// 因为“帧率到底了还装不进”降下来的（[`Self::down`]）：画面停下之前不按估计升回去，免得来回切。
    held: bool,
}

impl Default for ScalePolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl ScalePolicy {
    /// 从半分辨率开始。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            permille: START_PERMILLE,
            last_key: None,
            key_received: false,
            idle_sample: None,
            delivered_bps: None,
            min_rtt_us: None,
            key_paced_bps: None,
            link_limited: false,
            confirmed_until: None,
            loss_during_key: false,
            since: None,
            last_change: None,
            held: false,
        }
    }

    /// 一直用原尺寸（不缩放的编码器，例如块编码）。
    #[must_use]
    pub const fn full() -> Self {
        Self {
            permille: FULL_PERMILLE,
            ..Self::new()
        }
    }

    /// 保留已经记录的首次变化时间，只对齐尚未编码的首幅显卡画面。
    pub(crate) fn start_native(&mut self) {
        self.permille = FULL_PERMILLE;
    }

    /// 现在的比例（千分比）。
    #[must_use]
    pub const fn permille(&self) -> u16 {
        self.permille
    }

    /// 发出了一个关键帧：按 `permille` 编的，`bytes` 字节，编出来的画面 `size`（宽, 高），
    /// 发出时节奏器的速率 `paced_bps`（`None` 是不限速）。
    pub fn on_keyframe(
        &mut self,
        permille: u16,
        bytes: u64,
        size: (u16, u16),
        paced_bps: Option<u64>,
    ) {
        let p = u64::from(permille.max(1));
        let pixels = u64::from(size.0).saturating_mul(u64::from(size.1));
        self.last_key = Some((permille, bytes, pixels.saturating_mul(1_000_000) / (p * p)));
        self.key_received = false;
        self.key_paced_bps = paced_bps;
        self.delivered_bps = None;
        self.link_limited = false;
        self.confirmed_until = None;
        self.idle_sample = None;
        self.loss_during_key = false;
    }

    /// 切路保留已发布的参考、静止起点和主动降档。旧路径上的测速不能用于升档。
    pub(crate) fn path_changed(&mut self) {
        self.min_rtt_us = None;
        self.delivered_bps = None;
        self.confirmed_until = None;
        self.idle_sample = None;
        self.key_paced_bps = None;
        self.loss_during_key = false;
        self.link_limited = false;
    }

    /// 只确认当前参考送达。跨路签收不能给出新路径的交付速度。
    pub(crate) fn acknowledge_key(&mut self) {
        self.key_received = self.last_key.is_some();
    }

    pub(crate) fn note_key_loss(&mut self) {
        self.loss_during_key = true;
    }

    /// 后继逐包下界只能回答原尺寸像素预算是否够用，不改关键帧传输耗时。
    pub(crate) fn confirm_pixels(&mut self, bps: u64, until: Time) {
        self.confirmed_until = self
            .required_bps()
            .filter(|&need| bps >= need)
            .map(|_| until);
    }

    pub(crate) fn withdraw_confirmation(&mut self) {
        self.confirmed_until = None;
        self.idle_sample = None;
    }

    /// 最近一个关键帧送到了，从发出到确认用了 `took_us`；`rtt_us` 是现在的往返估计。
    ///
    /// 发出到确认 = 传输 + 往返 + 等反馈。2026-12-05 以前没扣往返：144 场里往返占这段时间的 27–52%（中位），
    /// 小画面上更多（蜂窝链路 240×136 的关键帧送 131 ms、往返 81 ms），估出的链路速度只有实际的一半左右，
    /// 小画面和往返长的链路一直停在半分辨率。扣当前路径见过的最小往返（只扣传播；排队是这一帧自己造成的，算传输）。
    pub fn on_key_delivered(&mut self, took_us: u64, rtt_us: u64) {
        self.acknowledge_key();
        let floor = self.min_rtt_us.map_or(rtt_us, |m| m.min(rtt_us));
        self.min_rtt_us = Some(floor);
        if let Some((_, bytes, _)) = self.last_key {
            let transfer_us = took_us.saturating_sub(floor).max(1);
            let delivered = bytes.saturating_mul(8_000_000) / transfer_us;
            self.delivered_bps = Some(delivered);
            // 太小的帧量不出链路速度（见 KEY_MEASURE_MIN_PACKETS）；够大时，不限速的送达速度就是链路的，
            // 限速时还要按节奏发得够久，并且明显慢于节奏才是
            let packets = bytes.div_ceil(crate::proto::MAX_DATAGRAM as u64);
            self.link_limited = packets >= KEY_MEASURE_MIN_PACKETS
                && self.key_paced_bps.is_none_or(|paced| {
                    bytes.saturating_mul(8_000_000) / paced.max(1) >= KEY_MEASURE_MIN_US
                        && delivered.saturating_mul(1000)
                            < paced.saturating_mul(PACED_SHARE_PERMILLE)
                });
        }
    }

    /// 编下一帧之前决定比例。`rate_bps` 是当前码率估计，`key_pending` 表示还有关键帧没送到
    /// （没送到之前不知道链路真实的速度，也不能再塞一个大关键帧）。
    pub fn decide(&mut self, now: Time, rate_bps: u64, key_pending: bool) -> u16 {
        #[cfg(feature = "network-trace")]
        diag::event("scale.evaluate", TraceKey::None, || {
            format!(
                "input_bps={rate_bps} key_pending={key_pending} held={} loss_during_key={} \
                    confirmed={} full_transfer_us={:?} up_within_us={UP_WITHIN_US} \
                    before_permille={}",
                self.held,
                self.loss_during_key,
                self.confirmed(now),
                self.full_transfer_us(rate_bps, key_pending),
                self.permille,
            )
        });

        self.since.get_or_insert(now);
        if !self.held
            && self.affords_full(rate_bps, !self.loss_during_key && self.confirmed(now))
            && self
                .full_transfer_us(rate_bps, key_pending)
                .is_some_and(|t| t <= UP_WITHIN_US)
        {
            self.permille = FULL_PERMILLE;
            self.since = Some(now);
        }
        self.permille
    }

    pub(crate) fn clear_idle_sample(&mut self) {
        self.idle_sample = None;
    }

    pub(crate) fn note_idle_sample(&mut self, paid: u64, until: Time) {
        self.idle_sample = (self.key_received
            && self.delivered_bps.is_none()
            && self.permille < FULL_PERMILLE
            && !self.held
            && self.meets_pixel_budget(paid))
        .then_some((paid, until));
    }

    pub(crate) fn resume_idle(&mut self, now: Time, rate: u64) -> bool {
        let Some((paid, until)) = self.idle_sample else {
            return false;
        };
        if now > until || self.held || self.permille >= FULL_PERMILLE {
            self.clear_idle_sample();
            return false;
        }
        if self
            .last_change
            .is_none_or(|t| now.since(t) < IDLE_AFTER_US)
            || !self.meets_pixel_budget(rate.min(paid))
            || self
                .transfer_with_probe(rate, false, Some(paid))
                .is_none_or(|t| t > QUICK_IDLE_UP_WITHIN_US)
        {
            return false;
        }
        self.clear_idle_sample();
        self.permille = FULL_PERMILLE;
        self.since = Some(now);
        true
    }

    /// 跨路签收保留内容尺寸。重新证明链路需要完整送达与估计原图等量的有效载荷。
    pub(crate) fn route_goal(&self, now: Time) -> Option<MotionTarget> {
        let (scale, key, _) = self.last_key?;
        (self.key_received
            && self.delivered_bps.is_none()
            && !self.held
            && self.permille == scale
            && scale < FULL_PERMILLE
            && key != 0)
            .then_some(MotionTarget {
                bytes: key.saturating_mul(UP_KEY_GROWTH_PERMILLE) / 1000,
                min_bps: self.required_bps()?,
                now,
            })
    }

    /// 有当路关键帧测速时仍要求每帧不小于小图关键帧。跨路连续窗口按实付总量核对。
    /// 两者总量均须覆盖预计原尺寸载荷，
    /// 按第一帧发布至最后一帧确认的总时间收费，包含排队、帧间空闲和回程。
    pub(crate) fn restore_from_motion(
        &mut self,
        now: Time,
        rate_bps: u64,
        smallest: u64,
        total: u64,
        elapsed_us: u64,
    ) -> bool {
        let Some((scale, key, _)) = self.last_key else {
            return false;
        };
        if self.held
            || !self.key_received
            || self.permille >= FULL_PERMILLE
            || self.permille != scale
            || key == 0
            || smallest == 0
            || (self.route_goal(now).is_none() && smallest < key)
            || elapsed_us == 0
            || elapsed_us > UP_WITHIN_US
        {
            return false;
        }
        let full = key.saturating_mul(UP_KEY_GROWTH_PERMILLE) / 1000;
        let delivered = total.saturating_mul(8_000_000) / elapsed_us;
        if total < full
            || full.saturating_mul(8_000_000) > rate_bps.saturating_mul(UP_WITHIN_US)
            || !self.meets_pixel_budget(rate_bps.min(delivered))
        {
            return false;
        }
        self.permille = FULL_PERMILLE;
        self.since = Some(now);
        true
    }

    /// 后继原件全部签收后核对原尺寸预算。首图被节奏限速时可以按比例推算。
    /// 若首图确实遇到瓶颈，只有实发体积已覆盖整张原尺寸关键帧的办公运动帧
    /// 才能提供新的交付证据。两者都不改写容量、历史测量和主动降档保护。
    pub(crate) fn restore_after_delivery(
        &mut self,
        now: Time,
        rate_bps: u64,
        bytes: u64,
        elapsed_us: u64,
        motion_bps: Option<u64>,
    ) -> bool {
        let Some((_, key_bytes, _)) = self.last_key else {
            return false;
        };
        if self.held || key_bytes == 0 || bytes < key_bytes || elapsed_us == 0 {
            return false;
        }
        let full_bytes = key_bytes.saturating_mul(UP_KEY_GROWTH_PERMILLE) / 1000;
        if full_bytes.saturating_mul(8_000_000) > rate_bps.saturating_mul(UP_WITHIN_US) {
            return false;
        }
        if motion_bps.is_some_and(|service| {
            self.meets_pixel_budget(service)
                && self.restore_from_motion(now, rate_bps, bytes, bytes, elapsed_us)
        }) {
            return true;
        }
        let Some(predicted_us) = self.full_transfer_us(rate_bps, false) else {
            return false;
        };
        let paced = !self.loss_during_key
            && !self.link_limited
            && key_bytes.div_ceil(crate::proto::MAX_DATAGRAM as u64) >= KEY_MEASURE_MIN_PACKETS
            && self.key_paced_bps.is_some_and(|pace| {
                key_bytes.saturating_mul(8_000_000) / pace.max(1) >= KEY_MEASURE_MIN_US
            })
            && self.affords_full(rate_bps, false)
            && predicted_us > UP_WITHIN_US
            && elapsed_us.saturating_mul(UP_KEY_GROWTH_PERMILLE) <= UP_WITHIN_US * 1000;
        if !paced {
            return false;
        }
        self.permille = FULL_PERMILLE;
        self.since = Some(now);
        true
    }

    /// 采集到的画面变了。
    pub fn on_change(&mut self, now: Time) {
        self.last_change = Some(now);
    }

    /// 画面停下时调用（例如每次收到反馈）：停够了、原尺寸关键帧也送得完，就升回原尺寸。
    /// 返回真表示要编一帧（调用方让编码器出原尺寸的关键帧）。
    pub fn on_idle(&mut self, now: Time, rate_bps: u64, key_pending: bool) -> bool {
        self.on_idle_with_receipt(now, rate_bps, key_pending, None)
    }

    /// 在原码率和静止条件下，允许这次确认的实际传输反证小关键帧的耗时推算。
    /// 收据只用一次，不改容量估计、丢包判断或下一帧的预算。
    pub(crate) fn on_idle_with_receipt(
        &mut self,
        now: Time,
        rate_bps: u64,
        key_pending: bool,
        receipt: Option<(u64, u64)>,
    ) -> bool {
        self.try_idle(now, rate_bps, key_pending, receipt, None)
    }

    // 仅在长静止时使用刚刚确认的同路径、同组探测。既不改写旧帧的交付率，
    // 也不允许借此跳过当前尺寸关键帧的签收或提高运动中的码率。
    pub(crate) fn idle_probe(
        &mut self,
        now: Time,
        rate_bps: u64,
        key_pending: bool,
        bps: u64,
    ) -> bool {
        self.try_idle(now, rate_bps, key_pending, None, Some(bps))
    }

    fn try_idle(
        &mut self,
        now: Time,
        rate_bps: u64,
        key_pending: bool,
        receipt: Option<(u64, u64)>,
        probe: Option<u64>,
    ) -> bool {
        let still = self.last_change.map(|t| now.since(t));
        let long = still.is_some_and(|t| t >= LONG_IDLE_US);
        let within = if long {
            IDLE_UP_WITHIN_US
        } else {
            QUICK_IDLE_UP_WITHIN_US
        };
        if still.is_some_and(|t| t >= IDLE_AFTER_US)
            && (long || self.affords_full(rate_bps, self.confirmed(now)))
            && self
                .transfer_with_probe(rate_bps, key_pending, probe.filter(|_| long))
                .is_some_and(|t| t <= within || self.recent_frame_fits(receipt))
        {
            self.permille = FULL_PERMILLE;
            self.since = Some(now);
            self.held = false;
            return true;
        }
        false
    }

    /// 最后手段：帧率已经降到最低、画面还是装不进预算，原尺寸降到 [`START_PERMILLE`]（CLAUDE.md：
    /// 降级顺序画质 → 帧率 → 分辨率，降分辨率是最后手段、先接后断——接收端一直显示旧画面，
    /// 新尺寸的关键帧到了才换）。画面停下后由 [`Self::on_idle`] 升回原尺寸、补清晰。
    /// 返回是否真的降了（已经不是原尺寸时不再降）。
    pub fn down(&mut self, now: Time) -> bool {
        if self.permille < FULL_PERMILLE {
            return false;
        }
        self.permille = START_PERMILLE;
        self.since = Some(now);
        self.held = true;
        true
    }

    /// 首个关键帧不足五包时，等 ACK 的时间可能远大于传输时间。只有后续
    /// 同等或更大的画面连同排队、往返和反馈都在短暂停顿期限内完成才采信。
    fn recent_frame_fits(&self, receipt: Option<(u64, u64)>) -> bool {
        let (Some((_, bytes, _)), Some((sent, elapsed))) = (self.last_key, receipt) else {
            return false;
        };
        !self.held
            && bytes > 0
            && bytes.div_ceil(crate::proto::MAX_DATAGRAM as u64) < KEY_MEASURE_MIN_PACKETS
            && sent >= bytes.saturating_mul(UP_KEY_GROWTH_PERMILLE) / 1000
            && (1..=QUICK_IDLE_UP_WITHIN_US).contains(&elapsed)
    }

    /// 推算按原尺寸出关键帧要传多久（微秒）。已经是原尺寸、有关键帧没送到、还没有这个比例的关键帧时为 `None`。
    fn full_transfer_us(&self, rate_bps: u64, key_pending: bool) -> Option<u64> {
        self.transfer_with_probe(rate_bps, key_pending, None)
    }

    fn transfer_with_probe(
        &self,
        rate_bps: u64,
        key_pending: bool,
        probe: Option<u64>,
    ) -> Option<u64> {
        if self.permille >= FULL_PERMILLE || key_pending || !self.key_received {
            return None;
        }
        let (_, bytes, _) = self.last_key.filter(|(p, _, _)| *p == self.permille)?;
        // 跨路签收后，静止回清可以使用同路已核验的原片或探测结果。
        let delivered = self.delivered_bps.max(probe).filter(|&bps| bps > 0)?;
        let full_bytes = bytes.saturating_mul(UP_KEY_GROWTH_PERMILLE) / 1000;
        Some(full_bytes.saturating_mul(8_000_000) / rate_bps.min(delivered).max(1))
    }

    fn confirmed(&self, now: Time) -> bool {
        self.confirmed_until.is_some_and(|until| now <= until)
    }

    fn required_bps(&self) -> Option<u64> {
        let (_, _, pixels) = self.last_key.filter(|(p, _, _)| *p == self.permille)?;
        Some(pixels.saturating_mul(UP_MIN_BPS_PER_MEGAPIXEL) / 1_000_000)
    }

    fn meets_pixel_budget(&self, measured_bps: u64) -> bool {
        self.required_bps().is_some_and(|need| measured_bps >= need)
    }

    /// 链路撑得住原尺寸的变化帧（[`UP_MIN_BPS_PER_MEGAPIXEL`]）。看码率估计；实测送达速度是链路本身的速度时
    /// 再和它取小的（被节奏限住的送达速度只说明“至少这么快”，见 [`PACED_SHARE_PERMILLE`]）。
    /// 还没有这个比例的关键帧、没测出送达速度时为假。
    fn affords_full(&self, rate_bps: u64, confirmed: bool) -> bool {
        let (Some(need), Some(delivered)) = (self.required_bps(), self.delivered_bps) else {
            return false;
        };
        let capacity = if self.link_limited && !confirmed {
            rate_bps.min(delivered)
        } else {
            rate_bps
        };
        capacity >= need
    }
}

/// 把 `size` 等比缩小到放得进 `view`（不放大）；缩小时取偶数，至少 16×16。`view` 为 `None` 时不变。
#[must_use]
pub fn fit(size: (u16, u16), view: Option<(u16, u16)>) -> (u16, u16) {
    let Some((vw, vh)) = view.filter(|(w, h)| *w > 0 && *h > 0) else {
        return size;
    };
    let (w, h) = (u32::from(size.0), u32::from(size.1));
    if w <= u32::from(vw) && h <= u32::from(vh) {
        return size;
    }
    // 按更紧的那一边缩：那一边正好等于窗口，另一边等比
    let (nw, nh) = if w * u32::from(vh) >= h * u32::from(vw) {
        (u32::from(vw), h * u32::from(vw) / w.max(1))
    } else {
        (w * u32::from(vh) / h.max(1), u32::from(vh))
    };
    let even = |v: u32, max: u16| u16::try_from((v & !1).max(16)).unwrap_or(max).min(max);
    (even(nw, size.0), even(nh, size.1))
}

/// 编码尺寸。默认按原尺寸（业内主流：按被控端原分辨率传，控制端显卡缩放到窗口，文字最清楚，
/// 见 `docs/research/K-pipeline.md` P15）；网络不够、按比例缩小时（最后手段）再等比缩到放得进控制端窗口：
/// 窗口里看不到的像素不必传。
#[must_use]
pub fn encode_size(native: (u16, u16), permille: u16, view: Option<(u16, u16)>) -> (u16, u16) {
    crate::policy::presentation::Resolution::Adaptive.size(native, permille, view)
}

/// 宽高取偶数（4:2:0 的 NV12 要求），至少 2×2。显卡采集按这个尺寸要画面。
#[must_use]
pub const fn even_size(size: (u16, u16)) -> (u16, u16) {
    (even(size.0), even(size.1))
}

const fn even(v: u16) -> u16 {
    if v < 2 {
        2
    } else {
        v & !1
    }
}

/// 按比例算编码尺寸：缩小时取偶数（H.264 的 4:2:0 要求），至少 16×16，不超过原尺寸；原尺寸不变。
#[must_use]
pub fn scaled_size(width: u16, height: u16, permille: u16) -> (u16, u16) {
    // 原尺寸不动（奇数尺寸由编码器自己补齐，帧头照样写原尺寸）
    if permille >= FULL_PERMILLE {
        return (width, height);
    }
    let one = |v: u16| {
        let scaled = u32::from(v) * u32::from(permille.min(FULL_PERMILLE)) / 1000;
        let even = scaled & !1;
        u16::try_from(even.max(16)).unwrap_or(v).min(v)
    };
    (one(width), one(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 720p 的半分辨率：原尺寸 0.92 百万像素，变化时要约 600 kbps。
    const HALF_720P: (u16, u16) = (640, 360);

    #[test]
    fn migration_idle_receipt_expires_and_never_approves_live_motion() {
        let mut p = ScalePolicy::new();
        p.on_change(Time::ZERO);
        p.on_keyframe(START_PERMILLE, 7271, HALF_720P, Some(1_750_000));
        p.path_changed();
        p.acknowledge_key();
        let at = Time(IDLE_AFTER_US);
        p.note_idle_sample(599_039, at);
        assert!(!p.resume_idle(at, 8_000_000));
        p.note_idle_sample(1_050_000, at);
        assert!(!p.resume_idle(at.plus(1), 8_000_000));
        p.note_idle_sample(1_050_000, at);
        assert!(!p.resume_idle(Time(IDLE_AFTER_US - 1), 8_000_000));
        assert_eq!(p.decide(at, 8_000_000, false), START_PERMILLE);
        assert!(!p.resume_idle(at, 500_000));
        p.path_changed();
        assert!(!p.resume_idle(at, 8_000_000));
        p.note_idle_sample(1_050_000, at);
        assert!(p.resume_idle(at, 8_000_000));
        assert_eq!(p.permille(), FULL_PERMILLE);
    }

    #[test]
    fn route_change_keeps_geometry_but_needs_new_delivery_evidence() {
        let mut p = ScalePolicy::new();
        p.on_change(Time::ZERO);
        p.on_keyframe(START_PERMILLE, 7_200, HALF_720P, Some(1_750_000));
        p.on_key_delivered(1_010_000, 10_000);
        p.confirm_pixels(8_000_000, Time(5_000_000));
        p.note_key_loss();
        assert!(p.link_limited && p.confirmed(Time(2_000_000)));
        let key = p.last_key;
        p.path_changed();
        assert_eq!(p.last_key, key);
        assert!(p.key_received);
        assert_eq!(p.delivered_bps, None);
        assert_eq!(p.min_rtt_us, None);
        assert_eq!(p.key_paced_bps, None);
        assert_eq!(p.confirmed_until, None);
        assert!(!p.loss_during_key && !p.link_limited);
        let now = Time(LONG_IDLE_US);
        assert_eq!(p.decide(now, 8_000_000, false), START_PERMILLE);
        assert!(!p.on_idle(now, 8_000_000, false));
        assert!(!p.restore_after_delivery(now, 8_000_000, 21_600, 100_000, None));
        assert!(!p.restore_from_motion(now, 599_039, 7_200, 48_672, 650_000));
        assert!(!p.restore_from_motion(now, 599_040, 7_200, 48_671, 650_000));
        assert!(p.restore_from_motion(now, 599_040, 7_200, 48_672, 650_000));
        assert_eq!(p.permille(), FULL_PERMILLE);
        p.path_changed();
        assert_eq!(p.permille(), FULL_PERMILLE);
    }

    #[test]
    fn crossing_ack_is_required_but_cannot_price_the_route() {
        let mut p = ScalePolicy::new();
        p.on_change(Time::ZERO);
        p.on_keyframe(START_PERMILLE, 7_200, HALF_720P, Some(1_750_000));
        p.path_changed();
        let t = Time(LONG_IDLE_US);
        assert!(!p.idle_probe(t, 8_000_000, false, 8_000_000));
        assert!(!p.restore_after_delivery(t, 8_000_000, 21_600, 100_000, Some(8_000_000)));
        p.acknowledge_key();
        assert_eq!(p.delivered_bps, None);
        assert_eq!(p.decide(t, 8_000_000, false), START_PERMILLE);
        assert!(!p.restore_after_delivery(t, 8_000_000, 21_599, 100_000, Some(8_000_000)));
        assert!(!p.restore_after_delivery(t, 8_000_000, 21_600, 100_000, Some(599_039)));
        assert!(p.restore_after_delivery(t, 8_000_000, 21_600, 100_000, Some(599_040)));
    }

    #[test]
    fn new_path_probe_requires_long_idle_and_respects_downshift() {
        let mut p = ScalePolicy::full();
        assert!(p.down(Time::ZERO));
        p.on_change(Time::ZERO);
        p.on_keyframe(START_PERMILLE, 100_000, HALF_720P, None);
        p.on_key_delivered(300_000, 10_000);
        p.path_changed();
        assert!(p.held);
        assert!(!p.restore_from_motion(Time(800_000), 8_000_000, 100_000, 300_000, 500_000));
        assert!(!p.idle_probe(Time(LONG_IDLE_US - 1), 8_000_000, false, 8_000_000));
        let t = Time(LONG_IDLE_US);
        assert!(!p.on_idle(t, 8_000_000, false));
        assert!(!p.idle_probe(t, 8_000_000, true, 8_000_000));
        assert!(!p.idle_probe(t, 8_000_000, false, 0));
        assert!(!p.idle_probe(t, 8_000_000, false, 400_000));
        assert!(!p.idle_probe(t, 400_000, false, 8_000_000));
        assert!(p.idle_probe(t, 8_000_000, false, 480_000));
        assert_eq!(p.permille(), FULL_PERMILLE);
        assert!(!p.held);
        p.on_keyframe(FULL_PERMILLE, 300_000, (1280, 720), None);
        assert!(!p.key_received);
        p.on_key_delivered(400_000, 100_000);
        assert_eq!(p.min_rtt_us, Some(100_000));
        assert_eq!(p.delivered_bps, Some(8_000_000));
    }

    #[test]
    fn idle_probe_can_supersede_an_old_slow_key_after_delivery() {
        let mut p = ScalePolicy::new();
        let t = Time(LONG_IDLE_US + 1);
        p.on_change(Time::ZERO);
        p.on_keyframe(START_PERMILLE, 100_000, HALF_720P, None);
        assert!(!p.idle_probe(t, 8_000_000, false, 8_000_000));
        p.on_key_delivered(2_010_000, 10_000);
        assert!(!p.on_idle(t, 8_000_000, false));
        assert!(!p.idle_probe(t, 8_000_000, true, 8_000_000));
        assert!(!p.idle_probe(t, 100_000, false, 8_000_000));
        assert!(p.idle_probe(t, 8_000_000, false, 8_000_000));
        assert_eq!(p.permille(), FULL_PERMILLE);
    }

    #[test]
    fn round_trip_is_not_counted_as_transfer() {
        // 蜂窝链路上的小画面（e2e 调试构建，2026-12-05 实测）：240×136 的关键帧 16.8 KB，送 131 ms，往返 81 ms
        let mut p = ScalePolicy::new();
        p.on_change(Time(0));
        p.on_keyframe(START_PERMILLE, 16_800, (240, 136), None);
        p.on_key_delivered(212_000, 81_000);
        // 扣掉往返约 1 Mbps：原尺寸约 50 KB 要 0.39 秒，升（不扣是 0.63 Mbps、0.64 秒，卡在边上）
        assert_eq!(p.decide(Time(300_000), 2_000_000, false), FULL_PERMILLE);
        // 往返只按见过的最小值扣：后来排队变长的往返不多扣
        let mut q = ScalePolicy::new();
        q.on_keyframe(START_PERMILLE, 16_800, (240, 136), None);
        q.on_key_delivered(212_000, 81_000);
        q.on_keyframe(START_PERMILLE, 16_800, (240, 136), None);
        q.on_key_delivered(212_000, 200_000);
        assert_eq!(q.delivered_bps, p.delivered_bps);
        // 确认比最小往返还快（反馈时刻凑巧）：按 1 微秒算，由码率估计封顶
        let mut r = ScalePolicy::new();
        r.on_keyframe(START_PERMILLE, 1_000, (240, 136), None);
        r.on_key_delivered(50_000, 81_000);
        assert_eq!(r.delivered_bps, Some(8_000_000_000));
    }

    #[test]
    fn narrow_link_stays_half_while_busy() {
        // 微软轨迹 ms-09261（约 300 kbps）开头：720p 的半分辨率关键帧 5.2 KB，按起步码率的节奏（700 kbps × 1.75）发，
        // 发出到确认 188 ms，往返 51 ms：送达约 300 kbps，远慢于节奏，是链路本身的速度
        let mut p = ScalePolicy::new();
        p.on_change(Time(0));
        p.on_keyframe(START_PERMILLE, 5_153, HALF_720P, Some(1_225_000));
        p.on_key_delivered(187_790, 51_000);
        // 这一帧送得动（原尺寸约 15 KB，0.41 秒），但 300 kbps 撑不住原尺寸的变化帧（要约 600 kbps）
        assert_eq!(p.decide(Time(200_000), 700_000, false), START_PERMILLE);
        assert!(!p.on_idle(Time(700_000), 700_000, false), "短暂停顿也不升");
        // 停够 3 秒（在看内容）：清晰优先，升
        assert!(p.on_idle(Time(LONG_IDLE_US), 700_000, false));
        assert_eq!(p.permille(), FULL_PERMILLE);
    }

    #[test]
    fn a_key_held_back_by_our_own_pacing_does_not_cap_the_link() {
        // 2880×1800、30 Mbps：起步关键帧 14.5 KB 按起步码率的节奏（1.225 Mbps）发，送达约 1.05 Mbps——
        // 是节奏的八成多，只说明链路至少这么快
        let mut p = ScalePolicy::new();
        p.on_change(Time(0));
        p.on_keyframe(START_PERMILLE, 14_491, (1440, 900), Some(1_225_000));
        p.on_key_delivered(140_000, 30_000);
        // 码率估计还是起步值：撑不住原尺寸（约 3.4 Mbps），不升
        assert_eq!(p.decide(Time(100_000), 700_000, false), START_PERMILLE);
        // 起步探测之后码率 21 Mbps：升（以前拿 1.05 Mbps 当链路速度，一直停在半分辨率）
        assert_eq!(p.decide(Time(700_000), 21_000_000, false), FULL_PERMILLE);
        // 同样的送达速度，节奏是它的四倍多：是链路本身的速度，码率估计再高也不升
        let mut q = ScalePolicy::new();
        q.on_change(Time(0));
        q.on_keyframe(START_PERMILLE, 14_491, (1440, 900), Some(5_000_000));
        q.on_key_delivered(140_000, 30_000);
        assert_eq!(q.decide(Time(700_000), 21_000_000, false), START_PERMILLE);
    }

    #[test]
    fn motion_run_requires_current_pixels_full_volume_and_service_time() {
        let mut p = ScalePolicy::new();
        p.on_keyframe(START_PERMILLE, 7_200, (640, 360), Some(1_750_000));
        let at = Time(2_000_000);
        let cost = |p: &mut ScalePolicy, bps, min, bytes, elapsed| {
            p.restore_from_motion(at, bps, min, bytes, elapsed)
        };
        assert!(!cost(&mut p, 599_040, 7_200, 48_672, 650_000));
        p.on_key_delivered(1_010_000, 100_000);
        p.held = true;
        assert!(!cost(&mut p, 599_040, 7_200, 48_672, 650_000));
        p.held = false;
        assert!(!cost(&mut p, 599_040, 7_199, 48_672, 650_000));
        assert!(!cost(&mut p, 599_040, 7_200, 21_599, 100_000));
        assert!(!cost(&mut p, 599_040, 7_200, 48_671, 650_000));
        assert!(!cost(&mut p, 599_039, 7_200, 48_672, 650_000));
        assert!(!cost(&mut p, 599_040, 7_200, 48_673, 650_001));
        assert!(!cost(&mut p, 599_040, 7_200, 48_672, 0));
        assert!(cost(&mut p, 599_040, 7_200, 48_672, 650_000));
        assert_eq!(p.permille(), FULL_PERMILLE);
    }

    #[test]
    fn only_a_full_current_delivery_can_replace_stale_key_service() {
        let mut p = ScalePolicy::new();
        let at = Time(9_330_722);
        let key = |p: &mut ScalePolicy| {
            p.on_keyframe(START_PERMILLE, 7_267, (640, 360), Some(1_750_000));
            p.note_key_loss();
        };
        key(&mut p);
        let link = Some(8_000_000);
        assert!(!p.restore_after_delivery(at, 5_700_000, 23_666, 126_152, link));
        p.on_key_delivered(1_008_305, 100_000);
        assert!(p.link_limited);
        assert_eq!(p.decide(at, 5_700_000, false), START_PERMILLE);
        assert!(!p.restore_after_delivery(at, 5_700_000, 23_666, 126_152, None));
        assert!(!p.restore_after_delivery(at, 5_700_000, 21_800, 126_152, link));
        assert!(!p.restore_after_delivery(at, 5_700_000, 23_666, 126_152, Some(150_000)));
        assert!(!p.restore_after_delivery(at, 150_000, 23_666, 126_152, link));
        assert!(!p.restore_after_delivery(at, 5_700_000, 23_666, 350_000, link));
        assert!(!p.restore_after_delivery(at, 5_700_000, 23_666, 0, link));
        assert!(p.restore_after_delivery(at, 5_700_000, 23_666, 126_152, link));
        assert_eq!(p.permille(), FULL_PERMILLE);
        assert!(!p.restore_after_delivery(at, 5_700_000, 23_666, 126_152, link));
        assert!(p.down(at));
        key(&mut p);
        p.on_key_delivered(1_008_305, 100_000);
        assert!(!p.restore_after_delivery(at, 5_700_000, 23_666, 126_152, link));
    }

    #[test]
    fn paced_key_recheck_respects_link_pixel_and_downgrade_limits() {
        let sample = |pace| {
            let mut p = ScalePolicy::new();
            p.on_keyframe(START_PERMILLE, 40_000, (1280, 720), pace);
            p.on_key_delivered(260_000, 30_000);
            p
        };
        let at = Time(365_000);
        for mut p in [sample(None), sample(Some(8_000_000))] {
            assert!(!p.restore_after_delivery(at, 15_000_000, 42_000, 65_000, None));
        }
        let mut p = sample(Some(1_750_000));
        assert!(!p.restore_after_delivery(at, 2_000_000, 42_000, 65_000, None));
        assert!(p.restore_after_delivery(at, 15_000_000, 42_000, 65_000, None));
        assert!(p.down(at));
        p.on_keyframe(START_PERMILLE, 40_000, (1280, 720), Some(1_750_000));
        p.on_key_delivered(260_000, 30_000);
        assert!(!p.restore_after_delivery(at.plus(400_000), 15_000_000, 42_000, 65_000, None));
    }

    #[test]
    fn a_key_too_small_to_measure_does_not_cap_the_link() {
        // CI 调试构建的回环会话（2026-12-05）：一个包的关键帧 823 字节，按 1.75 Mbps 的节奏发，
        // 调度和等反馈让它 19.6 ms 才确认（往返 3.1 ms），算出 399 kbps——不到节奏的一半，但这不是链路的速度
        let mut p = ScalePolicy::new();
        p.on_change(Time(0));
        p.on_keyframe(START_PERMILLE, 823, HALF_720P, Some(1_750_000));
        p.on_key_delivered(19_600, 3_100);
        assert_eq!(p.decide(Time(200_000), 700_000, false), FULL_PERMILLE);
        // 5 个包，但节奏快、几毫秒就发完：照样是等反馈占了大头，不算链路慢
        let mut q = ScalePolicy::new();
        q.on_change(Time(0));
        q.on_keyframe(START_PERMILLE, 5_153, (1440, 900), Some(30_000_000));
        q.on_key_delivered(23_100, 3_100);
        assert_eq!(q.decide(Time(200_000), 21_000_000, false), FULL_PERMILLE);
        // 同样 5 个包、按起步节奏要发 23 ms：送达只有 399 kbps，是链路本身的速度（另见 narrow_link_stays_half_while_busy）
        let mut r = ScalePolicy::new();
        r.on_change(Time(0));
        r.on_keyframe(START_PERMILLE, 5_153, HALF_720P, Some(1_750_000));
        r.on_key_delivered(3_100 + 5_153 * 8_000_000 / 399_000, 3_100);
        assert_eq!(r.decide(Time(200_000), 700_000, false), START_PERMILLE);
    }

    #[test]
    fn starts_at_half_and_goes_up_when_a_full_keyframe_fits() {
        let mut p = ScalePolicy::new();
        assert_eq!(p.decide(Time(0), 4_000_000, false), START_PERMILLE);
        // 半分辨率关键帧 30 KB 还没送到：不动
        p.on_keyframe(START_PERMILLE, 30_000, HALF_720P, None);
        assert_eq!(p.decide(Time(100_000), 4_000_000, true), START_PERMILLE);
        assert_eq!(
            p.decide(Time(100_000), 4_000_000, false),
            START_PERMILLE,
            "还没测出链路速度"
        );
        // 送了 0.6 秒（约 400 kbps）：码率估计还是 4 Mbps 也不升（原尺寸约 90 KB 要 1.8 秒）
        p.on_key_delivered(600_000, 0);
        assert_eq!(p.decide(Time(700_000), 4_000_000, false), START_PERMILLE);
        // 码率估计 400 kbps 也一样
        assert_eq!(p.decide(Time(700_000), 400_000, false), START_PERMILLE);
        // 送得快（60 ms，4 Mbps）：0.18 秒，升
        p.on_key_delivered(60_000, 0);
        assert_eq!(p.decide(Time(800_000), 4_000_000, false), FULL_PERMILLE);
        // 升上去之后不再降
        assert_eq!(p.decide(Time(900_000), 100_000, false), FULL_PERMILLE);
        assert_eq!(p.permille(), FULL_PERMILLE);
    }

    #[test]
    fn needs_a_keyframe_at_the_current_scale() {
        let mut p = ScalePolicy::default();
        assert_eq!(
            p.decide(Time(0), 50_000_000, false),
            START_PERMILLE,
            "还没有关键帧"
        );
        p.on_keyframe(FULL_PERMILLE, 100, (1280, 720), None);
        p.on_key_delivered(1, 0);
        assert_eq!(
            p.decide(Time(1), 50_000_000, false),
            START_PERMILLE,
            "不是这个比例的"
        );
        assert_eq!(ScalePolicy::full().permille(), FULL_PERMILLE);
        let mut q = ScalePolicy::new();
        q.on_key_delivered(1_000, 0);
        assert_eq!(
            q.decide(Time(0), 50_000_000, false),
            START_PERMILLE,
            "没有关键帧时的确认不算"
        );
    }

    #[test]
    fn goes_up_after_the_screen_stays_still() {
        let mut p = ScalePolicy::new();
        assert!(!p.on_idle(Time(0), 400_000, false), "还没有画面");
        p.on_change(Time(0));
        p.decide(Time(0), 400_000, false);
        p.on_keyframe(START_PERMILLE, 30_000, HALF_720P, None);
        p.on_key_delivered(600_000, 0);
        // 400 kbps：原尺寸 90 KB 要 1.8 秒，画面在变时不升
        assert_eq!(p.decide(Time(100_000), 400_000, false), START_PERMILLE);
        assert!(!p.on_idle(Time(300_000), 400_000, false), "停得还不够久");
        assert!(!p.on_idle(Time(700_000), 400_000, true), "关键帧还没送到");
        // 短暂停顿：要 1.8 秒的关键帧不升（接着操作的帧会排在它后面），0.5 秒内送得完的才升
        assert!(!p.on_idle(Time(700_000), 400_000, false), "短暂停顿");
        let mut slow = p.clone();
        slow.on_key_delivered(200_000, 0);
        assert!(
            !slow.on_idle(Time(700_000), 1_000_000, false),
            "0.72 秒才送得完：不升"
        );
        let mut quick = p.clone();
        quick.on_key_delivered(100_000, 0);
        assert!(
            quick.on_idle(Time(700_000), 2_500_000, false),
            "0.3 秒送得完"
        );
        // 停够 3 秒（在看内容）：5 秒内送得完就升；7.2 秒的不升
        assert!(
            !p.on_idle(Time(LONG_IDLE_US), 100_000, false),
            "7.2 秒送不完"
        );
        assert!(p.on_idle(Time(LONG_IDLE_US), 400_000, false));
        assert_eq!(p.permille(), FULL_PERMILLE);
        assert!(!p.on_idle(Time(4_000_000), 400_000, false), "已经是原尺寸");
    }

    #[test]
    fn last_resort_down_holds_until_the_screen_stops() {
        let mut p = ScalePolicy::full();
        assert!(p.down(Time(0)));
        assert_eq!(p.permille(), START_PERMILLE);
        assert!(!p.down(Time(1)), "已经降过了");
        // 画面还在变：哪怕估计原尺寸关键帧送得完，也不按估计升回去（免得来回切）
        p.on_keyframe(START_PERMILLE, 1_000, HALF_720P, None);
        p.on_key_delivered(10_000, 0);
        p.on_change(Time(10_000));
        assert_eq!(p.decide(Time(20_000), 10_000_000, false), START_PERMILLE);
        // 画面停下：升回原尺寸，之后照常
        assert!(p.on_idle(Time(600_000), 10_000_000, false));
        assert_eq!(p.permille(), FULL_PERMILLE);
        assert!(p.down(Time(700_000)));
    }

    #[test]
    fn fits_inside_the_view() {
        // Retina 屏 2880×1800，控制端窗口 1440×900：编 1440×900
        assert_eq!(fit((2880, 1800), Some((1440, 900))), (1440, 900));
        // 窗口比例不同：按更紧的一边
        assert_eq!(fit((1920, 1080), Some((1000, 1000))), (1000, 562));
        assert_eq!(fit((1920, 1080), Some((2000, 540))), (960, 540), "高度更紧");
        // 窗口比画面大、不限：不变
        assert_eq!(fit((1280, 720), Some((2560, 1440))), (1280, 720));
        assert_eq!(fit((1280, 720), None), (1280, 720));
        assert_eq!(fit((1280, 720), Some((0, 0))), (1280, 720));
        // 原尺寸不看窗口；缩小时再放进窗口
        assert_eq!(
            encode_size((2880, 1800), 1000, Some((1944, 1170))),
            (2880, 1800)
        );
        assert_eq!(
            encode_size((2880, 1800), 500, Some((1944, 1170))),
            (1440, 900)
        );
        assert_eq!(
            encode_size((2880, 1800), 800, Some((1944, 1170))),
            (1872, 1170)
        );
        assert_eq!(encode_size((1366, 767), 1000, None), (1366, 767));
        assert_eq!(even_size((1367, 767)), (1366, 766));
        assert_eq!(even_size((1, 0)), (2, 2));
    }

    #[test]
    fn scaled_sizes_are_even_and_bounded() {
        assert_eq!(scaled_size(1280, 720, 500), (640, 360));
        assert_eq!(scaled_size(2241, 1401, 500), (1120, 700));
        assert_eq!(scaled_size(1280, 720, 1000), (1280, 720));
        assert_eq!(scaled_size(1280, 720, 2000), (1280, 720));
        assert_eq!(scaled_size(33, 17, 1000), (33, 17), "原尺寸是奇数也不动");
        assert_eq!(scaled_size(20, 10, 100), (16, 10), "至少 16，不超过原尺寸");
    }
}
