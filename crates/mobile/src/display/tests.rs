use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

struct Output(Arc<AtomicBool>);
impl ScreenSink for Output {
    fn present(&mut self, _: &Picture) {
        self.0.store(true, Ordering::Relaxed);
    }
    fn select_monitor(&mut self, _: &[Monitor]) -> Result<u8, NetError> {
        Ok(2)
    }
    fn host_view_only(&mut self, on: bool) {
        self.0.store(on, Ordering::Relaxed);
    }
}

fn connect(d: &Arc<Display>) -> (impl ScreenSink, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let sink = Box::new(Output(Arc::new(AtomicBool::new(false))));
    (d.attach(sink, tx), rx)
}

#[test]
fn one_connection_cannot_announce_or_revoke_anothers_options() {
    let d = Arc::new(Display::new());
    let (mut old, events) = connect(&d);
    assert!(!d.set(1, 60));
    old.view_limit_supported(false);
    assert!(events.try_recv().is_err());
    let _ = old.view_fps().unwrap();
    assert_eq!(
        events.try_recv().unwrap(),
        Event::Display {
            fps: true,
            picture: false,
            resolution: false
        }
    );
    assert!(d.set(1, 144));
    assert!(!d.set(2, 2));
    let _ = old.view_picture().unwrap();
    assert!(d.set(2, 0x14));
    let (mut new, _) = connect(&d);
    assert!(!d.set(1, 360));
    assert!(!d.set(2, 0));
    assert!(old.view_fps().is_none());
    old.view_limit_supported(true);
    assert!(!d.set(3, 1));
    assert_eq!(*new.view_fps().unwrap().borrow(), ViewFps::Fps144);
    assert_eq!(new.view_picture().unwrap().borrow().code(), 0xf214);
    drop(old);
    assert!(d.set(1, 0));
    drop(new);
    assert!(!d.set(1, 30));
}

#[test]
fn rotation_keeps_the_limit_until_the_user_restores_automatic() {
    let d = Arc::new(Display::new());
    let rx = d.view();
    d.viewport(0, 0xf001);
    assert_eq!(*rx.borrow(), (0, 0));
    d.viewport(390, 844);
    let (mut display, _) = connect(&d);
    display.view_limit_supported(true);
    for limit in ViewLimit::ALL {
        assert!(d.set(3, i32::from(limit.size().1)));
        assert_eq!(*rx.borrow(), limit.request());
    }
    d.viewport(844, 390);
    assert_eq!(*rx.borrow(), (0, 0xf004));
    assert!(d.set(3, 1));
    assert_eq!(*rx.borrow(), (0, 0));
    assert!(d.set(3, 0));
    assert_eq!(*rx.borrow(), (844, 390));
    assert!(d.set(3, 720));
    drop(display);
    assert_eq!(*rx.borrow(), (844, 390));
    let (mut legacy, _) = connect(&d);
    legacy.view_limit_supported(false);
    assert_eq!(*rx.borrow(), (844, 390));
    assert!(!d.set(3, 0));
    let (mut restored, _) = connect(&d);
    restored.view_limit_supported(true);
    assert_eq!(*rx.borrow(), (0, 0xf001));
}

#[test]
fn bridge_only_accepts_defined_values_and_deduplicates_requests() {
    let d = Arc::new(Display::new());
    let (mut sink, _) = connect(&d);
    let mut fps = sink.view_fps().unwrap();
    let mut picture = sink.view_picture().unwrap();
    sink.view_limit_supported(true);
    for v in ViewFps::ALL {
        let n = i32::try_from(v.cap().unwrap_or(0)).unwrap();
        assert!(d.set(1, n));
        assert_eq!(*fps.borrow_and_update(), v);
        assert!(d.set(1, n));
        assert!(!fps.has_changed().unwrap());
    }
    for mode in [0, 16] {
        for quality in 0..=4 {
            let n = mode + quality;
            assert!(d.set(2, n));
            assert_eq!(i32::from(picture.borrow_and_update().code()), 0xf200 + n);
        }
    }
    for (k, v) in [
        (1, 59),
        (1, -1),
        (2, 5),
        (2, 21),
        (2, 256),
        (2, 0xf213),
        (2, -1),
        (3, 2),
        (3, 0xf001),
        (3, -1),
        (4, 0),
    ] {
        assert!(!d.set(k, v));
    }
    assert!(!fps.has_changed().unwrap() && !picture.has_changed().unwrap());
    assert_eq!(*d.view().borrow(), (0, 0));
}

#[test]
fn the_underlying_sink_still_chooses_monitors_and_receives_view_only_state() {
    let d = Arc::new(Display::new());
    let called = Arc::new(AtomicBool::new(false));
    let mut sink = d.attach(Box::new(Output(Arc::clone(&called))), mpsc::channel().0);
    assert_eq!(sink.select_monitor(&[]).unwrap(), 2);
    sink.host_view_only(true);
    assert!(called.load(Ordering::Relaxed));
}
