//! 平常整幅细化到关键帧的清晰度下界。继续降低片 QP 时，OpenH264 仍可能跳过
//! 原图没变的静态块。按解出的实际残差分批补清晰，始终沿用同一条编码参考链。
use super::{qp, refine, H264Encoder, Input, Output, Plan};
use crate::{content::SAMPLE_STEP, Planes, REFINE_STEP_US};
use peerdesk_core::media::ServiceBudget;
use std::{cmp::Ordering, ops::Range};

// 该软件预设在 QP14 的文字误差超过两倍独立参考。保留最后一级供常规整幅细化。
const DETAIL_QP: u8 = qp::MIN_QP + 1;
const WARM: u8 = qp::DEFAULT_LAYER_QP - qp::KEY_MIN_QP;
const STEPS: u8 = qp::DEFAULT_LAYER_QP - qp::MIN_QP;

#[derive(Default)]
pub(crate) enum Detail {
    #[default]
    Idle,
    History(Box<Reference>),
    Rows(Box<Rows>),
    Motion(u8),
}

impl Detail {
    pub(crate) fn interrupt(&mut self) {
        *self = match self {
            Self::Rows(_) => Self::Motion(qp::KEY_MIN_QP + 1),
            Self::Motion(qp) => Self::Motion(*qp),
            Self::Idle | Self::History(_) => Self::Idle,
        };
    }

    pub(crate) fn input<'a>(&'a self, original: &'a Planes) -> &'a Planes {
        match self {
            Self::Rows(r) => &r.image,
            Self::Idle | Self::History(_) | Self::Motion(_) => original,
        }
    }

    pub(super) fn commit_samples(
        &mut self,
        kind: qp::Kind,
        actual: u64,
    ) -> Option<impl Iterator<Item = Range<usize>> + '_> {
        let Self::Rows(r) = self else { return None };
        if kind != qp::Kind::Refine || r.next == r.order.len() {
            return None;
        }
        r.paid = r.paid.saturating_add(actual.saturating_mul(8));
        let columns = r.width.div_ceil(SAMPLE_STEP);
        Some(r.order.get(r.begin..r.next)?.iter().map(move |row| {
            let start = row.index * columns;
            start..start + columns
        }))
    }

    pub(super) fn done(&self, kind: qp::Kind) -> bool {
        kind == qp::Kind::Refine && matches!(self,Self::Rows(r) if r.next==r.order.len())
    }
}

struct Row {
    index: usize,
    cost: u64,
    energy: u64,
}

impl Row {
    // 亮度平方误差越大，同样预计字节数能修正的失真越多。比例相同时保留扫描顺序。
    fn priority(&self, other: &Self) -> Ordering {
        (u128::from(other.energy) * u128::from(self.cost.max(1)))
            .cmp(&(u128::from(self.energy) * u128::from(other.cost.max(1))))
    }
    fn measure(&mut self, src: &[u8], decoded: &[u8], luma: bool) {
        for (a, b) in src.iter().zip(decoded) {
            let delta = u64::from(a.abs_diff(*b));
            self.cost += delta;
            if luma {
                self.energy += delta * delta;
            }
        }
    }
}

pub(crate) struct Rows {
    image: Planes,
    order: Vec<Row>,
    width: usize,
    begin: usize,
    next: usize,
    step: u8,
    total: u64,
    spent: u64,
    credit: u64,
    paid: u64,
}

// 一个新参考最多创建一份准备任务，只在真正开始细化后才启动。
// 发送端保留上一幅编码结果，每次细化交一份。输入打断直接释放通道，不等工作线程。
pub(crate) struct Reference {
    #[cfg(feature = "soft")]
    work: Option<Work>,
    frame: Vec<u8>,
    count: u8,
}

#[cfg(feature = "soft")]
struct Work {
    sender: std::sync::mpsc::SyncSender<Vec<u8>>,
    task: std::thread::JoinHandle<Option<(crate::H264Decoder, u64)>>,
}

