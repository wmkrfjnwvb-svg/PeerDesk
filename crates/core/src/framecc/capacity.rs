//! 单条路径的容量估计。输入为已判定的样本（字节每秒），输出为容量（比特每秒）。
//! 调用方负责按实际反馈顺序提交样本，决定编码预算和节奏。

/// 容量样本的平滑权重（‰）。
const SMOOTH_PERMILLE: u64 = 300;
/// 容量样本低于估计的这个比例（‰）才计入连续下降。
pub(super) const DROP_PERMILLE: u64 = 700;
/// 连着这么多个容量样本明显低于估计才直接降到样本（链路真的变窄了不慢慢跟）。
const JUMP_AFTER: u32 = 3;
/// 一帧被拉长（收包跨度 − 发送跨度）这么久（微秒）以上，容量样本直接采用；短一些的按比例加权（至少
/// [`SMOOTH_PERMILLE`]）。
///
/// 一个样本该信多少看证据，不看它是第几个。排队的抖动（别人的流量一阵一阵进队列、Wi-Fi 重传）只能把一帧拉长
/// 一个队列的深度：局域网复刻里别人的 TCP 把一个 4 KB 的小帧拉长 45 ms，算出 734 kbps，链路其实有 25 Mbps
/// 的一半。链路真的变窄时拉长随帧的大小增长：e2e `real-drop` 里 30 → 3 Mbps 后切窗口的 150 KB 大帧拉长四百多毫秒。
/// 200 ms 是家用路由器常见的排队深度上沿，抖动解释不了更长的拉长。
const DECISIVE_STRETCH_US: u64 = 200_000;
/// 一个下界样本最多把估计往上推到这个比例（‰）。
const RAISE_MAX_PERMILLE: u64 = 1_500;

/// 由一帧或一组探测包得到的测量结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sample {
    /// 收得比发得慢：瓶颈在限速，收包速率就是此刻的可用容量（字节每秒）；第二个数是这一帧被拉长了多少
    /// （收包跨度 − 发送跨度，微秒），决定这个样本有多可信。
    Capacity(u64, u64),
    /// 收得和发得一样快：链路至少有这么快（字节每秒）。
    AtLeast(u64),
    /// 探测串测得链路至少有这么快（字节每秒）：提速不受单帧增幅限制，仍遵守会话上限。
    Probed(u64),
}

#[derive(Debug, Clone, Default)]
pub(super) struct CapacityEstimate {
    min_bps: u64,
    max_bps: u64,
    /// 可用容量的估计（比特每秒）。
    capacity_bps: u64,
    /// 连着几个容量样本明显低于估计（连着 [`JUMP_AFTER`] 个才直接降到样本，之前照常平滑：单帧的抖动不来回大降）。
    lows: u32,
    /// 估计背后有几次测量（容量样本、下界样本、探测都算）：容量样本按 max(λ, 1/次数) 平滑（照 NDTC），
    /// 起步时第一个样本直接用，估计很快落到实际值；估计已经有很多次测量撑着时，单个样本只按 λ 平滑。
    ///
    /// 以前只数容量样本：局域网复刻（种子 10）前 40 秒全是下界样本，估计 30 Mbps；第 40 秒别人的 TCP 把一个
    /// 4 KB 的小帧拉长到 45 ms，这是“第一个容量样本”，被直接采用，容量 30 Mbps → 734 kbps（会话中途用了起步规则）。
    samples: u64,
}

impl CapacityEstimate {
    pub(super) fn new(start_bps: u64, min_bps: u64, max_bps: u64) -> Self {
        let mut estimate = Self {
            capacity_bps: start_bps,
            ..Self::default()
        };
        estimate.set_bounds(min_bps, max_bps);
        estimate
    }

    /// 收紧边界时立即截断。放宽不自动提速，也不丢弃已有的测量次数和连续低样本。
    pub(super) fn set_bounds(&mut self, min_bps: u64, max_bps: u64) {
        self.min_bps = min_bps.min(max_bps);
        self.max_bps = max_bps;
        self.capacity_bps = self.capacity_bps.clamp(self.min_bps, self.max_bps);
    }

    pub(super) const fn bps(&self) -> u64 {
        self.capacity_bps
    }

    pub(super) const fn min_bps(&self) -> u64 {
        self.min_bps
    }

    pub(super) const fn samples(&self) -> u64 {
        self.samples
    }

    pub(super) fn on_sample(&mut self, sample: Sample) {
        self.samples = self.samples.saturating_add(1);
        match sample {
            Sample::AtLeast(bytes_per_s) => {
                let bps = bytes_per_s.saturating_mul(8);
                // 一次最多往上推 [`RAISE_MAX_PERMILLE`]：节奏器一批发完、到达挤在一起的帧量得偏快，推太猛会来回振荡
                let ceiling = self.capacity_bps.saturating_mul(RAISE_MAX_PERMILLE) / 1000;
                self.capacity_bps = self.capacity_bps.max(bps.min(ceiling));
                self.lows = 0;
            }
            Sample::Probed(bytes_per_s) => {
                self.capacity_bps = self.capacity_bps.max(bytes_per_s.saturating_mul(8));
                self.lows = 0;
            }
            Sample::Capacity(bytes_per_s, stretch_us) => {
                let bps = bytes_per_s.saturating_mul(8);
                let low =
                    bps.saturating_mul(1000) < self.capacity_bps.saturating_mul(DROP_PERMILLE);
                // 权重取三者最大：λ、起步时的 1/测量次数、被拉长的时间占 [`DECISIVE_STRETCH_US`] 的比例
                let stretched = stretch_us.saturating_mul(1000) / DECISIVE_STRETCH_US;
                let weight = SMOOTH_PERMILLE
                    .max(1000 / self.samples)
                    .max(stretched)
                    .min(1000);
                self.lows = if low { self.lows.saturating_add(1) } else { 0 };
                self.capacity_bps = if self.lows >= JUMP_AFTER {
                    bps
                } else {
                    let keep = self.capacity_bps.saturating_mul(1000 - weight);
                    keep.saturating_add(bps.saturating_mul(weight)) / 1000
                };
            }
        }
        self.capacity_bps = self.capacity_bps.clamp(self.min_bps, self.max_bps);
    }
}
