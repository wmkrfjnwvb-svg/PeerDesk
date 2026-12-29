#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use crate::{device_target, ScreenSink, Session, SinkFactory};
use peerdesk_core::frame::Picture;
use peerdesk_net::service::SignalService;
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

#[test]
fn rgba_respects_padding_and_revoke_discards_the_screen() {
    let surface = Projection::new(2, 2).unwrap();
    let mut source = Source::new(surface.clone());
    assert!(Projection::new(1282, 2).is_none());
    assert!(Projection::new(3, 2).is_none());
    assert!(!surface.submit(&[0; 16], 3, 4));
    assert!(!surface.submit(&[0; 12], 8, 4));
    assert!(!surface.submit(&[0; 16], usize::MAX, 4));
    let bytes = [
        1, 2, 3, 255, 4, 5, 6, 255, 88, 88, 88, 88, 7, 8, 9, 255, 10, 11, 12,
    ];
    assert!(surface.submit(&bytes, 12, 4));
    let screen = source.frame().unwrap().to_screen().unwrap();
    assert_eq!(screen.pixels(), &[0x010203, 0x040506, 0x070809, 0x0a0b0c]);
    assert!(surface.submit(&[4; 16], 8, 4));
    assert_eq!(
        source.change_seq(),
        Some(1),
        "尚未取走的帧不能冒充上一帧的序号"
    );
    assert!(source.frame().is_some());
    assert_eq!(source.change_seq(), Some(2));
    assert_eq!(source.native_size(), Some((2, 2)));
    surface.active.store(false, Ordering::Release);
    assert!(!surface.submit(&bytes, 12, 4));
    assert!(source.frame().is_none());
    assert_eq!(source.picture_epoch(), None);
}

#[test]
fn sharing_never_includes_file_terminal_or_unattended_permissions() {
    let identity = Identity::generate().unwrap();
    let secret = password().unwrap();
    assert_eq!(secret.len(), 10);
    assert_ne!(secret, password().unwrap());
    for input in [true, false] {
        let opts = options(&identity, PathBuf::new(), &secret, input);
        assert_eq!(opts.view_only, !input);
        assert_eq!(opts.permissions.input, input);
        assert!(opts.trusted.is_empty() && opts.power.is_none());
        assert!(
            !opts.permissions.files
                && !opts.permissions.clipboard
                && !opts.permissions.terminal
                && !opts.permissions.audio
        );
        assert!(matches!(opts.session.auth, Auth::Password(_)));
    }
}

struct Count(Arc<AtomicUsize>);
impl ScreenSink for Count {
    fn present(&mut self, _: &Picture) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

fn until(host: &mut Host, kind: &str) -> String {
    let start = Instant::now();
    loop {
        if let Some(event) = host.poll() {
            if event.contains(&format!(r#""type":"{kind}""#)) {
                return event;
            }
            assert!(!event.contains(r#""type":"error""#), "手机协助意外出错");
        }
        assert!(start.elapsed() < Duration::from_secs(20), "未收到 {kind}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn registered_phone_accepts_one_authenticated_picture_and_stops_on_release() {
    exercise_sharing(true, false);
}

#[test]
fn viewing_a_phone_never_grants_input_even_if_the_controller_requests_it() {
    exercise_sharing(false, false);
}

#[test]
fn peer_access_pins_the_shared_screen_and_respects_view_only() {
    exercise_sharing(false, true);
    exercise_sharing(true, true);
}
fn exercise_sharing(input: bool, own: bool) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .unwrap();
    let (node, _server) = runtime.block_on(async {
        let node = Arc::new(
            Node::bind(
                (Ipv4Addr::LOCALHOST, 0).into(),
                &Identity::generate().unwrap(),
                &Policy::recommended(),
            )
            .unwrap(),
        );
        let server = SignalService::start(node.clone(), None);
        (node, server)
    });
    let dir = std::env::temp_dir().join(format!(
        "peerdesk-assist-{input}-{own}-{}",
        std::process::id()
    ));
    let server = node.local_addr().unwrap().to_string();
    let mut host = if own {
        Host::start_on(
            dir.join("host"),
            server.clone(),
            320,
            240,
            input,
            resolve_server(&server).unwrap(),
        )
    } else {
        Host::start(dir.join("host"), server.clone(), 320, 240, input)
    }
    .unwrap();
    let ready = until(&mut host, "ready");
    let field = |key: &str| {
        ready
            .split_once(&format!(r#""{key}":""#))
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap()
            .to_owned()
    };
    let mut target = device_target(&server, &field("code")).unwrap();
    let secret = if own {
        let ticket = format!("p0.{}", "a".repeat(64));
        if let crate::ViewTarget::Device { device, .. } = &mut target {
            *device = crate::Lookup::Device(
                peerdesk_net::identity::parse_hex(&field("fingerprint")).unwrap(),
            );
        }
        host.set_lease(ticket.clone(), format!("p1.{}", "b".repeat(64)), 90);
        ticket
    } else {
        field("password")
    };
    assert!(host.frame(&vec![127; 320 * 240 * 4], 320 * 4, 4));
    let seen = Arc::new(AtomicUsize::default());
    let observe = seen.clone();
    let sink: SinkFactory = Arc::new(move || Box::new(Count(observe.clone())));
    let client = Session::start(dir.join("controller"), target, &secret, sink, None);
    until(&mut host, "connected");
    let start = Instant::now();
    while seen.load(Ordering::Relaxed) == 0 {
        assert!(start.elapsed() < Duration::from_secs(12), "未解码手机画面");
        std::thread::sleep(Duration::from_millis(20));
    }
    let action = InputEvent::MouseMove { x: 123, y: 456 };
    if input {
        assert!(client.send(action));
        let message = until(&mut host, "move");
        assert!(message.contains(r#""x":123,"y":456"#));
    } else {
        let start = Instant::now();
        loop {
            if let Some(crate::Event::ViewOnly { restricted: true }) =
                client.next_event(Duration::from_millis(50))
            {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(4), "未收到仅观看限制");
        }
        let _ = client.set_view_only(false);
        assert!(!client.send(action));
    }
    client.stop();
    until(&mut host, "ended");
    drop(host);
    drop(client);
    node.close();
    let _ = std::fs::remove_dir_all(dir);
}