#[cfg(feature = "soft")]
impl Work {
    fn start() -> Option<Self> {
        // 不能确定有第二份执行资源时，保留普通补帧，避免解码抢占下一次开编。
        if std::thread::available_parallelism().ok()?.get() < 2 {
            return None;
        }
        let (sender, receiver) = std::sync::mpsc::sync_channel::<Vec<u8>>(usize::from(WARM));
        let task = std::thread::Builder::new()
            .name("h264-static".to_owned())
            .spawn(move || {
                let start = std::time::Instant::now();
                let mut dec = crate::H264Decoder::new().ok()?;
                let mut compute = crate::micros_since(start);
                for _ in 0..WARM {
                    let frame = receiver.recv().ok()?;
                    let start = std::time::Instant::now();
                    dec.decoder.decode(&frame).ok()??;
                    compute = compute.saturating_add(crate::micros_since(start));
                }
                Some((dec, compute))
            })
            .ok()?;
        Some(Self { sender, task })
    }

    fn finish(self) -> Option<crate::H264Decoder> {
        // 关闭入口后不会等待调用者再交数据。只在静止持续到下一阶段时收取一次。
        drop(self.sender);
        let started = std::time::Instant::now();
        let (decoder, compute_us) = self.task.join().ok()??;
        let wait_us = crate::micros_since(started);
        log::trace!(target:"peerdesk::h264_encode", "static_reference compute_us={compute_us} wait_us={wait_us}");
        Some(decoder)
    }
}

impl Reference {
    fn new(frame: Vec<u8>) -> Self {
        Self {
            #[cfg(feature = "soft")]
            work: None,
            frame,
            count: 1,
        }
    }

    #[cfg(feature = "soft")]
    fn advance(&mut self) -> Option<()> {
        if self.work.is_none() {
            self.work = Some(Work::start()?);
        }
        self.work
            .as_ref()?
            .sender
            .try_send(std::mem::take(&mut self.frame))
            .ok()
    }

    #[cfg(feature = "soft")]
    fn finish(self, size: (u16, u16)) -> Option<Planes> {
        use peerdesk_core::{
            frame::Picture,
            video::{Codec, FrameHeader, VideoDecoder},
        };
        let header = FrameHeader {
            codec: Codec::H264,
            key: false,
            width: size.0,
            height: size.1,
        };
        let mut decoder = self.work?.finish()?;
        let Picture::Nv12(decoded) = decoder.decode_picture(&header, &self.frame).ok()?? else {
            return None;
        };
        let mut image = Planes::default();
        image.readback(decoded.data(), usize::from(size.0), usize::from(size.1));
        Some(image)
    }

    #[cfg(not(feature = "soft"))]
    fn advance(&mut self) -> Option<()> {
        None
    }
    #[cfg(not(feature = "soft"))]
    fn finish(self, _size: (u16, u16)) -> Option<Planes> {
        None
    }
}

impl Rows {
    fn start(image: Planes, size: (u16, u16), source: &Planes) -> Option<Self> {
        let width = usize::from(size.0);
        let (y, u, v) = source.slices();
        let (ry, ru, rv) = image.slices();
        let pixels = width * SAMPLE_STEP;
        let mut order: Vec<_> = (0..usize::from(size.1).div_ceil(SAMPLE_STEP))
            .map(|index| Row {
                index,
                cost: 0,
                energy: 0,
            })
            .collect();
        for (a, b, step, luma) in [
            (y, ry, pixels, true),
            (u, ru, pixels / 4, false),
            (v, rv, pixels / 4, false),
        ] {
            if a.len() != b.len() {
                return None;
            }
            for (row, (left, right)) in order.iter_mut().zip(a.chunks(step).zip(b.chunks(step))) {
                row.measure(left, right, luma);
            }
        }
        let total = order.iter().map(|row| row.cost).sum();
        // 第一行让编码器开始引用重建背景。其余按单位代价可消除的误差排序。
        order.get_mut(1..)?.sort_by(Row::priority);
        Some(Self {
            image,
            order,
            width,
            next: 0,
            begin: 0,
            step: WARM,
            total,
            spent: 0,
            credit: 0,
            paid: 0,
        })
    }

    // 最后一批是每个预计字节能修正的亮度误差最少的区域。
    // 对这一批少降一级，避免为重复编码已清晰的区域支付额外代价。
    fn quality(&self) -> u8 {
        if self.next == self.order.len() && self.begin != 0 {
            DETAIL_QP + 1
        } else {
            DETAIL_QP
        }
    }

