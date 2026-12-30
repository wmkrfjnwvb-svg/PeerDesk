//! 同一轮的全部画面先生成，编解码、排队与丢包均不能决定下一幅源图。
//! 标记的上下两行互为反色。只有两行都读出、互补且编号存在才可匹配。
use super::content::{Action, RealisticDesktop};
use peerdesk_core::input::InputEvent;
use peerdesk_core::screen::Screen;
use std::sync::Arc;
use std::time::Duration;

pub(super) const WIDTH: u16 = 640;
pub(super) const HEIGHT: u16 = 360;
const CELL: u16 = 12;
const BITS: u16 = 9;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Scene {
    Switch,
    Scroll,
    Motion,
}

impl Scene {
    pub(super) fn selected() -> Self {
        match std::env::var("PEERDESK_CROSS_SCENE").as_deref() {
            Ok("switch") | Err(std::env::VarError::NotPresent) => Self::Switch,
            Ok("scroll") => Self::Scroll,
            Ok("motion") => Self::Motion,
            value => panic!("未知桌面 {value:?}"),
        }
    }

    // 沿用 office_latency 的合成文本命令。滚轮使用连续事件，不能获得离散输入戳。
    // 合成查看器每个滚轮事件滚动一个步长，增量的绝对值携带操作号。
    pub(super) fn input(self, op: u8) -> InputEvent {
        match self {
            Self::Scroll => InputEvent::Wheel {
                dx: 0,
                dy: -i16::from(op),
            },
            Self::Switch | Self::Motion => InputEvent::Text(op.to_string()),
        }
    }

    pub(super) fn decode(self, input: &InputEvent) -> Option<u8> {
        match (self, input) {
            (Self::Scroll, InputEvent::Wheel { dx: 0, dy }) => u8::try_from(dy.checked_neg()?).ok(),
            (Self::Switch | Self::Motion, InputEvent::Text(s)) => s.parse().ok(),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Step {
    pub op: u8,
    pub offset_ms: u64,
    pub subframe: u64,
}

impl Step {
    pub(super) fn response(self) -> Duration {
        Duration::from_millis(1 + u64::from(self.op) * 7 % 15)
            + Duration::from_micros(self.subframe * 1_000_000 / 30)
    }

    pub(super) fn due(self) -> Duration {
        Duration::from_millis(self.offset_ms) + self.response()
    }
}

pub(super) fn timeline(scene: Scene) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut op = 0;
    for slot in 0..48 {
        // 与办公回放同一输入时刻。视频以 30 Hz 补帧，下一笔操作前留出重绘相位差。
        let bursts: &[(u64, u64)] = if slot < 24 {
            &[(0, 5)]
        } else {
            &[(0, 1), (43, 4)]
        };
        for &(delta, n) in bursts {
            op += 1;
            let count = if scene == Scene::Motion { n } else { 1 };
            for subframe in 0..count {
                steps.push(Step {
                    op,
                    offset_ms: slot * 173 + delta,
                    subframe,
                });
            }
        }
    }
    steps
}

pub(super) fn stamp(screen: &mut Screen, id: u16) {
    assert!(id < 1 << BITS);
    for bit in 0..BITS {
        let value = if id & (1 << bit) == 0 { 0 } else { 0xffffff };
        screen.fill(bit * CELL, 0, CELL, CELL, value);
        screen.fill(bit * CELL, CELL, CELL, CELL, value ^ 0xffffff);
    }
}

pub(super) fn identify(screen: &Screen) -> Option<u16> {
    let scaled = |v, size, native| {
        u16::try_from(u32::from(v) * u32::from(size) / u32::from(native)).unwrap()
    };
    let mut id = 0;
    for bit in 0..BITS {
        let x = scaled(bit * CELL + CELL / 2, screen.width(), WIDTH);
        let read = |row: u16| {
            let y = scaled(row * CELL + CELL / 2, screen.height(), HEIGHT);
            let g = (*screen.row(x, y, 1).first()? >> 8) & 255;
            match g {
                0..=79 => Some(false),
                176..=255 => Some(true),
                _ => None,
            }
        };
        let top = read(0)?;
        if top == read(1)? {
            return None;
        }
        id |= u16::from(top) << bit;
    }
    Some(id)
}

pub(super) fn render(scene: Scene, plan: &[Step], seed: u64) -> Vec<Arc<Screen>> {
    let mut desk = RealisticDesktop::new(WIDTH, HEIGHT, seed).unwrap();
    let initial = desk.screen().clone();
    let mut screens = vec![initial.clone()];
    for step in plan {
        match scene {
            Scene::Switch => {
                if step.op == 1 {
                    assert!(desk.step(Action::Switching).unwrap());
                }
                // 同一个桌面打开与收起弹窗，避免反复执行幂等的 Switching。
                if step.op.is_multiple_of(2) {
                    screens.push(initial.clone());
                    continue;
                }
            }
            Scene::Scroll => assert!(desk.step(Action::Scrolling).unwrap()),
            Scene::Motion => {
                // 每次输入在视频播放期间移动文档窗口，后续子帧只推进视频。
                if step.subframe == 0 {
                    assert!(desk.step(Action::Dragging).unwrap());
                }
                assert!(desk
                    .video_at(u32::try_from(screens.len()).unwrap() * 2)
                    .unwrap());
            }
        }
        screens.push(desk.screen().clone());
    }
    screens
        .into_iter()
        .enumerate()
        .map(|(id, mut frame)| {
            stamp(&mut frame, u16::try_from(id).unwrap());
            Arc::new(frame)
        })
        .collect()
}
