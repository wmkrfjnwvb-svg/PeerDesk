//! 输入借用时保护目标为单次发完即可解出的第 95 百分位。普通帧调整列宽时保留校验片数。
//! 假设当前各包独立丢失。突发丢失和队列溢出时该假设不成立，须另用真实回放检验。
use super::{Codec, EncodedFrame, Fec, FrameJob, Hint, MediaSender, ServiceBudget, Time};

const TARGET: f64 = 0.95;

pub(super) fn input_redundancy(data: usize, loss_permille: u16, floor: u16) -> u16 {
    let Ok(k @ 1..=255) = u16::try_from(data) else {
        return floor;
    };
    if loss_permille == 0 {
        return floor;
    }
    // 与已有 RS 编码器相同，校验数不能超过原片数，原片和校验共用 256 个位置。
    let limit = k.min(256 - k);
    let loss = f64::from(loss_permille.min(1000)) / 1000.0;
    // 第 k 次成功前恰好丢 m 个包的概率。逐项累加得到发 k+m 个包后可解出的概率。
    let mut term = (1.0 - loss).powi(i32::from(k));
    let mut success = term;
    let mut m = 0;
    while success < TARGET && m < limit {
        term *= loss * f64::from(k + m) / f64::from(m + 1);
        success += term;
        m += 1;
    }
    // 现有编码器向上取整。k < 1000，向下换算千分比正好还原 m。
    let ratio = u32::from(m) * 1000 / u32::from(k);
    floor.max(u16::try_from(ratio).unwrap_or(1000))
}

/// 只记录一份布局。初始列宽用于结算尾片的保留量，实际列宽用于全部原片和校验。
#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) initial: usize,
    pub(super) width: usize,
    pub(super) ratio: u16,
    pub(super) dependent: bool,
    pub(super) background: Option<ServiceBudget>,
}

impl MediaSender {
    fn protection_quote(
        &self,
        now: Time,
        job: &FrameJob,
        encoded: &EncodedFrame,
    ) -> (usize, u16, bool) {
        let max = self.symbol_width();
        let (floor, loss) = job.protection;
        let protected = self.fec == Fec::Rs
            && job.burst_limit.is_some()
            && !encoded.key
            && self.codec == Codec::H264;
        let dependent = protected && self.awaiting_borrowed_input();
        let (max, ratio) = if protected {
            // 预算在开编时锁定。只有发布时仍依赖未结算的提前输入，
            // 才改变本帧分片形状。其余沿用原先的输入纠错比例。
            if dependent {
                input_layout(encoded.payload.len(), max, loss, floor)
            } else {
                let data = encoded.payload.len().div_ceil(max.max(1)).max(1);
                (max, input_redundancy(data, loss, floor))
            }
        } else if job.service.is_some() && now.since(job.started) >= job.interval_us {
            // 异步编码跨过报价周期。参考已经提交，普通列宽按当前保护要求结算，
            // 不向开编预算追溯收费，也不能继续按原报价削减校验填充。
            (max, self.fec_permille())
        } else {
            (max, floor)
        };

        (max, ratio, dependent)
    }

    fn delayed_width(
        &self,
        job: &FrameJob,
        encoded: &EncodedFrame,
        max: usize,
        ratio: u16,
    ) -> usize {
        job.delayed_window
            .filter(|_| {
                self.codec == Codec::H264
                    && self.fec == Fec::Rs
                    && !encoded.key
                    && job.burst_limit.is_none()
            })
            .map_or(max, |window| {
                fit_window(encoded.payload.len(), max, ratio, window, job.budget)
            })
    }

