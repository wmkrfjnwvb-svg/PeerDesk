//! 同一条真实设计会话旁路重演。各自的回解只用于下一步，原会话不接受候选反馈。
use super::{
    feedback::{adjust, Strategy},
    pipe, play, screen_to_i420,
    selected::{clipped_rgb, scroll, select, Region},
    Chain, Chart, FrameInput, H264Decoder, Picture, Result, Screen, UsageMode, BPS, HEIGHT, HZ,
    MIN_QP, STEP, STOP, WIDTH,
};
use peerdesk_core::{
    media::SenderStats,
    proto::{HEADER_LEN, MAX_DATAGRAM, VIDEO_HEADER_LEN},
    transport::RS_PARITY_PREFIX,
    video::FRAME_HEADER_LEN,
};
use std::io::Write;

#[derive(Clone, Copy, Debug)]
enum Plan {
    Control,
    One,
    Sparse,
    Reserve,
    Partition(Region),
}

#[derive(Clone, Copy, Default)]
struct Cost {
    video: usize,
    body: usize,
    wire: usize,
    finish: u64,
}

impl Cost {
    // 独占 3 Mbps，逐拍先后串行发送。用字节时钟累计，杜绝逐帧取整漂移。
    const PER_TICK: u64 = BPS / 8 / HZ as u64;

    fn add(&mut self, tick: u16, bytes: usize) -> Result<()> {
        let video = bytes + FRAME_HEADER_LEN;
        let packets =
            video.div_ceil(MAX_DATAGRAM - HEADER_LEN - VIDEO_HEADER_LEN - RS_PARITY_PREFIX);
        let body = video + VIDEO_HEADER_LEN * packets;
        let wire = body + HEADER_LEN * packets;
        self.video += video;
        self.body += body;
        self.wire += wire;
        self.finish = self.finish.max(u64::from(tick) * Self::PER_TICK) + u64::try_from(wire)?;
        Ok(())
    }

    fn check(self, stats: SenderStats) -> Result<()> {
        assert_eq!(u64::try_from(self.video)?, stats.video_bytes);
        assert_eq!(
            u64::try_from(self.body)?,
            stats.wire_bytes,
            "存在额外分片或校验，成本不再可比"
        );
        Ok(())
    }

    fn within(self, base: Self) -> bool {
        self.video <= base.video
            && self.body <= base.body
            && self.wire <= base.wire
            && self.finish <= base.finish
    }

    fn elapsed_ms(self) -> f64 {
        (self.finish - u64::from(STOP) * Self::PER_TICK) as f64 * 8000. / BPS as f64
    }
}

struct Trial {
    plan: Plan,
    chain: Chain,
    previous: Option<Picture>,
    receiver: H264Decoder,
    matched: u32,
    cost: Cost,
    eligible: bool,
    touched: bool,
}

impl Trial {
    fn new(plan: Plan) -> Result<Self> {
        Ok(Self {
            plan,
            chain: Chain::new(UsageMode::Design)?,
            previous: None,
            receiver: H264Decoder::new()?,
            matched: 0,
            cost: Cost::default(),
            eligible: true,
            touched: false,
        })
    }

    fn frame(
        &mut self,
        src: &Screen,
        requested: u8,
        key: bool,
        static_tail: bool,
    ) -> Result<(Vec<u8>, Screen, usize, u8)> {
        let (_, _, mut y, mut u, mut v) = screen_to_i420(src);
        let mut qp = requested;
        let mut changed = 0;
        if static_tail && !matches!(self.plan, Plan::Control) {
            let Some(Picture::Nv12(previous)) = &self.previous else {
                return Err("预补偿缺少本地回解的 NV12".into());
            };
            // 预留组只挪用本次降档的余量，前几步先慢一档，末步仍回到原定 QP。
            if matches!(self.plan, Plan::Reserve) && requested > 16 {
                qp += 1;
            }
            let strategy = if matches!(self.plan, Plan::Sparse) {
                Strategy::Sparse
            } else {
                Strategy::One
            };
            if let Plan::Partition(region) = self.plan {
                qp = MIN_QP;
                changed = select(
                    &mut y,
                    &mut u,
                    &mut v,
                    previous,
                    usize::from(requested % 2),
                    region,
                )?;
            } else {
                changed = adjust(&mut y, &u, &v, previous, strategy)?;
            }
        }
        let (data, decoded) = self.chain.encode(
            FrameInput::I420 {
                y: &y,
                u: &u,
                v: &v,
            },
            qp,
            key,
        )?;
        // 独立接收端从第一张 IDR 开始只读真实码流。逐帧核对双方 NV12 平面。
        let received = Chain::decode(&mut self.receiver, key, &data)?;
        let (Picture::Nv12(local), Picture::Nv12(remote)) = (&decoded, &received) else {
            return Err("需要 NV12 双端回解".into());
        };
        assert!(local == remote, "两端回解不一致");
        let screen = received.to_screen()?;
        self.previous = Some(decoded);
        Ok((data, screen, changed, qp))
    }
}

