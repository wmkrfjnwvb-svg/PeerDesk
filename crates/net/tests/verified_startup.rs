//! 显式选择首图实验。只给回环对端一张合成 RGB，双方使用真实 QUIC 和 OpenH264。
#![cfg(feature = "soft")]

use peerdesk_core::{
    auth::Auth, crypto::Policy, frame::Picture, proto::Caps, screen::Screen, session::SessionConfig,
};
use peerdesk_net::{
    controller::{self, ControllerOptions, DecoderFactory, EstablishedHook, ScreenSink},
    host::{serve_verified_startup, HostOptions},
    Identity, Node,
};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;
struct Sink(Arc<AtomicUsize>);
impl ScreenSink for Sink {
    fn present(&mut self, picture: &Picture) {
        assert_eq!(picture.size(), (640, 360));
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Native,
    Blurry,
    WrongPassword,
    OldPeer,
    WrongPin,
    Open,
    NoH264,
}

async fn check(case: Case) -> TestResult {
    let policy = Policy::recommended();
    let (hid, cid) = (Identity::generate()?, Identity::generate()?);
    let hn = Node::bind(([127, 0, 0, 1], 0).into(), &hid, &policy)?;
    let cn = Node::bind(([127, 0, 0, 1], 0).into(), &cid, &policy)?;
    let pin = hid.fingerprint();
    let (cl, hl) = tokio::join!(cn.connect(hn.local_addr()?, Some(&pin)), hn.accept());
    let caps = Caps::H264.with(Caps::TRANSPORT_CC).with(Caps::STAGE_TIMING);
    let config = |id: &Identity| SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps,
        policy: policy.clone(),
        auth: Auth::Password("loopback-only".into()),
        binding: Vec::new(),
    };
    let mut host = HostOptions::new(config(&hid), 30, std::env::temp_dir());
    if case == Case::Open {
        host.session.auth = Auth::Open;
    }
    let expected = if case == Case::WrongPin {
        hid.fingerprint()
    } else {
        cid.fingerprint()
    };
    let source = if case == Case::Blurry {
        let mut seed = 7_u64;
        let pixels = (0..640 * 360)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                u32::try_from(seed >> 40)
            })
            .collect::<Result<Vec<_>, _>>()?;
        Screen::from_pixels(640, 360, pixels)?
    } else {
        let mut s = Screen::new(640, 360, 0xe0_e0_e0);
        for x in (0..640).step_by(16) {
            s.fill(x, 16, 7, 300, 0x10_20_30);
        }
        s
    };
    let mut session = config(&cid);
    if case == Case::WrongPassword {
        session.auth = Auth::Password("incorrect".into());
    }
    if case == Case::OldPeer {
        session.caps = Caps::H264.with(Caps::TRANSPORT_CC);
    }
    if case == Case::NoH264 {
        session.caps = Caps::STAGE_TIMING.with(Caps::TRANSPORT_CC);
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let accepted = Arc::clone(&calls);
    let shows = Arc::new(AtomicUsize::new(0));
    let opts = ControllerOptions {
        session,
        deadline_us: 250_000,
        duration: Some(Duration::from_secs(6)),
        clipboard: None,
        on_established: Some(EstablishedHook(Arc::new(move |_, _| {
            accepted.fetch_add(1, Ordering::Relaxed);
        }))),
        audio: None,
        on_quality: None,
        on_link: None,
        view: None,
        record: None,
        decoder: Some(DecoderFactory(Arc::new(|| {
            Ok(Box::new(peerdesk_media::H264Decoder::new()?))
        }))),
    };
    let (_input, rx) = tokio::sync::mpsc::channel(1);
    let (sent, received) = tokio::join!(
        serve_verified_startup(hl.ok_or("回环未接受连接")??, host, expected, source),
        controller::run(cl?, opts, Box::new(Sink(Arc::clone(&shows))), rx, None)
    );
    if case == Case::Native {
        let report = sent?;
        let received = received?;
        assert!(report.luma_psnr >= 38.0);
        assert_eq!(report.encoded_bytes, received.video_bytes);
        assert!(received.first_frame.is_some() && received.frames_delivered == 1);
        assert_eq!(received.bad_frames, 0);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(shows.load(Ordering::Relaxed), 1);
        let screen = received.screen.ok_or("没有收到原尺寸首图")?;
        assert_eq!((screen.width(), screen.height()), (640, 360));
        assert_ne!(screen.pixels().first(), screen.pixels().get(16 * 640));
    } else {
        let why = sent.err().ok_or("首图验收失败却返回了成功")?.to_string();
        let peer = received.err().ok_or("控制端误报成功")?.to_string();
        if case == Case::Blurry {
            assert!(
                why.contains("38 dB") && peer.contains("38 dB"),
                "{why} / {peer}"
            );
        }
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert_eq!(shows.load(Ordering::Relaxed), 0);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_startup_sends_the_checked_native_idr_over_quic() -> TestResult {
    tokio::time::timeout(Duration::from_secs(12), check(Case::Native)).await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_startup_rejects_before_accept_or_display() -> TestResult {
    for case in [
        Case::Blurry,
        Case::WrongPassword,
        Case::OldPeer,
        Case::WrongPin,
        Case::Open,
        Case::NoH264,
    ] {
        tokio::time::timeout(Duration::from_secs(12), check(case)).await??;
    }
    Ok(())
}
