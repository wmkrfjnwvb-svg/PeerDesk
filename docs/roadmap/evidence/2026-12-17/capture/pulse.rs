// 接在 crates/net/tests/loopback.rs 后面，共用真实加密和编解码的回环工具。
#[derive(Default, Clone)]
struct PulseSink {
    pixels: Arc<Mutex<Vec<u8>>>,
    changed: Arc<Mutex<Option<std::time::Instant>>>,
    white_at: Arc<Mutex<Option<std::time::Instant>>>,
}

impl controller::ScreenSink for PulseSink {
    fn present(&mut self, picture: &peerdesk_core::frame::Picture) {
        let presented = std::time::Instant::now();
        let value = picture.to_screen().unwrap().row(32, 32, 1)[0] & 255;
        if value > 215 {
            self.white_at.lock().unwrap().get_or_insert(presented);
        }
        self.pixels
            .lock()
            .unwrap()
            .push(u8::try_from(value).unwrap());
    }
}

struct PulseSource {
    paired: bool,
    pulse: bool,
    changed: Arc<Mutex<Option<std::time::Instant>>>,
    reads: usize,
    delivered: u64,
}

impl host::ScreenSource for PulseSource {
    fn frame(&mut self) -> Option<peerdesk_core::frame::Frame> {
        self.reads += 1;
        // 先稳定一秒。第 11 次变白，单拍版在下次采集恢复黑色，持续版保持白色。
        let color = match self.reads {
            1..=10 => 0,
            11 => {
                self.delivered = 2;
                *self.changed.lock().unwrap() = Some(std::time::Instant::now());
                0x00ff_ffff
            }
            12..=19 if !self.pulse => 0x00ff_ffff,
            12..=19 => {
                self.delivered = 3;
                0
            }
            _ => return None,
        };
        Some(peerdesk_core::frame::Frame::rgb(
            peerdesk_core::screen::Screen::new(320, 240, color),
        ))
    }
    fn change_seq(&self) -> Option<u64> {
        Some(self.delivered)
    }
    fn sample(&mut self) -> Option<host::ScreenSample> {
        let previous = self.change_seq();
        let frame = self.frame()?;
        let change_seq = if self.paired {
            self.change_seq()
        } else {
            previous
        };
        Some(host::ScreenSample {
            frame,
            change_seq,
            generation: 1,
        })
    }
}

#[allow(clippy::print_stdout)]
async fn pulse_session(paired: bool, pulse: bool) -> Vec<u8> {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let sink = PulseSink::default();
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(
            session_h264(&p.host_id, &policy),
            10,
            temp_dir("pulse-sample"),
        ),
        Box::new(PulseSource {
            paired,
            pulse,
            changed: sink.changed.clone(),
            reads: 0,
            delivered: 1,
        }),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session_h264(&p.ctrl_id, &policy),
            deadline_us: 200_000,
            duration: Some(Duration::from_secs(5)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(sink.clone()),
        rx,
        None,
    )
    .await
    .unwrap();
    let ended = host_task.await.unwrap().unwrap();
    assert_eq!(ended.end, "画面来源结束");
    assert!(report.frames_delivered > 0);
    let values = sink.pixels.lock().unwrap().clone();
    let changed = sink.changed.lock().unwrap().unwrap();
    let us = sink
        .white_at
        .lock()
        .unwrap()
        .map(|t| t.duration_since(changed).as_micros());
    let shown = us.map_or_else(|| "NA".to_owned(), |v| v.to_string());
    println!(
        "sample,{pulse},{paired},{shown},{},{},{},{},{},{}",
        ended.frames_sent,
        report.frames_delivered,
        ended.video_bytes,
        report.bad_frames,
        report.frames_expired,
        values
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("|")
    );
    assert!(values.first().is_some_and(|v| *v < 40));
    if pulse {
        assert!(values.last().is_some_and(|v| *v < 40));
    } else {
        assert!(values.last().is_some_and(|v| *v > 215));
    }
    values
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::print_stdout)]
async fn sample_pulse() {
    let reverse = std::env::var_os("REVERSE").is_some();
    println!("begin");
    for pulse in [true, false] {
        for paired in [reverse, !reverse] {
            let pixels = pulse_session(paired, pulse).await;
            if paired {
                assert!(pixels.iter().any(|v| *v > 215));
            }
        }
    }
}