    /// 复用逐级细化的拍数。累计额度按平方增长，每拍新增近似线性，
    /// 开始只花一行，越接近结束越多。实际每拍给出的净字节再次限制累计支出。
    fn allowance(&self) -> u64 {
        let square = |n: u8| u64::from(n).pow(2);
        let fraction = square(self.step) - square(WARM);
        self.total * fraction / (square(STEPS) - square(WARM))
    }

    fn at_deadline(&self) -> bool {
        self.step == STEPS && self.next != self.order.len()
    }

    fn advance(&mut self, source: &Planes, target: u64) -> Option<u64> {
        self.step += 1;
        self.credit = self.credit.saturating_add(target.saturating_mul(8));
        // 失真只用于排次序和预测。已编码部分若比预估贵，下一批先还差额。
        let limit = self
            .credit
            .saturating_sub(self.paid.saturating_sub(self.spent));
        let available = self.allowance().min(limit);
        // 若本轮不再多做一行，剩下各拍即使用完额度也来不及，不能把欠账都堆到尾帧。
        let later = u64::from(STEPS - self.step)
            .saturating_mul(target)
            .saturating_mul(8);
        let required = self.total.saturating_sub(later);
        self.begin = self.next;
        let prior = self.spent;
        let stride = self.width * SAMPLE_STEP;
        let max = source.slices().0.len();
        for row in self.order.iter().skip(self.begin) {
            let sum = self.spent + row.cost;
            if sum > available && self.next != self.begin && self.spent >= required {
                break;
            }
            if sum > limit {
                return None;
            }
            let begin = row.index * stride;
            self.image.reveal(source, begin, (begin + stride).min(max));
            self.spent = sum;
            self.next += 1;
            if self.begin == 0 {
                break;
            }
        }
        if self.next == self.begin || self.at_deadline() {
            return None;
        }
        Some((self.spent - prior).div_ceil(8))
    }
}

impl H264Encoder {
    // 在真正产出本帧之后才移交上一帧。
    pub(super) fn replay_previous(&mut self) {
        if let Detail::History(history) = &mut self.detail {
            if history.advance().is_none() {
                self.detail = Detail::Idle;
            }
        }
    }

    pub(super) fn keep_reference(
        &mut self,
        plan: &Plan,
        input: Input<'_>,
        size: (u16, u16),
        output: Output,
    ) {
        if output.key {
            // QP 表按原图抽样，缩放后宏块行不能直接映射到原图。
            let aligned = matches!(input, Input::Rgb(rgb)
                if (rgb.screen().width(), rgb.screen().height()) == size);
            self.detail = if plan.fresh && output.qp == qp::DEFAULT_LAYER_QP && aligned {
                Detail::History(Box::new(Reference::new(output.data)))
            } else {
                Detail::Idle
            };
        } else if let Detail::History(history) = &mut self.detail {
            history.count += 1;
            history.frame = output.data;
        } else if self.detail.done(plan.kind) {
            self.detail = Detail::Motion(output.qp);
        }
    }

    fn rows_allowed(&self, plan: &Plan, input: Input<'_>) -> bool {
        plan.kind == qp::Kind::Refine
            && plan.choice.step.is_some()
            && matches!(input, Input::Rgb(_))
            && !self.rate_stale
            && self.burst_limit.is_none()
            && self
                .service
                .is_none_or(|s| s.queue_sampled() && !s.queue_full())
    }