    pub(super) fn protection_layout(
        &self,
        now: Time,
        job: &FrameJob,
        encoded: &EncodedFrame,
        hint: Option<Hint>,
    ) -> Layout {
        let (initial, ratio, dependent) = self.protection_quote(now, job, encoded);
        let max = self.delayed_width(job, encoded, initial, ratio);
        // 像素一致只证明可复用画面。合并后的输入即使相同，也不借用补清晰的额度。
        let background = job
            .service
            .filter(|s| !s.has_input && !encoded.key && hint.is_some_and(Hint::same_as_previous));
        // 保护报价失效只影响分片布局，暂缓恢复资格仍按实际总量判定。
        let max = background
            .filter(|_| ratio == job.protection.0)
            .map_or(max, |service| {
                service.refine_width(encoded.payload.len(), max, job)
            });
        // 上一组的结算只能用于同一条件下的下一帧。失效、补清晰和借用任务不参与。
        let max = if job.control.can_trim()
            && self.governor.price().is_some()
            && job.service.is_some_and(|s| {
                s.motion_ready(job, max) && self.motion_clear(job, s, now, encoded.payload.len())
            }) {
            motion_width(encoded.payload.len(), max, ratio, job.budget)
        } else {
            max
        };

        Layout {
            initial,
            width: max,
            ratio,
            dependent,
            background,
        }
    }
}

/// 对一次借用的 H.264 输入，同一份预算同时支付原片、校验和逐包头。
/// 尝试增加一个原片和一个校验符号，只有两项都获益才换布局。
pub(super) fn input_layout(len: usize, max: usize, loss: u16, floor: u16) -> (usize, u16) {
    use crate::proto::{HEADER_LEN, VIDEO_HEADER_LEN};
    use crate::transport::{rs_count, RS_PARITY_PREFIX};
    let k = len.div_ceil(max.max(1)).max(1);
    let ratio = input_redundancy(k, loss, floor);
    let original = (max, ratio);
    if loss == 0 || !(2..=254).contains(&k) || max > usize::from(u16::MAX) {
        return original;
    }
    let m = rs_count(k, ratio);
    if m == 0 || k + m + 2 > 256 {
        return original;
    }
    // 独立丢包近似下，多发两包、允许多丢一包的收益为正，当且仅当
    // k(1-p) > (m+1)p。不能把这种先验当成一次成功交付的回执。
    if usize::from(loss) * (k + m + 1) >= k * 1000 {
        return original;
    }
    let width = len.div_ceil(k + 1);
    if len.div_ceil(width) != k + 1 {
        return original;
    }
    // 原始载荷不变。原片多一个包头，校验各需要一个包头和 RS 前缀。
    let header = HEADER_LEN + VIDEO_HEADER_LEN;
    let parity_cost = |size| header + RS_PARITY_PREFIX + size;
    if header + (m + 1) * parity_cost(width) >= m * parity_cost(max) {
        return original;
    }
    // RS 的片数向上取整。总片数不超过 256，向下取整的千分比能精确还原。
    let updated = u16::try_from(1000 * (m + 1) / (k + 1)).unwrap_or(ratio);
    (width, updated)
}

/// 同片数下均分载荷，缩短 RS 的补零列。只在能让整帧回到速率窗口内时改动。
/// 与 Flight 一样按包体计费，保留原片头及校验前缀，不计外层数据报头。
pub(super) fn fit_window(len: usize, max: usize, ratio: u16, window: u64, share: usize) -> usize {
    use crate::proto::VIDEO_HEADER_LEN;
    use crate::transport::{rs_count, RS_PARITY_PREFIX};
    let data = len.div_ceil(max.max(1));
    let parity = rs_count(data, ratio);
    if data < 2 || parity == 0 || max > usize::from(u16::MAX) {
        return max;
    }
    // data + parity <= 256 且每片不超过 u16 上限。
    let body = |width| {
        let size = len + (data + parity) * VIDEO_HEADER_LEN + parity * (RS_PARITY_PREFIX + width);
        u64::try_from(size).unwrap_or(u64::MAX)
    };
    let width = len.div_ceil(data);
    // 只有尾片会变长。即使被单独请求，也应能装进当前扣过排队的帧预算。
    let tail = len - (data - 1) * width;
    if tail <= share && body(max) > window && body(width) <= window {
        width
    } else {
        max
    }
}

/// 列宽每减一字节，校验少发 m 字节，尾片变长 k−1 字节。
/// 只有省下的校验能覆盖一次尾片补发的增量，才在单次补发额度内收窄。
pub(super) fn retry_width(len: usize, max: usize, ratio: u16, share: usize) -> usize {
    use crate::proto::{HEADER_LEN, VIDEO_HEADER_LEN};
    let data = len.div_ceil(max);
    if data < 2 || crate::transport::rs_count(data, ratio) < data - 1 {
        return max;
    }
    let tail = share.saturating_sub(HEADER_LEN + VIDEO_HEADER_LEN);
    let required = len.saturating_sub(tail).div_ceil(data - 1);
    len.div_ceil(data).max(required).min(max)
}