#[test]
fn feedback_replay() -> Result<()> {
    replay([Plan::Control, Plan::One, Plan::Sparse, Plan::Reserve], 20)
}

#[test]
fn feedback_partition() -> Result<()> {
    replay(
        [
            Plan::Control,
            Plan::Partition(Region::Split),
            Plan::Partition(Region::Tones),
        ],
        18,
    )
}

#[test]
fn feedback_neutral() -> Result<()> {
    replay(
        [
            Plan::Control,
            Plan::Partition(Region::Hybrid),
            Plan::Partition(Region::Neutral),
        ],
        18,
    )
}

fn replay<const N: usize>(plans: [Plan; N], start: u8) -> Result<()> {
    assert_eq!(Cost::PER_TICK * 8 * u64::from(HZ), BPS);
    let mut trials = plans
        .into_iter()
        .map(Trial::new)
        .collect::<Result<Vec<_>>>()?;
    let mut base = Cost::default();
    let mut reference = None;
    let mut count = 0;
    let chart = Chart::at(STOP);
    let source = play(UsageMode::Design, BPS, None, |tick, src, shown, pipe| {
        base.add(tick, pipe.payload.len())?;
        base.check(pipe.tx.stats())?;
        if (shown.width(), shown.height()) != (WIDTH, HEIGHT) {
            for trial in &mut trials {
                assert_eq!(trial.matched, 0);
                trial.cost = base;
            }
            return Ok(());
        }
        let requested = pipe.slice_qp.ok_or("原片缺少 QP")?;
        // 只替换既有静止末段，不在停止后继续追加 P 帧。
        let tail = tick > STOP && requested < start;
        if tail && reference.is_none() {
            let (idr, _) = pipe::reference(src, MIN_QP)?;
            let errors = chart.compare(src, &idr);
            writeln!(std::io::stdout().lock(), "reference={}", errors.csv())?;
            reference = Some(errors);
        }
        if tail {
            count += 1;
        }
        for trial in &mut trials {
            assert_eq!(pipe.key, trial.previous.is_none());
            let (data, screen, changed, qp) = trial.frame(src, requested, pipe.key, tail)?;
            if !tail || matches!(trial.plan, Plan::Control) {
                if data != pipe.payload || screen != shown {
                    return Err(format!("第 {tick} 拍 {:?} 重演不一致", trial.plan).into());
                }
                trial.matched += 1;
            }
            trial.cost.add(tick, data.len())?;
            trial.touched |= changed > 0 && screen != shown;
            if tail {
                let cost = trial.cost;
                let errors = chart.compare(src, &screen);
                let step = u64::try_from(data.len())? <= STEP;
                trial.eligible &= step && cost.within(base);
                let pixels = errors.within(reference.ok_or("无参考")?);
                let half_second = cost.elapsed_ms() <= 500.;
                writeln!(std::io::stdout().lock(),
                    "{:?} tick={tick} matched={} qp={qp} points={changed} h264={} video={} wire={} finish_ms={:.3} step={step} cost_ok={} pixels={pixels} half_second={half_second} mse={} full_y={:.6} clipped_rgb={:.6}",
                    trial.plan, trial.matched,data.len(),cost.video,cost.wire,cost.elapsed_ms(),trial.eligible,errors.csv(),peerdesk_e2e::luma_psnr(&screen,src),clipped_rgb(src,&screen)?)?;
            }
        }
        Ok(())
    })?;
    assert!(count > 0);
    let moved = scroll(&source, false)?;
    assert!(scroll(&moved, true)? == source);
    for mut trial in trials {
        assert_eq!(
            trial.touched,
            !matches!(trial.plan, Plan::Control),
            "所选点没有影响输出"
        );
        // 独立观察滚动产生的代价，不计入静止恢复。
        let (data, screen, _, qp) = trial.frame(&moved, 20, false, false)?;
        let aligned = scroll(&screen, true)?;
        let errors = chart.compare(&source, &aligned);
        writeln!(
            std::io::stdout().lock(),
            "{:?} scroll_qp={qp} h264={} step={} mse={} full_y={:.6} clipped_rgb={:.6}",
            trial.plan,
            data.len(),
            u64::try_from(data.len())? <= STEP,
            errors.csv(),
            peerdesk_e2e::luma_psnr(&screen, &moved),
            clipped_rgb(&moved, &screen)?
        )?;
    }
    Ok(())
}
