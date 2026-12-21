//! 异常摘要只接收整数和枚举。与滚动日志、录制及其上传开关无关。
//! 检测只观察已发布数据，不反馈给编码器、发送节奏或分辨率决策。
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use peerdesk_core::sessionlog::{Part, PartKind, Role, Upload};
use peerdesk_net::controller::LinkQuality;
use peerdesk_net::host::PictureHook;
use peerdesk_net::rendezvous::LogUpload;
use peerdesk_net::viewer::ViewEvent;

use crate::gui::{i18n::ZH, settings::ServerSettings};

#[derive(Clone, Copy)]
enum Symptom {
    Blur,
    Lag,
}

impl Symptom {
    const fn tag(self) -> (&'static str, Role) {
        match self {
            Self::Blur => ("blur", Role::Host),
            Self::Lag => ("lag", Role::Controller),
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Sample {
    scale: u16,
    rtt: Option<u32>,
    fps: u32,
    queue: Option<u32>,
    reaction: Option<u32>,
    kbps: u32,
    decode: u32,
    loss: Option<u16>,
}

impl Sample {
    fn received(q: &LinkQuality) -> Self {
        Self {
            rtt: q.measured_rtt_ms(),
            fps: q.fps,
            queue: q.measured_queue_ms(),
            reaction: q.reaction_ms,
            kbps: q.recv_kbps,
            decode: q.decode_ms,
            loss: q.measured_loss_permille(),
            ..Self::default()
        }
    }

    fn severe(self, symptom: Symptom) -> bool {
        match symptom {
            // 目标是持续半尺寸。留出偶数对齐的误差，不把短暂首图或小视口算进去。
            Symptom::Blur => (1..=510).contains(&self.scale),
            // 静态桌面没有新帧不等于卡顿。除操作实测外，要求看到活动视频和积压。
            Symptom::Lag => {
                self.reaction.is_some_and(|ms| ms >= 350)
                    || (self.fps > 0
                        && self.kbps > 0
                        && (self.rtt.is_some_and(|ms| ms >= 350)
                            || (self.fps <= 5
                                && (self.queue.is_some_and(|ms| ms >= 150) || self.decode >= 200))))
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Detector {
    streak: Option<(Instant, Instant)>,
    reported: bool,
}

impl Detector {
    fn observe(&mut self, now: Instant, symptom: Symptom, sample: Sample) -> Option<Upload> {
        if self.reported || !sample.severe(symptom) {
            self.streak = None;
            return None;
        }
        let (start, last) = self.streak.get_or_insert((now, now));
        if now.saturating_duration_since(*last) > Duration::from_millis(2500) {
            *start = now;
        }
        *last = now;
        let elapsed = now.saturating_duration_since(*start).as_secs();
        let minimum_s = match symptom {
            Symptom::Blur => 5,
            Symptom::Lag => 2,
        };
        if elapsed < minimum_s {
            return None;
        }
        self.reported = true;
        Some(summary(symptom, elapsed, sample))
    }
}

fn summary(symptom: Symptom, seconds: u64, s: Sample) -> Upload {
    let (tag, role) = symptom.tag();
    let now = SystemTime::now();
    let id = super::Window {
        start: now,
        end: now,
    }
    .id(role);
    let metric = |value: Option<u32>| value.map_or_else(|| "na".to_owned(), |v| v.to_string());
    let reaction = metric(s.reaction);
    let measurement = match symptom {
        Symptom::Blur => format!("visible_scale_permille={}", s.scale),
        Symptom::Lag => format!(
            "reaction_ms={reaction} queue_ms={} decode_ms={} loss_permille={}",
            metric(s.queue),
            s.decode,
            metric(s.loss.map(u32::from))
        ),
    };
    let text = format!(
        "[{}] {}\nrole={} duration_s={seconds} {measurement} rtt_ms={} fps={} kbps={}\n",
        tag.to_ascii_uppercase(),
        crate::crashreport::build_info(),
        role.name(),
        metric(s.rtt),
        s.fps,
        s.kbps,
    );
    Upload {
        id: format!("{tag}-{id}"),
        role,
        parts: vec![Part {
            kind: PartKind::Log,
            data: super::gzip(text.as_bytes()),
        }],
    }
}

fn dispatch(dir: &Path, upload: Upload) {
    let dir = dir.to_owned();
    let _ = std::thread::Builder::new()
        .name("peerdesk-quality".into())
        .spawn(move || {
            let Some(server) = ServerSettings::try_load(&dir)
                .ok()
                .and_then(|s| s.server(&ZH).ok())
            else {
                log::warn!("服务器设置无效，未发送异常摘要");
                return;
            };
            match crate::remote::upload_session_log(&dir, &server, &upload) {
                Ok(LogUpload::Stored(_)) => log::info!("异常摘要已发送 {}", upload.id),
                _ => log::warn!("异常摘要未送达 {}", upload.id),
            }
        });
}

pub(crate) fn picture_hook(dir: PathBuf) -> PictureHook {
    let detector = Mutex::new(Detector::default());
    PictureHook(Arc::new(move |scale, fps, rtt, kbps| {
        let s = Sample {
            scale,
            fps,
            rtt: (rtt != u32::MAX).then_some(rtt),
            kbps,
            ..Sample::default()
        };
        let report = detector
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observe(Instant::now(), Symptom::Blur, s);
        if let Some(upload) = report {
            dispatch(&dir, upload);
        }
    }))
}

pub(crate) fn observe_view(detector: &Mutex<Detector>, dir: &Path, event: &ViewEvent) {
    let mut state = detector.lock().unwrap_or_else(PoisonError::into_inner);
    match event {
        ViewEvent::Connected { .. } | ViewEvent::Reconnecting { .. } => state.streak = None,
        ViewEvent::Quality(q) => {
            if let Some(report) = state.observe(Instant::now(), Symptom::Lag, Sample::received(q)) {
                drop(state);
                dispatch(dir, report);
            }
        }
        ViewEvent::Notice(_)
        | ViewEvent::Clipboard(_)
        | ViewEvent::Peer(..)
        | ViewEvent::SwitchFailed { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn text(report: &Upload) -> String {
        assert!(report.encode().unwrap().len() < 4096);
        let [part] = report.parts.as_slice() else {
            panic!("only one part")
        };
        assert_eq!(part.kind, PartKind::Log);
        let mut body = String::new();
        flate2::read::GzDecoder::new(part.data.as_slice())
            .read_to_string(&mut body)
            .unwrap();
        body
    }

    #[test]
    fn low_start_recovers_but_persistent_half_size_reports_once() {
        let start = Instant::now();
        let mut d = Detector::default();
        for sec in 0..30 {
            let low = Sample {
                scale: if sec == 3 { 1000 } else { 500 },
                ..Sample::default()
            };
            let report = d.observe(start + Duration::from_secs(sec), Symptom::Blur, low);
            assert_eq!(report.is_some(), sec == 9);
            if let Some(u) = report {
                assert!(u.id.starts_with("blur-"));
                assert!(text(&u).contains("visible_scale_permille=500"));
            }
        }
    }

    #[test]
    fn unavailable_metrics_do_not_create_a_quality_report() {
        let q = LinkQuality {
            rtt_ms: u32::MAX,
            loss_permille: u16::MAX,
            queue_ms: u32::MAX,
            fps: 1,
            recv_kbps: 100,
            ..LinkQuality::default()
        };
        let sample = Sample::received(&q);
        assert!(!sample.severe(Symptom::Lag));
        let report = text(&summary(Symptom::Lag, 3, sample));
        for field in ["rtt_ms=na", "queue_ms=na", "loss_permille=na"] {
            assert!(report.contains(field));
        }
    }

    #[test]
    fn lag_needs_continuous_evidence_and_uses_only_numeric_measurements() {
        let start = Instant::now();
        let mut d = Detector::default();
        let q = LinkQuality {
            decoder: "10.0.0.1 /home/test password".to_owned(),
            reaction_ms: Some(440),
            ..LinkQuality::default()
        };
        let lag = Sample::received(&q);
        assert!(!Sample {
            rtt: Some(999),
            ..Sample::default()
        }
        .severe(Symptom::Lag));
        for sec in [0, 1, 5, 6] {
            assert!(d
                .observe(start + Duration::from_secs(sec), Symptom::Lag, lag)
                .is_none());
        }
        let u = d
            .observe(start + Duration::from_secs(7), Symptom::Lag, lag)
            .unwrap();
        assert!(u.id.starts_with("lag-"));
        let body = text(&u);
        assert!(body.contains("[LAG]") && body.contains("reaction_ms=440"));
        for private in ["10.0.0.1", "/home", "password"] {
            assert!(!body.contains(private));
        }
    }
}

#[cfg(test)]
mod integration {
    use super::*;
    use crate::sessionlog::{
        set_enabled,
        tests::{gunzip, start_server, temp},
    };

    #[test]
    fn with_regular_upload_off_the_server_receives_only_the_labelled_summary() {
        for kind in [Symptom::Blur, Symptom::Lag] {
            let (tag, _) = kind.tag();
            let dir = temp(tag);
            let client = dir.join("client");
            let store = dir.join("server");
            let (server, _signal, _rt) = start_server(&store);
            set_enabled(&client, false).unwrap();
            let settings = ServerSettings {
                addr: server.addr.to_string(),
                pin: peerdesk_net::identity::to_hex(&server.pin.unwrap()),
                account: String::new(),
            };
            settings.save(&client).unwrap();
            let logs = client.join("logs");
            std::fs::create_dir_all(&logs).unwrap();
            std::fs::write(logs.join(crate::logfile::FILE), "private 203.0.113.9").unwrap();
            let data = Sample {
                scale: 500,
                reaction: Some(451),
                ..Sample::default()
            };
            dispatch(&client, summary(kind, 8, data));
            let start = Instant::now();
            loop {
                let names = std::fs::read_dir(store.join("logs"))
                    .into_iter()
                    .flatten()
                    .flatten()
                    .flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten())
                    .map(|f| f.path())
                    .collect::<Vec<_>>();
                if let [file] = names.as_slice() {
                    let content = std::fs::read(file).unwrap();
                    if !content.is_empty() {
                        assert!(file
                            .file_name()
                            .unwrap()
                            .to_string_lossy()
                            .starts_with(&format!("quality-{tag}-")));
                        let body = gunzip(&content);
                        assert!(body.starts_with(&format!("[{}]", tag.to_ascii_uppercase())));
                        assert!(!body.contains("private") && !body.contains("203.0.113.9"));
                        break;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
