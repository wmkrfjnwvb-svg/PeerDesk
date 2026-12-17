// 只在隔离的本机回环中使用。两次控制输入先将白底变黑，再恢复成白色。
#[derive(Clone, Default)]
struct InputProbe {
    dark: Arc<std::sync::atomic::AtomicBool>,
    seen: Arc<Mutex<Vec<u32>>>,
}

impl InputSink for InputProbe {
    fn inject(&mut self, event: &InputEvent) {
        if let InputEvent::Text(text) = event {
            self.dark
                .store(text == "dark", std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl host::ScreenSource for InputProbe {
    fn frame(&mut self) -> Option<peerdesk_core::frame::Frame> {
        let dark = self.dark.load(std::sync::atomic::Ordering::SeqCst);
        let color = if dark { 0 } else { 0x00ff_ffff };
        Some(peerdesk_core::frame::Frame::rgb(
            peerdesk_core::screen::Screen::new(320, 192, color),
        ))
    }
}

impl controller::ScreenSink for InputProbe {
    fn present(&mut self, picture: &peerdesk_core::frame::Picture) {
        let gray = picture.to_screen().unwrap().row(8, 8, 1)[0] & 255;
        self.seen.lock().unwrap().push(gray);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn async_ownership() {
    let policy = Policy::recommended();
    let pair = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&pair).await;
    let state = InputProbe::default();
    let session = |id: &Identity| {
        let mut s = session_h264(id, &policy);
        s.caps = s.caps.with(Caps::INPUT_STAMP);
        s
    };
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session(&pair.host_id), 30, temp_dir("ownership")),
        Box::new(state.clone()),
        Box::new(state.clone()),
    ));
    let (tx, rx) = mpsc::channel(8);
    let ctrl = tokio::spawn(controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(&pair.ctrl_id),
            deadline_us: 200_000,
            duration: Some(Duration::from_millis(2000)),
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
    ));
    tokio::time::sleep(Duration::from_millis(900)).await;
    tx.send(InputEvent::Text("dark".into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(75)).await;
    tx.send(InputEvent::Text("white".into())).await.unwrap();
    let report = ctrl.await.unwrap().unwrap();
    let host = host_task.await.unwrap().unwrap();
    println!(
        "stats,{},{},{},{},{}",
        host.frames_sent,
        report.frames_delivered,
        host.video_bytes,
        report.bad_frames,
        report.frames_expired
    );
    for (index, gray) in state.seen.lock().unwrap().iter().enumerate() {
        println!("gray,{},{}", index + 1, gray);
    }
}
