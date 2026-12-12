//! 同一条画面连接的采集与输入使用同一份显示器快照。显示器消失或换位时停止，不跟随旧序号。
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::input::InputEvent;
use peerdesk_net::host::InputSink;
use peerdesk_net::monitors::Monitor;
use peerdesk_platform::DisplayInfo;

#[cfg(test)]
pub(super) const TEST_FILE: &str = "test-two-monitors";

#[cfg(test)]
fn test_displays() -> Vec<DisplayInfo> {
    vec![
        DisplayInfo {
            index: 0,
            name: "main".into(),
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
            scale: 1.0,
            primary: true,
        },
        DisplayInfo {
            index: 1,
            name: "left".into(),
            x: -640,
            y: -120,
            width: 640,
            height: 480,
            scale: 1.0,
            primary: false,
        },
    ]
}

pub(super) fn inventory(dir: &Path) -> Vec<DisplayInfo> {
    #[cfg(test)]
    {
        if dir.join(TEST_FILE).is_file() {
            test_displays()
        } else {
            Vec::new()
        }
    }
    #[cfg(not(test))]
    {
        let _ = dir;
        peerdesk_platform::displays()
    }
}

pub(super) fn describe(d: &DisplayInfo) -> Monitor {
    Monitor::new(&d.name, d.x, d.y, d.width, d.height, d.scale)
}

fn matches_display(selected: &DisplayInfo, list: &[DisplayInfo]) -> bool {
    list.get(selected.index) == Some(selected)
}

pub(super) struct Binding {
    display: DisplayInfo,
    dir: std::path::PathBuf,
    lost: AtomicBool,
    link: Arc<peerdesk_net::Link>,
}

impl Binding {
    pub(super) fn new(display: DisplayInfo, dir: &Path, link: Arc<peerdesk_net::Link>) -> Self {
        Self {
            display,
            dir: dir.to_path_buf(),
            lost: AtomicBool::new(false),
            link,
        }
    }

    pub(super) fn check(&self) -> bool {
        if self.lost.load(Ordering::Relaxed) {
            return false;
        }
        if matches_display(&self.display, &inventory(&self.dir)) {
            return true;
        }
        self.lost.store(true, Ordering::Relaxed);
        let why = "显示器已断开或布局已变，请重新连接";
        peerdesk_net::note!(warn, "被控：{why}");
        self.link.close(why);
        false
    }

    pub(super) fn open(
        self: &Arc<Self>,
        fps: u32,
        tap: Arc<crate::local::Tap>,
        view_only: bool,
    ) -> Result<crate::source::Opened, String> {
        if !self.check() {
            return Err("显示器布局已变，请重新连接".to_owned());
        }
        let screen = crate::local::local_screen_in(&self.dir, fps, Some(&self.display))?;
        let input = crate::local::host_input(tap, self.display.index, view_only)?;
        if !self.check() {
            return Err("显示器布局已变，请重新连接".to_owned());
        }
        Ok((screen, self.guard(input)))
    }

    fn guard(self: &Arc<Self>, inner: Box<dyn InputSink>) -> Box<dyn InputSink> {
        Box::new(BoundInput {
            binding: Arc::clone(self),
            inner,
            last_check: Instant::now(),
            point: None,
            focused: !self
                .link
                .peer_caps()
                .has(peerdesk_core::proto::Caps::MONITORS),
        })
    }
}

struct BoundInput {
    binding: Arc<Binding>,
    inner: Box<dyn InputSink>,
    last_check: Instant,
    point: Option<(u16, u16)>,
    // 系统键盘总发往前台窗口。切屏后先等用户定位并点击，避免立即打进另一屏的旧窗口。
    focused: bool,
}

impl InputSink for BoundInput {
    fn inject(&mut self, event: &InputEvent) {
        // 释放动作始终送达；切换时不把鼠标按钮送到上一个屏幕停留的位置。
        if matches!(
            event,
            InputEvent::ReleaseAll
                | InputEvent::Key { down: false, .. }
                | InputEvent::MouseButton { down: false, .. }
        ) {
            self.inner.inject(event);
            return;
        }
        if self.binding.lost.load(Ordering::Relaxed) {
            return;
        }
        if !matches!(event, InputEvent::MouseMove { .. })
            || self.last_check.elapsed() >= Duration::from_millis(250)
        {
            if !self.binding.check() {
                self.inner.inject(&InputEvent::ReleaseAll);
                return;
            }
            self.last_check = Instant::now();
        }
        match event {
            InputEvent::MouseMove { x, y } => self.point = Some((*x, *y)),
            InputEvent::MouseButton { down: true, .. } | InputEvent::Wheel { .. } => {
                let Some((x, y)) = self.point else { return };
                self.inner.inject(&InputEvent::MouseMove { x, y });
                if matches!(
                    event,
                    InputEvent::MouseButton {
                        button: 0,
                        down: true
                    }
                ) {
                    self.focused = true;
                }
            }
            // 相对移动可能越过选定的屏幕，桌面端使用绝对坐标。
            InputEvent::MouseRelative { .. } => return,
            InputEvent::Key { .. } | InputEvent::Text(_) if !self.focused => return,
            InputEvent::Key { .. }
            | InputEvent::Text(_)
            | InputEvent::ReleaseAll
            | InputEvent::MouseButton { down: false, .. } => {}
        }
        self.inner.inject(event);
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_or_removing_a_monitor_invalidates_the_active_binding() {
        let list = test_displays();
        let mut selected = list.last().unwrap().clone();
        assert!(matches_display(&selected, &list));
        assert!(!matches_display(&selected, &[]));
        selected.name.push('x');
        assert!(!matches_display(&selected, &list));
        selected = list.last().unwrap().clone();
        selected.x += 1;
        assert!(!matches_display(&selected, &list));
        selected = list.last().unwrap().clone();
        selected.width /= 2;
        assert!(!matches_display(&selected, &list));
    }
}
