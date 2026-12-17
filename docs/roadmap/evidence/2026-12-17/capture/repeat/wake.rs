// 接在回环测试后面。以主机第一次取图为原点，定时更新两次画面。
#[derive(Clone, Default)]
struct WakeTimes {
    origin: Arc<std::sync::OnceLock<std::time::Instant>>,
    color: Arc<std::sync::atomic::AtomicU32>,
    log: Arc<Mutex<Vec<(&'static str, u64, u32)>>>,
}

impl WakeTimes {
    fn trace(&self, event: &'static str, value: u32) {
        let at = self.origin.get().unwrap().elapsed().as_micros() as u64;
        self.log.lock().unwrap().push((event, at, value));
    }
}

struct WakeStream {
    state: WakeTimes,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl host::ScreenSource for WakeStream {
    fn frame(&mut self) -> Option<peerdesk_core::frame::Frame> {
        use std::sync::atomic::Ordering::SeqCst;
        if let Some(wake) = self.wake.take() {
            let start = std::time::Instant::now();
            self.state.origin.set(start).unwrap();
            let state = self.state.clone();
            std::thread::spawn(move || {
                let repetitions = std::env::var("COUNT").unwrap().parse::<u64>().unwrap();
                for index in 0..repetitions {
                    for (offset, color) in [(1_020_000, 255), (1_060_000, 0)] {
                        let us = offset + index * 1_000_000;
                        std::thread::sleep(
                            Duration::from_micros(us).saturating_sub(start.elapsed()),
                        );
                        state.color.store(color, SeqCst);
                        state.trace("wake", color);
                        wake();
                    }
                }
            });
        }
        let color = self.state.color.load(SeqCst);
        self.state.trace("read", color);
        if self.state.origin.get().unwrap().elapsed()
            >= Duration::from_millis(
                std::env::var("COUNT").unwrap().parse::<u64>().unwrap() * 1000 + 750,
            )
        {
            return None;
        }
        Some(peerdesk_core::frame::Frame::rgb(
            peerdesk_core::screen::Screen::new(320, 240, color * 0x010101),
        ))
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.wake = Some(wake);
    }
}

impl controller::ScreenSink for WakeTimes {
    fn present(&mut self, picture: &peerdesk_core::frame::Picture) {
        let value = picture.to_screen().unwrap().row(32, 32, 1)[0] & 255;
        self.trace("shown", value);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::print_stdout)]
async fn retry_after_wake() {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let state = WakeTimes::default();
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(
            session_h264(&p.host_id, &policy),
            10,
            temp_dir("retry-wake"),
        ),
        Box::new(WakeStream {
            state: state.clone(),
            wake: None,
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
            duration: Some(Duration::from_secs(180)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(state.clone()),
        rx,
        None,
    )
    .await
    .unwrap();
    let ended = host_task.await.unwrap().unwrap();
    assert_eq!(ended.end, "画面来源结束");
    let events = state.log.lock().unwrap();
    for (kind, at, value) in events.iter() {
        println!("trace,{kind},{at},{value}");
    }
    println!(
        "stats,{},{},{},{},{}",
        ended.frames_sent,
        report.frames_delivered,
        ended.video_bytes,
        report.bad_frames,
        report.frames_expired
    );
    let white = events
        .iter()
        .position(|(k, _, v)| *k == "shown" && *v > 215)
        .unwrap();
    let black = events[white + 1..]
        .iter()
        .find(|(k, _, v)| *k == "shown" && *v < 40)
        .unwrap();
    let revert = events
        .iter()
        .find(|(k, _, v)| *k == "wake" && *v == 0)
        .unwrap();
    println!("delay,{}", black.1 - revert.1);
}
