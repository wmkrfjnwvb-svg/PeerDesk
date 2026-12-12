//! 一次访问保留偏好，每次握手重新确认能力。窗口尺寸始终单独保存，旋转手机
//! 不应覆盖手选档位，切回自适应时应立即恢复最新尺寸。
use crate::{Event, ScreenSink};
use peerdesk_core::{
    frame::Picture, scale::ViewLimit, view_fps::ViewFps, view_picture::ViewPicture,
};
use peerdesk_net::{monitors::Monitor, NetError};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;

mod input;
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
    connection: u64,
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
            size: watch::channel((0, 0)).0,
            fps: watch::channel(ViewFps::Adaptive).0,
            picture: watch::channel(ViewPicture::default()).0,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn established(&self) {
        self.state().input.established();
    }

    pub(super) fn send(
        &self,
        tx: &tokio::sync::mpsc::Sender<crate::InputEvent>,
        event: crate::InputEvent,
    ) -> bool {
        self.state().input.send(tx, event)
    }

    pub(super) fn watch_only(
        &self,
        tx: &tokio::sync::mpsc::Sender<crate::InputEvent>,
        enabled: bool,
    ) -> bool {
        self.state().input.set(tx, enabled)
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
        let mut state = self.state();
        state.connection = state.connection.wrapping_add(1);
        state.support = Support::default();
        state.input.disconnect();
        update(&self.size, state.requested());
        Connection {
            display: Arc::clone(self),
            id: state.connection,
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
    id: u64,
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
        self.sink.select_monitor(list)
    }

    fn present(&mut self, picture: &Picture) {
        self.sink.present(picture);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut state = self.display.state();
        if state.connection == self.id {
            state.support = Support::default();
            state.input.disconnect();
            update(&self.display.size, state.requested());
        }
    }
}
