//! 同一设备两次握手交换屏幕排序。选屏必须跟随原来那块输出，不能只记住序号。
#![allow(clippy::unwrap_used, clippy::panic)]
use peerdesk_core::{
    auth::Auth, crypto::Policy, frame::Picture, input::InputEvent, proto::Caps, screen::Workload,
    session::SessionConfig,
};
use peerdesk_mobile::{Event, ScreenSink, Session};
use peerdesk_net::{
    demo::DemoDesktop,
    host::{self, Admission, HostOptions, InputSink},
    monitors::Monitor,
    viewer::ViewTarget,
    Identity, Node,
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct Output;
impl ScreenSink for Output {
    fn present(&mut self, _: &Picture) {}
}
struct Keys;
impl InputSink for Keys {
    fn inject(&mut self, _: &InputEvent) {}
}

fn next_picture(session: &Session, generation: i64) -> Vec<Event> {
    let end = Instant::now() + Duration::from_secs(16);
    let mut events = vec![];
    loop {
        assert!(Instant::now() < end, "等待新屏幕超时 {events:?}");
        let Some(e) = session.next_event(Duration::from_millis(100)) else {
            continue;
        };
        assert!(!matches!(e, Event::Ended { .. }), "{e:?}");
        let done = matches!(e,Event::Presented{generation:g,width:1..,height:1..} if g==generation);
        events.push(e);
        if done {
            return events;
        }
    }
}

fn snapshot(events: &[Event], generation: i64, active: u8) -> &Event {
    let pos = |f: fn(&Event) -> bool| events.iter().position(f).unwrap();
    let start = pos(|e| matches!(e, Event::Connected { .. }));
    let auth = pos(|e| matches!(e, Event::ViewOnly { restricted: true }));
    let list = pos(|e| matches!(e, Event::Monitors { .. }));
    let peer = pos(|e| matches!(e, Event::Peer { .. }));
    assert!(start < auth && auth < list && list < peer);
    assert!(
        matches!(*events.get(start).unwrap(), Event::Connected{generation:g,..} if g==generation)
    );
    assert!(
        matches!(*events.get(list).unwrap(),Event::Monitors{generation:g,active:i,..} if g==generation&&active==i)
    );
    events.get(list).unwrap()
}

#[test]
fn read_only_phone_switches_by_identity_after_reauthentication() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let id = Identity::generate().unwrap();
    let policy = Policy::recommended();
    let node = rt
        .block_on(async { Node::bind(([127, 0, 0, 1], 0).into(), &id, &policy) })
        .unwrap();
    let addr = node.local_addr().unwrap();
    let target = ViewTarget::Addr {
        addr,
        pin: Some(id.fingerprint()),
    };
    let dir = std::env::temp_dir().join(format!(
        "peerdesk-screen-{}-{}",
        std::process::id(),
        addr.port()
    ));
    let recv = dir.join("host");
    std::fs::create_dir_all(&recv).unwrap();
    let source = Arc::new(Mutex::new(vec![]));
    let selected = Arc::clone(&source);
    rt.spawn(async move {
        let mut list = vec![
            Monitor::new("private-eDP", 0, 0, 640, 360, 1.),
            Monitor::new("private-HDMI", -800, 0, 800, 450, 1.),
        ];
        let config = SessionConfig {
            device_id: id.device_id(),
            region: "test".into(),
            caps: Caps::H264.with(Caps::TRANSPORT_CC),
            policy,
            auth: Auth::Password("pw".into()),
            binding: vec![],
        };
        while let Some(Ok(link)) = node.accept().await {
            let mut options = HostOptions::new(config.clone(), 30, recv.clone());
            options.view_only = true;
            options.monitors = list.clone();
            let Ok(Admission::Accepted(active, ())) =
                host::admit(link, options, |_| std::future::ready(Ok(()))).await
            else {
                break;
            };
            let monitor = list[active.monitor()];
            selected.lock().unwrap().push(monitor.x);
            list.reverse();
            let desktop = DemoDesktop::new(
                u16::try_from(monitor.width).unwrap(),
                u16::try_from(monitor.height).unwrap(),
                1,
            )
            .with_script(vec![(Workload::Typing, 100_000)]);
            let _ = active
                .serve_picture(Box::new(desktop), Box::new(Keys))
                .await;
        }
    });
    let phone = Session::start(dir, target, "pw", Arc::new(|| Box::new(Output)), None);
    assert!(!phone.select_monitor(1, 1));
    let first = next_picture(&phone, 1);
    assert_eq!(
        snapshot(&first, 1, 0).to_json(),
        r#"{"type":"monitors","generation":1,"active":0,"screens":[{"x":0,"y":0,"width":640,"height":360},{"x":-800,"y":0,"width":800,"height":450}]}"#
    );
    assert!(!phone.select_monitor(1, 0));
    assert!(!phone.select_monitor(1, -1));
    assert!(!phone.select_monitor(1, 2));
    assert!(phone.select_monitor(1, 1));
    assert!(!phone.select_monitor(1, 1));
    assert!(!phone.send(InputEvent::Text("禁止".to_string())));
    let second = next_picture(&phone, 2);
    snapshot(&second, 2, 0);
    assert_eq!(*source.lock().unwrap(), [0, -800]);
    assert!(!phone.set_view_only(false));
    assert!(!phone.select_monitor(1, 1));
    assert!(phone.select_monitor(2, 1));
    let third = next_picture(&phone, 3);
    snapshot(&third, 3, 0);
    assert_eq!(*source.lock().unwrap(), [0, -800, 0]);
    phone.stop();
    assert!(!phone.select_monitor(3, 1));
}
