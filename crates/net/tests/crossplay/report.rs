//! 测量结束后才读回像素、核对时间线、计算整幅亮度、导出原始记录。
//! 不按画面编号猜测操作。无法识别、跳过采集和重复交付都有单独记录。
use super::scene::{identify, Step};
use super::{Delivery, Desk};
use peerdesk_core::frame::Picture;
use peerdesk_core::screen::Screen;
use std::sync::Arc;
use std::time::Instant;

// 与 office_latency 的整幅 BT.601 亮度口径一致。缩小过的画面先按源尺寸还原。
// 输入标记同样计入像素误差。
fn quality(reference: &Screen, received: &Screen) -> f64 {
    let restored;
    let output = if (received.width(), received.height()) == (reference.width(), reference.height())
    {
        received
    } else {
        restored = received
            .upscale(reference.width(), reference.height())
            .unwrap();
        &restored
    };
    let y = |p: u32| {
        0.299 * f64::from((p >> 16) & 255)
            + 0.587 * f64::from((p >> 8) & 255)
            + 0.114 * f64::from(p & 255)
    };
    let sum = reference
        .pixels()
        .iter()
        .zip(output.pixels())
        .map(|(&a, &b)| (y(a) - y(b)).powi(2))
        .sum::<f64>();
    let mse = sum / (f64::from(reference.width()) * f64::from(reference.height()));
    (10.0 * (255.0 * 255.0 / mse).log10()).min(99.0)
}

fn fingerprint(source: &Screen) -> String {
    let bytes: Vec<u8> = source
        .pixels()
        .iter()
        .flat_map(|p| p.to_le_bytes())
        .collect();
    let hash = ring::digest::digest(&ring::digest::SHA256, &bytes);
    format!("{hash:?}")
}

fn pixels(frame: &Delivery, sources: &[Arc<Screen>], origin: Instant) -> Option<usize> {
    let (w, h) = frame.picture.size();
    let kind = match &frame.picture {
        Picture::Rgb(_) => "rgb",
        Picture::Nv12(_) => "nv12",
        Picture::Gpu(_) => "gpu",
        Picture::Described(_) => "description",
        Picture::Presented { .. } => "surface",
    };
    let at = (frame.at - origin).as_micros();
    let header = format!(
        "{},{at},{w},{h},{},{kind}",
        frame.frame,
        u8::from(frame.ready)
    );
    let Some((screen, id)) = frame.picture.to_screen().ok().and_then(|screen| {
        let id = usize::from(identify(&screen)?);
        (id < sources.len()).then_some((screen, id))
    }) else {
        eprintln!("shown={header},,");
        return None;
    };
    let db = quality(&sources[id], &screen);
    eprintln!("shown={header},{id},{db:.9}");
    Some(id)
}

pub(super) fn write(
    origin: Instant,
    plan: &[Step],
    sources: &[Arc<Screen>],
    sent: &[(u8, Instant)],
    d: &Desk,
    frames: &[Delivery],
) -> bool {
    let elapsed = |t: Instant| (t - origin).as_micros();
    eprintln!("source=0,0,0,0,0,{}", fingerprint(&sources[0]));
    for (idx, step) in plan.iter().enumerate() {
        let id = idx + 1;
        eprintln!(
            "source={id},{},{},{},{},{}",
            step.op,
            step.subframe,
            step.offset_ms * 1000,
            step.due().as_micros(),
            fingerprint(&sources[id])
        );
    }
    for &(op, at) in sent {
        eprintln!("sent={op},{}", elapsed(at));
    }
    for &(op, at) in &d.injected {
        eprintln!("injected={op},{}", elapsed(at));
    }
    for seq in &d.operations {
        eprintln!("operation={seq}");
    }
    for &(id, at) in &d.ready {
        eprintln!("drawn={id},{}", elapsed(at));
    }
    for &(id, at) in &d.picked {
        eprintln!("picked={id},{}", elapsed(at));
    }
    let mut seen = [false; 73];
    let mut previous = 0;
    let mut valid = true;
    for frame in frames {
        let Some(id) = pixels(frame, sources, origin) else {
            valid = false;
            continue;
        };
        let op = if id == 0 { 0 } else { plan[id - 1].op };
        valid &= id >= previous
            && d.picked
                .iter()
                .any(|&(sample, at)| sample == id && at <= frame.at);
        previous = id;
        if op != 0 && !seen[usize::from(op)] {
            seen[usize::from(op)] = true;
            if let Some((_, sent_at)) = sent.iter().find(|(key, _)| *key == op) {
                if let Some(wait) = frame.at.checked_duration_since(*sent_at) {
                    eprintln!("first={op},{id},{},{}", frame.frame, wait.as_micros());
                } else {
                    valid = false;
                }
            }
        }
    }
    valid
        && seen[1..].iter().all(|&v| v)
        && d.injected.iter().map(|p| p.0).eq(1..=72)
        && d.ready.iter().map(|p| p.0).eq(1..=plan.len())
}

#[cfg(feature = "input-trace")]
pub(super) mod trace {
    use std::sync::Mutex;
    use std::time::Instant;

    static POINTS: Mutex<Vec<(Instant, String)>> = Mutex::new(Vec::new());
    struct Logger;

    impl log::Log for Logger {
        fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
            meta.target() == "peerdesk::input_trace"
        }
        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                let point = (Instant::now(), record.args().to_string());
                POINTS.lock().unwrap().push(point);
            }
        }
        fn flush(&self) {}
    }

    pub(crate) fn start() {
        log::set_logger(&Logger).unwrap();
        log::set_max_level(log::LevelFilter::Info);
    }

    pub(crate) fn finish(origin: Instant) {
        log::set_max_level(log::LevelFilter::Off);
        let mut points = std::mem::take(&mut *POINTS.lock().unwrap());
        points.sort_by_key(|p| p.0);
        for (at, point) in points {
            eprintln!("point={},{point}", (at - origin).as_micros());
        }
    }
}