    pub(super) fn plan_rows(
        &mut self,
        plan: &mut Plan,
        quote: &mut refine::Quote,
        input: Input<'_>,
        size: (u16, u16),
    ) {
        let current = std::mem::take(&mut self.detail);
        if let Detail::Motion(qp) = current {
            if plan.kind == qp::Kind::Change && plan.choice.step.is_some() {
                self.interrupted_quality(plan, qp);
                self.detail = current;
            }
            return;
        }
        if matches!(current, Detail::Idle) || !self.rows_allowed(plan, input) {
            return;
        }
        let Some(limit) = self.refine_step() else {
            return;
        };
        let mut rows = match current {
            Detail::History(history) => {
                let Some(step) = self.next_rows(history, plan, size, limit) else {
                    return;
                };
                step
            }
            Detail::Rows(rows) => rows,
            Detail::Idle | Detail::Motion(_) => return,
        };
        let Some(bytes) = rows.advance(&self.planes, plan.budget.target.min(limit)) else {
            return;
        };
        let Some(price) = price(self.service, bytes) else {
            return;
        };
        let qp = rows.quality();
        self.detail = Detail::Rows(rows);
        *quote = price;
        plan.choice = qp::Choice {
            source: "static_rows",
            candidate: DETAIL_QP,
            qp,
            step: None,
        };
    }

    fn next_rows(
        &mut self,
        history: Box<Reference>,
        plan: &Plan,
        size: (u16, u16),
        limit: u64,
    ) -> Option<Box<Rows>> {
        if u64::try_from(history.frame.len()).ok()? > limit {
            return None;
        }
        if history.count <= WARM {
            if plan.choice.qp == qp::DEFAULT_LAYER_QP - history.count {
                self.detail = Detail::History(history);
            }
            return None;
        }
        if self.service.is_some_and(|s| !s.idle()) {
            return None;
        }
        let rows = Rows::start(history.finish(size)?, size, &self.planes)?;
        (rows.total <= limit.saturating_mul(8)).then(|| Box::new(rows))
    }

    // 变化到来时上一幅只补了局部，不能按已清晰的区域给整屏降 QP。
    // 已完成则保留最后一批的质量；被打断则从最后整幅质量退一级。
    // 连续输入都受约束，下次静止、强制重编或切换尺寸再重新决定。
    fn interrupted_quality(&self, plan: &mut Plan, floor: u8) {
        let q = self.qp.capped(plan.kind, floor);
        if q > plan.choice.qp {
            plan.choice.qp = q;
            plan.choice.source = "motion_after_rows";
        }
    }
}

fn price(service: Option<ServiceBudget>, bytes: u64) -> Option<refine::Quote> {
    let Some(s) = service else {
        return Some(refine::Quote(None));
    };
    let available = s.available(REFINE_STEP_US);
    let wire_bytes = s.wire_bytes(usize::try_from(bytes).ok()?)?;
    (wire_bytes <= available).then(|| {
        refine::Quote(Some(refine::Estimate {
            pending: s.pending(),
            center: bytes,
            reserve: bytes,
            wire_bytes,
            available,
        }))
    })
}

#[cfg(all(test, feature = "soft"))]
mod tests {
    use super::*;
    use crate::{qp::Kind, Rgb};
    use peerdesk_core::{
        screen::Screen,
        time::Time,
        video::{Pace, VideoEncoder},
    };

    fn planes(values: &[u8]) -> Planes {
        let pixels: Vec<u8> = values
            .iter()
            .flat_map(|&n| std::iter::repeat_n(n, 16 * 16))
            .collect();
        let mut bytes = pixels;
        bytes.resize(bytes.len() + bytes.len() / 2, 128);
        let mut result = Planes::default();
        result.readback(&bytes, 16, values.len() * 16);
        result
    }

    #[test]
    fn first_band_prepares_the_background_then_priority_tracks_real_error() {
        let source = planes(&[11, 6, 10, 8]);
        let mut rows = Rows::start(planes(&[2, 3, 3, 4]), (16, 64), &source).unwrap();
        assert_eq!(rows.total, (9 + 3 + 7 + 4) * 256);
        assert_eq!(
            rows.order.iter().map(|r| r.index).collect::<Vec<_>>(),
            vec![0, 2, 3, 1]
        );
        assert_eq!(rows.advance(&source, 288), Some(288));
        assert_eq!(rows.image.slices(), planes(&[11, 3, 3, 4]).slices());
        assert_eq!(rows.advance(&source, 288), Some(224));
        assert_eq!(rows.image.slices(), planes(&[11, 3, 10, 4]).slices());
        let mut detail = Detail::Rows(Box::new(rows));
        assert!(detail.commit_samples(Kind::Key, 100).is_none());
        assert!(!detail.done(Kind::Refine));
        let spans = detail.commit_samples(Kind::Refine, 224).unwrap();
        assert_eq!(spans.collect::<Vec<_>>(), vec![2..3]);
        detail.interrupt();
        assert_eq!(detail.input(&source).slices(), source.slices());
    }

