//! 一次访问保留偏好，每次握手重新确认能力。窗口尺寸始终单独保存，旋转手机
//! 不应覆盖手选档位，切回自适应时应立即恢复最新尺寸。
use crate::{Event, ScreenSink};
use peerdesk_core::{
    frame::Picture, scale::ViewLimit, view_fps::ViewFps, view_picture::ViewPicture,
};
use peerdesk_net::{identity::DisplayKey, monitors::Monitor, NetError};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;

mod input;
pub(crate) mod screens;
use crate::InputEvent;
use tokio::sync::mpsc as queue;
#[cfg(test)]
mod tests;

type Size = (u16, u16);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Support {
    fps: bool,
    picture: bool,
    resolution: bool,
}

#[derive(Debug, Default)]
struct State {
    connection: i64,
    peer: Option<DisplayKey>,
    screens: screens::Screens,
    controls: Option<queue::Sender<InputEvent>>,
    input: input::Input,
    support: Support,
    viewport: Size,
    preset: Option<Size>,
}

impl State {
    fn requested(&self) -> Size {
        if self.support.resolution {
            self.preset.unwrap_or(self.viewport)
        } else {
            self.viewport
        }
    }
}

#[derive(Debug)]
pub(super) struct Display {
    state: Mutex<State>,
    restart: watch::Sender<()>,
    size: watch::Sender<Size>,
    fps: watch::Sender<ViewFps>,
    picture: watch::Sender<ViewPicture>,
}

fn update<T: PartialEq + Copy>(tx: &watch::Sender<T>, value: T) {
    tx.send_if_modified(|current| {
        let changed = *current != value;
        *current = value;
        changed
    });
}

impl Display {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::default(),
            restart: watch::channel(()).0,
            size: watch::channel((0, 0)).0,
            fps: watch::channel(ViewFps::Adaptive).0,
            picture: watch::channel(ViewPicture::default()).0,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn established(&self) -> Option<DisplayKey> {
        let mut state = self.state();
        state.input.established();
        state.peer
    }

    pub(super) fn begin(&self, peer: &str) -> i64 {
        let mut state = self.state();
        let next = DisplayKey::for_peer(peer);
        // 在新 sink 订阅之前隔离上台电脑的请求。旋转后的物理窗口尺寸仍属于手机。
        if next.is_none() || state.peer != next {
            state.preset = None;
            state.screens = screens::Screens::default();
            update(&self.fps, ViewFps::Adaptive);
            update(&self.picture, ViewPicture::default());
        }
        state.peer = next;
        state.connection = state.connection.saturating_add(1);
        state.support = Support::default();
        state.input.disconnect();
        state.screens.clear();
        update(&self.size, state.requested());
        state.connection
    }

    #[cfg(any(test, target_os = "ios"))]
    pub(super) fn generation(&self) -> i64 {
        self.state().connection
    }

    pub(super) fn restart(&self) -> watch::Receiver<()> {
        self.restart.subscribe()
    }

    pub(super) fn select(&self, generation: i64, index: i32) -> bool {
        let mut state = self.state();
        if state.connection != generation || !state.input.authenticated() {
            return false;
        }
        let Some(target) = state.screens.requested(index) else {
            return false;
        };
        if !state.input.watching() {
            let Some(tx) = state.controls.as_ref() else {
                return false;
            };
            if tx.try_send(InputEvent::ReleaseAll).is_err() {
                return false;
            }
        }
        if self.restart.send(()).is_err() {
            return false;
        }
        state.screens.reserve(target);
        state.input.disconnect();
        state.controls = None;
        state.support = Support::default();
        true
    }

    pub(super) fn open_input(&self) -> queue::Receiver<InputEvent> {
        let (tx, rx) = queue::channel(crate::INPUT_QUEUE);
        self.state().controls = Some(tx);
        rx
    }

    pub(super) fn send(&self, event: InputEvent) -> bool {
        let state = self.state();
        state
            .controls
            .as_ref()
            .is_some_and(|tx| state.input.send(tx, event))
    }

    pub(super) fn watch_only(&self, enabled: bool) -> bool {
        let mut state = self.state();
        let State {
            input, controls, ..
        } = &mut *state;
        controls.as_ref().is_some_and(|tx| input.set(tx, enabled))
    }

    pub(super) fn watching(&self) -> bool {
        self.state().input.watching()
    }