/// 实际编码已经触及质量上限。原片数和校验数不变，最坏单包重传仍装得下。
pub(super) fn motion_width(len: usize, max: usize, ratio: u16, share: usize) -> usize {
    use crate::proto::{HEADER_LEN, VIDEO_HEADER_LEN};
    let data = len.div_ceil(max.max(1));
    if data < 2 || crate::transport::rs_count(data, ratio) == 0 {
        return max;
    }
    // 均分会把所有空隙挤到末包。以一个原片的包头为单位，
    // 填充能付清整份头部才调整一次，剩余空隙留给末包，不依赖带宽或仿真时钟。
    let headers = HEADER_LEN + VIDEO_HEADER_LEN;
    let width = max.saturating_sub(headers);
    if width >= crate::video::FRAME_HEADER_LEN && len.div_ceil(data) <= width && share >= max {
        width
    } else {
        max
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parity(data: u16, loss: u16, default: u16) -> u32 {
        let rate = input_redundancy(usize::from(data), loss, default);
        (u32::from(rate) * u32::from(data)).div_ceil(1000)
    }

    #[test]
    fn two_fragments_cannot_recover_two_losses_with_one_repair() {
        // 三次发包收齐两片概率 84.375%，四次 94.92%，已到现有编码器的上限。
        assert_eq!(parity(2, 250, 333), 2);
        assert_eq!(parity(3, 250, 333), 3);
    }

    #[test]
    fn use_the_smallest_integral_protection_at_the_target_and_preserve_existing_floor() {
        // 四个原片丢包率 10%，加一片成功率 91.85%，加两片 98.415%。
        assert_eq!(parity(4, 100, 150), 2);
        assert_eq!(parity(4, 100, 750), 3);
        assert_eq!(parity(4, 0, 0), 0);
        assert_eq!(input_redundancy(0, 250, 150), 150);
        assert_eq!(input_redundancy(600, 250, 150), 150);
        assert_eq!(parity(250, 500, 0), 6);
        assert_eq!(parity(9, 1000, 0), 9);
    }
}

#[test]
fn pressure_can_shorten_parity_but_keeps_data_count_and_retry_room() {
    // 第69帧，25 片原包不变，4 片校验各少发一份原片头。
    assert_eq!(motion_width(28_168, 1162, 150, 23442), 1130);
    for (len, ratio, share) in [(1, 150, 23442), (28_168, 0, 23442), (28_168, 150, 50)] {
        assert_eq!(motion_width(len, 1162, ratio, share), 1162);
    }
}

#[test]
fn a_partial_header_saving_does_not_justify_repacking_a_whole_frame() {
    // 第73帧每列只有20 B，重排后原片末包反而晚到。
    assert_eq!(motion_width(28_548, 1162, 150, 20_213), 1162);
    // 第79帧能负担一整个外层包头和视频头。保留剩余的尾片空间。
    assert_eq!(motion_width(24_776, 1162, 150, 22_000), 1130);
}

#[test]
fn borrowed_input_keeps_the_layout_when_extra_protection_cannot_pay_for_itself() {
    for (bytes, width, loss, floor) in [
        // 没有丢失或没有第一份校验，不凭空增发。
        (2_324, 1_162, 0, 150),
        (2_324, 1_162, 1, 0),
        // RS 域放不下两片、预期恢复概率不增加或无法多出一片。
        (254 * 1_162, 1_162, 10, 150),
        (2_324, 1_162, 400, 150),
        (100, 1, 10, 150),
        // 同时多发一个原片头和一份校验反而更贵。
        (2_324, 1_162, 10, 150),
    ] {
        let count = usize::div_ceil(bytes, width);
        let unchanged = (width, input_redundancy(count, loss, floor));
        assert_eq!(input_layout(bytes, width, loss, floor), unchanged);
    }
}