    #[test]
    fn one_more_band_now_prevents_a_late_burst() {
        let source = planes(&[1; 10]);
        let mut rows = Rows::start(planes(&[0; 10]), (16, 160), &source).unwrap();
        for step in 1..=10 {
            assert_eq!(rows.advance(&source, 32), Some(32));
            assert_eq!(rows.next, step);
        }
        let mut detail = Detail::Rows(Box::new(rows));
        assert!(detail.done(Kind::Refine));
        assert!(detail.commit_samples(Kind::Refine, 224).is_none());
        assert_eq!(detail.input(&source).slices(), source.slices());
        let mut short = Rows::start(planes(&[0; 10]), (16, 160), &source).unwrap();
        assert!(short.advance(&source, 31).is_none());
    }

    #[test]
    fn the_protected_cost_must_fit_even_when_the_raw_delta_fits() {
        let service = crate::tests::sampled_service(1000);
        let available = service.available(REFINE_STEP_US);
        assert!(price(Some(service), available).is_none());
        let paid = price(Some(service), 512).unwrap().0.unwrap();
        assert_eq!(paid.available, available);
        assert_eq!(paid.center, 512);
        assert_eq!(paid.reserve, 512);
        assert_eq!(paid.wire_bytes, service.wire_bytes(512).unwrap());
        assert!(paid.wire_bytes > 512);
    }

    #[test]
    fn incompatible_reference_is_rejected_and_low_credit_stops_before_more_rows() {
        let source = planes(&[10, 10, 10]);
        assert!(Rows::start(planes(&[0, 0]), (16, 48), &source).is_none());
        let mut rows = Rows::start(planes(&[0, 0, 0]), (16, 48), &source).unwrap();
        assert_eq!(rows.advance(&source, 320), Some(320));
        assert_eq!(rows.advance(&source, 0), None);
        assert_eq!(rows.image.slices(), planes(&[10, 0, 0]).slices());
    }

    #[test]
    fn a_too_large_or_out_of_sequence_key_does_not_prime_a_worker() {
        let mut encoder = sender();
        let picture = super::super::Picture {
            size: (320, 192),
            source: None,
            area: None,
            budget: 2500,
        };
        let mut plan = encoder.software_plan(&picture, Kind::Refine, false);
        let key = || Box::new(Reference::new(vec![0; 5000]));
        plan.choice.qp = qp::DEFAULT_LAYER_QP - 1;
        assert!(encoder
            .next_rows(key(), &plan, picture.size, 4999)
            .is_none());
        assert!(matches!(encoder.detail, Detail::Idle));
        plan.choice.qp -= 1;
        assert!(encoder
            .next_rows(key(), &plan, picture.size, 5000)
            .is_none());
        assert!(matches!(encoder.detail, Detail::Idle));
        plan.choice.qp += 1;
        assert!(encoder
            .next_rows(key(), &plan, picture.size, 5000)
            .is_none());
        assert!(matches!(encoder.detail, Detail::History(_)));
        encoder.detail.interrupt();
        assert!(matches!(encoder.detail, Detail::Idle));
    }

    #[test]
    fn already_encoded_bytes_are_not_available_for_another_row() {
        use super::super::{Picture, Retry};
        let screen = Screen::from_pixels(16, 160, vec![0; 16 * 160]).unwrap();
        let input = Input::Rgb(Rgb::Borrowed(&screen));
        let picture = Picture {
            size: (16, 160),
            source: None,
            area: None,
            budget: 32,
        };
        for bytes in [32, 33] {
            let mut enc = sender();
            enc.planes = planes(&[1; 10]);
            let mut rows = Rows::start(planes(&[0; 10]), picture.size, &enc.planes).unwrap();
            assert_eq!(rows.advance(&enc.planes, 32), Some(32));
            enc.detail = Detail::Rows(Box::new(rows));
            let plan = enc.software_plan(&picture, Kind::Refine, false);
            let result = Output {
                data: vec![0; bytes],
                key: false,
                qp: DETAIL_QP,
                asked: DETAIL_QP,
                prime: false,
                initial: Default::default(),
                first_key: false,
                first_bytes: u64::try_from(bytes).unwrap(),
                whole: false,
                retry: Retry::Ineligible,
            };
            enc.commit_software(&picture, &plan, &result, &refine::Quote(None));
            enc.keep_reference(&plan, input, picture.size, result);
            let Detail::Rows(mut rows) = enc.detail else {
                panic!("需要继续细化")
            };
            assert_eq!(rows.advance(&enc.planes, 32), (bytes == 32).then_some(32));
        }
    }

