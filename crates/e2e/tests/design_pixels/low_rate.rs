//! 低码率原尺寸诊断。只读已交付的画面，额外编码的独立对照不进入会话。
use super::{pipe, Chart, Result, Screen, HEIGHT, STOP, WIDTH};
use peerdesk_media::{
    content::AreaSampler,
    qp::{Coded, Kind, QpControl, MIN_QP},
};
use std::{collections::BTreeMap, io::Write};

pub(super) const BPS: u64 = 3_000_000;
pub(super) const STEP: u64 = BPS * 200 / 8000;
const PIXELS: u64 = WIDTH as u64 * HEIGHT as u64;

// 按画面坐标对齐 16×16，只保存命中原稿文字掩码的像素，按扫描顺序逐点比较。
#[derive(Clone, Default)]
struct Block {
    rgb: Vec<u32>,
    sse: f64,
}

type Blocks = BTreeMap<(usize, u16), Block>;

#[derive(Default)]
pub(super) struct Trace {
    area: AreaSampler,
    control: QpControl,
    edited: bool,
    unchanged: Option<Blocks>,
    last_qp: Option<u8>,
}

impl Trace {
    pub fn record(
        &mut self,
        name: &str,
        tick: u16,
        src: &Screen,
        shown: &Screen,
        pipe: &pipe::Pipe,
    ) -> Result<()> {
        if (shown.width(), shown.height()) != (WIDTH, HEIGHT) {
            // 半尺寸冷启动。下一张原尺寸 IDR 会重新初始化密度和抽样表。
            *self = Self::default();
            return Ok(());
        }
        let qp = pipe.slice_qp.ok_or("原尺寸帧缺少片头 QP")?;
        let bytes = u64::try_from(pipe.payload.len())?;
        let (kind, coded) = if pipe.key {
            self.area.observe(src);
            (Kind::Key, Coded::Whole(self.area.detail()))
        } else if self.last_qp.is_none() {
            return Err("原尺寸回放缺少起始关键帧".into());
        } else if !self.edited {
            self.area.observe(src);
            (
                Kind::Change,
                Coded::Changed(self.area.changed(), self.area.detail()),
            )
        } else {
            (Kind::Refine, Coded::Unchanged)
        };
        self.control.on_frame(kind, bytes, qp, PIXELS, coded);
        self.last_qp = Some(qp);
        self.edited = tick >= STOP;
        if !self.edited || (qp > 26 && self.unchanged.is_none()) {
            return Ok(());
        }

        let mut blocks = Blocks::new();
        Chart::at(STOP).text_edges(src, shown, |x, y, rgb, sse| {
            let block = blocks.entry((x / 16 * 16, y / 16 * 16)).or_default();
            block.rgb.push(rgb);
            block.sse += sse;
        });
        let (origin, worst) = blocks
            .iter()
            .max_by(|a, b| a.1.sse.total_cmp(&b.1.sse))
            .ok_or("缺少文字边缘")?;
        let total: f64 = blocks.values().map(|b| b.sse).sum();
        let same = self.unchanged.get_or_insert_with(|| blocks.clone());
        same.retain(|pos, old| blocks.get(pos).is_some_and(|b| b.rgb == old.rgb));
        let unchanged: f64 = same.values().map(|b| b.sse).sum();
        writeln!(std::io::stdout().lock(),
            "{name} tick={tick} qp={qp} h264={bytes} same_blocks={}/{} same_sse={unchanged:.3}/{total:.3} worst={origin:?} worst_sse={:.3}", same.len(), blocks.len(), worst.sse)?;
        Ok(())
    }

    pub fn finish(self, name: &str, src: &Screen) -> Result<()> {
        let qp = self.last_qp.ok_or("缺少原尺寸末帧")?;
        let (idr, bytes) = pipe::reference(src, qp)?;
        let errors = Chart::at(STOP).compare(src, &idr);
        // 在独立记账副本上二分下一档的最小许可额度，复用实际细节权重和产品舍入规则。
        let top = self.control.top().ok_or("补帧记账为空")?;
        let mut control = self.control;
        let mut next = |cap| {
            control.set_refine_step(Some(cap));
            control.next(Kind::Refine, 1, 0, PIXELS, None, None)
        };
        let mut minimum = None;
        if top > MIN_QP {
            let (mut lo, mut hi) = (0, u64::MAX);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if next(mid) < top {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            assert!(next(lo) < top && (lo == 0 || next(lo - 1) >= top));
            minimum = Some(lo);
        }
        writeln!(std::io::stdout().lock(),
            "{name} last_qp={qp} top={top} cap={STEP} next={} min_cap={minimum:?} idr_h264={bytes} idr_mse={}", next(STEP), errors.csv())?;
        Ok(())
    }
}