    pub(super) fn view(&self) -> watch::Receiver<Size> {
        self.size.subscribe()
    }

    pub(super) fn attach(
        self: &Arc<Self>,
        sink: Box<dyn ScreenSink>,
        events: mpsc::Sender<Event>,
    ) -> impl ScreenSink {
        Connection {
            display: Arc::clone(self),
            id: self.state().connection,
            first: true,
            sink,
            events,
        }
    }

    pub(super) fn viewport(&self, w: u16, h: u16) {
        let mut state = self.state();
        // 平台尺寸不能冒充宽度为 0 的协议命令。
        state.viewport = if w == 0 || h == 0 { (0, 0) } else { (w, h) };
        update(&self.size, state.requested());
    }

    pub(super) fn set(&self, kind: i32, value: i32) -> bool {
        let mut state = self.state();
        match kind {
            1 if state.support.fps => {
                let Some(rate) = ViewFps::ALL
                    .into_iter()
                    .find(|r| i32::try_from(r.cap().unwrap_or(0)) == Ok(value))
                else {
                    return false;
                };
                update(&self.fps, rate);
            }
            2 if state.support.picture => {
                let Ok(choice) = u8::try_from(value) else {
                    return false;
                };
                let Some(picture) = ViewPicture::from_code(0xf200 | u16::from(choice)) else {
                    return false;
                };
                update(&self.picture, picture);
            }
            3 if state.support.resolution => {
                state.preset = match value {
                    0 => None,
                    1 => Some((0, 0)),
                    _ => {
                        let Some(limit) = ViewLimit::ALL
                            .into_iter()
                            .find(|l| i32::from(l.size().1) == value)
                        else {
                            return false;
                        };
                        Some(limit.request())
                    }
                };
                update(&self.size, state.requested());
            }
            _ => return false,
        }
        true
    }
}

struct Connection {
    display: Arc<Display>,
    id: i64,
    first: bool,
    sink: Box<dyn ScreenSink>,
    events: mpsc::Sender<Event>,
}

impl Connection {
    fn announce(&self, change: impl FnOnce(&mut Support)) -> bool {
        let mut state = self.display.state();
        if state.connection != self.id {
            return false;
        }
        let before = state.support;
        change(&mut state.support);
        if before != state.support {
            let Support {
                fps,
                picture,
                resolution,
            } = state.support;
            update(&self.display.size, state.requested());
            let _ = self.events.send(Event::Display {
                fps,
                picture,
                resolution,
            });
        }
        true
    }
}

impl ScreenSink for Connection {
    fn host_view_only(&mut self, restricted: bool) {
        self.sink.host_view_only(restricted);
        let mut state = self.display.state();
        if state.connection == self.id {
            state.input.host(restricted);
            let _ = self.events.send(Event::ViewOnly { restricted });
        }
    }

    fn view_limit_supported(&mut self, supported: bool) {
        self.sink.view_limit_supported(supported);
        self.announce(|s| s.resolution = supported);
    }

    fn view_fps(&mut self) -> Option<watch::Receiver<ViewFps>> {
        self.announce(|s| s.fps = true)
            .then(|| self.display.fps.subscribe())
    }

    fn view_picture(&mut self) -> Option<watch::Receiver<ViewPicture>> {
        self.announce(|s| s.picture = true)
            .then(|| self.display.picture.subscribe())
    }

    fn select_monitor(&mut self, list: &[Monitor]) -> Result<u8, NetError> {
        let initial = self.sink.select_monitor(list)?;
        let mut state = self.display.state();
        if state.connection != self.id {
            return Err(NetError::Connect("选屏已过期".into()));
        }
        let active = state.screens.accept(list, initial)?;
        if list.len() >= 2 {
            let _ = self.events.send(Event::Monitors {
                generation: self.id,
                active,
                screens: list.to_vec(),
            });
        }
        Ok(active)
    }

    fn present(&mut self, picture: &Picture) {
        self.sink.present(picture);
        if self.first {
            self.first = false;
            let (width, height) = picture.size();
            let _ = self.events.send(Event::Presented {
                generation: self.id,
                width,
                height,
            });
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut state = self.display.state();
        if state.connection == self.id {
            state.support = Support::default();
            state.input.disconnect();
            state.screens.clear();
            update(&self.display.size, state.requested());
        }
    }
}