    #[test]
    fn exact_wire_allowance_accepts_the_last_affordable_byte() {
        let service = crate::tests::sampled_service(1000);
        let available = service.available(REFINE_STEP_US);
        let fit = (1..=usize::try_from(available).unwrap())
            .rev()
            .find(|&size| service.wire_bytes(size) == Some(available))
            .unwrap();
        let exact = u64::try_from(fit).unwrap();
        assert_eq!(
            price(Some(service), exact).unwrap().0.unwrap().wire_bytes,
            available
        );
        assert!(price(Some(service), exact + 1).is_none());
    }

    #[test]
    fn ordinary_motion_keeps_the_decision_source_until_a_limit_binds() {
        let mut enc = sender();
        let picture = super::super::Picture {
            size: (320, 192),
            source: None,
            area: None,
            budget: 2500,
        };
        let mut plan = enc.software_plan(&picture, Kind::Change, false);
        plan.choice.qp = 14;
        let initial = plan.choice.source;
        enc.interrupted_quality(&mut plan, 14);
        assert_eq!(plan.choice.source, initial);
        enc.interrupted_quality(&mut plan, 15);
        assert_eq!(
            (plan.choice.qp, plan.choice.source),
            (15, "motion_after_rows")
        );
        enc.detail = Detail::Motion(15);
        enc.detail.interrupt();
        assert!(matches!(enc.detail, Detail::Motion(15)));
    }

    #[test]
    fn a_generous_budget_still_opens_with_one_row_and_completion_never_emits_empty_work() {
        let source = planes(&[1; 80]);
        let mut rows = Rows::start(planes(&[0; 80]), (16, 1280), &source).unwrap();
        assert_eq!(rows.advance(&source, 2560), Some(32));
        assert_eq!(rows.next, 1);
        let single = planes(&[4]);
        let mut row = Rows::start(planes(&[0]), (16, 16), &single).unwrap();
        assert_eq!(row.advance(&single, 128), Some(128));
        assert_eq!(row.advance(&single, 128), None);
    }

    #[test]
    fn missing_or_insufficient_credit_drops_the_batch_and_keeps_the_original_quote() {
        let screen = scene().unwrap();
        let input = Input::Rgb(Rgb::Borrowed(&screen));
        let picture = super::super::Picture {
            size: (320, 192),
            source: None,
            area: None,
            budget: 32,
        };
        let mut enc = sender();
        let mut plan = enc.software_plan(&picture, Kind::Refine, false);
        let previous = plan.choice.source;
        let mut quote = refine::Quote(None);
        enc.planes = planes(&[5; 240]);
        for paced in [false, true] {
            if paced {
                enc.set_pace(Pace {
                    at: Time(250_000),
                    rate_bps: 1_200_000,
                    link_bps: 1_200_000,
                });
            }
            let rows = Rows::start(planes(&[0; 240]), picture.size, &enc.planes).unwrap();
            enc.detail = Detail::Rows(Box::new(rows));
            assert!(enc.rows_allowed(&plan, input));
            enc.plan_rows(&mut plan, &mut quote, input, picture.size);
            assert!(matches!(enc.detail, Detail::Idle));
            assert!(quote.0.is_none());
            assert_eq!(plan.choice.source, previous);
        }
        let mut history = Reference::new(vec![1; 50]);
        history.count = WARM + 1;
        let busy = crate::tests::busy_service();
        assert!(!busy.idle());
        enc.set_service_budget(Some(busy));
        assert!(enc
            .next_rows(Box::new(history), &plan, picture.size, 2500)
            .is_none());
    }

    fn scene() -> Result<Screen, peerdesk_core::Error> {
        Screen::from_pixels(
            320,
            192,
            (0..(320 * 192u32))
                .map(|i| {
                    let n = i.wrapping_mul(0x9e3779b9) >> 27;
                    ((i % 320) * 165 / 320 + n) * 0x010101
                })
                .collect(),
        )
    }

    fn sender() -> H264Encoder {
        H264Encoder::new(60).with_hardware(|_, _, _, _| Err("只测软件".into()))
    }

    #[test]
    fn refining_a_first_picture_keeps_one_chain_and_responds_to_a_new_input() {
        let screen = scene().unwrap();
        for moving in [true, false] {
            let mut enc = sender();
            enc.coarse_next(26);
            let mut changed_on = None;
            let mut frames = 0;
            let (_, log) = crate::with_h264_encode_log(|| {
                for tick in 0..45u64 {
                    enc.set_pace(Pace {
                        at: Time(tick * 16_667),
                        rate_bps: 1_200_000,
                        link_bps: 1_200_000,
                    });
                    let first_move = moving && matches!(enc.detail, Detail::Rows(_));
                    let mut picture = screen.clone();
                    if first_move {
                        picture.fill(64, 16, 12, 24, 0xff0000);
                    }
                    if let Some(out) = enc
                        .encode(frames + 1, &picture, tick == 0 || first_move, 2500)
                        .unwrap()
                    {
                        frames += 1;
                        assert_eq!(out.key, frames == 1);
                        if first_move {
                            assert!(matches!(enc.detail, Detail::Motion(_)));
                            changed_on = out.qp;
                            break;
                        }
                    }
                    if tick >= 12 && !enc.wants_refine() {
                        break;
                    }
                }
            });
            if std::thread::available_parallelism()
                .ok()
                .is_none_or(|n| n.get() < 2)
            {
                assert!(!log.contains("source=static_rows"));
                assert!(matches!(enc.detail, Detail::Idle));
                assert!(!enc.wants_refine());
                continue;
            }
            assert!(log.contains("source=static_rows"), "{log}");
            if moving {
                assert_eq!(changed_on, Some(qp::KEY_MIN_QP + 1));
            } else {
                assert!(!enc.wants_refine());
                assert!(matches!(enc.detail, Detail::Motion(_)));
                assert_eq!(enc.timing().qp, Some(DETAIL_QP + 1));
            }
        }
    }

    #[test]
    fn fresh_link_and_an_ordinary_step_are_required() {
        let source = scene().unwrap();
        let mut enc = sender();
        let input = Input::Rgb(Rgb::Borrowed(&source));
        let mut plan = Plan {
            kind: Kind::Refine,
            fresh: false,
            force_key: false,
            rate_from_sender: true,
            bps: 1_200_000,
            budget: qp::Budget {
                target: 2500,
                key_allowed: 15000,
                queue: qp::Queue::Unreported,
            },
            limit: "rate",
            cap: None,
            choice: qp::Choice {
                source: "refine",
                candidate: 25,
                qp: 25,
                step: None,
            },
        };
        plan.choice = enc
            .qp
            .choose(Kind::Refine, plan.budget, 320 * 192, None, None);
        assert!(enc.rows_allowed(&plan, input));
        enc.set_rate_stale(true);
        assert!(!enc.rows_allowed(&plan, input));
        enc.set_rate_stale(false);
        enc.set_burst_limit(Some(4096));
        assert!(!enc.rows_allowed(&plan, input));
        enc.set_burst_limit(None);
        enc.set_service_budget(Some(crate::tests::sampled_service(220_000)));
        assert!(!enc.rows_allowed(&plan, input));
        enc.set_service_budget(Some(crate::tests::sampled_service(1000)));
        assert!(enc.rows_allowed(&plan, input));
        plan.kind = Kind::Key;
        assert!(!enc.rows_allowed(&plan, input));
        plan.kind = Kind::Refine;
        plan.choice.step = None;
        assert!(!enc.rows_allowed(&plan, input));
    }
}
