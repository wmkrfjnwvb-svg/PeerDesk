use super::*;
use crate::gui::{i18n::ZH, presence::Presence};
use egui::{pos2, Event, Key, PointerButton, Pos2};

fn fixture() -> Device {
    Device {
        id: Id::parse("b").unwrap(),
        addr: "123456789".into(),
        name: "Studio".into(),
        pin: String::new(),
        os: PeerOs::Mac,
        alias: String::new(),
        favorite: false,
        group: None,
        last_used: 123,
        modified: 0,
        fingerprint: String::new(),
        last_seen: 0,
    }
}

pub(super) fn press(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(super) fn click(pos: Pos2, button: PointerButton) -> Vec<Event> {
    let mouse = |pressed| Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    vec![Event::PointerMoved(pos), mouse(true), mouse(false)]
}

fn run(online: bool, open: OpenState, frames: Vec<Vec<Event>>) -> (bool, Vec<Act>) {
    let ctx = egui::Context::default();
    let _ = theme::install(&ctx);
    let device = fixture();
    let status = if online {
        Presence::Online
    } else {
        Presence::Offline { last_seen: 0 }
    };
    let row = history::row(&device, &status, 123, &ZH);
    let mut actions = Vec::new();
    for events in std::iter::once(vec![]).chain(frames) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(896., 540.),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    history_row(
                        ui,
                        &Palette::LIGHT,
                        &ZH,
                        &row,
                        (true, open),
                        Some((&device, &[])),
                        &mut actions,
                    );
                });
        });
    }
    (egui::Popup::is_any_open(&ctx), actions)
}

#[test]
fn right_click_on_the_device_opens_the_menu_without_connecting() {
    let pos = pos2(94., 18.);
    for button in [PointerButton::Primary, PointerButton::Secondary] {
        let (shown, actions) = run(true, OpenState::default(), vec![click(pos, button), vec![]]);
        assert_eq!(shown, button == PointerButton::Secondary);
        assert!(actions.is_empty());
    }
}

#[test]
fn keyboard_activation_respects_offline_and_already_open_windows() {
    let activate = |online, open| {
        run(
            online,
            open,
            vec![vec![press(Key::Tab)], vec![], vec![press(Key::Enter)]],
        )
        .1
    };
    let closed = OpenState::default();
    assert!(matches!(
        activate(true, closed).as_slice(),
        [Act::Connect(_)]
    ));
    assert!(matches!(
        activate(false, closed).as_slice(),
        [Act::Reason(_)]
    ));
    assert!(matches!(
        activate(
            false,
            OpenState {
                remote: true,
                ..closed
            }
        )
        .as_slice(),
        [Act::Connect(_)]
    ));
}

#[test]
fn menu_skips_offline_shortcuts_but_keeps_running_windows_available() {
    let choose = |y, online, open| {
        run(
            online,
            open,
            vec![
                click(pos2(94., 18.), PointerButton::Secondary),
                vec![],
                vec![],
                click(pos2(154., y), PointerButton::Primary),
            ],
        )
        .1
    };
    let closed = OpenState::default();
    for (y, tool) in [(116., Intent::Terminal), (150., Intent::Files)] {
        assert!(choose(y, false, closed).is_empty());
        let running = OpenState {
            terminal: tool == Intent::Terminal,
            files: tool == Intent::Files,
            ..closed
        };
        for actions in [choose(y, true, closed), choose(y, false, running)] {
            assert!(matches!(
                (actions.as_slice(), tool),
                ([Act::Terminal(_)], Intent::Terminal) | ([Act::Files(_)], Intent::Files)
            ));
        }
    }
}

#[test]
fn status_and_last_connection_stay_aligned_across_button_states() {
    for s in [&ZH, &crate::gui::i18n::EN] {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        let device = fixture();
        let on = history::row(&device, &Presence::Online, 3723, s);
        let off = history::row(&device, &Presence::Offline { last_seen: 0 }, 3723, s);
        let opened = OpenState {
            remote: true,
            files: true,
            terminal: true,
        };
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(894., 240.),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for (i, row, open) in [
                    (0, &on, OpenState::default()),
                    (1, &off, OpenState::default()),
                    (2, &on, opened),
                ] {
                    ui.push_id(i, |ui| {
                        history_row(
                            ui,
                            &Palette::LIGHT,
                            s,
                            row,
                            (true, open),
                            Some((&device, &[])),
                            &mut vec![],
                        )
                    });
                }
            });
        });
        let positions = |labels: &[&str]| {
            output
                .shapes
                .iter()
                .filter_map(|shape| {
                    let egui::Shape::Text(t) = &shape.shape else {
                        return None;
                    };
                    labels.contains(&t.galley.text()).then_some(t.pos.x)
                })
                .collect::<Vec<_>>()
        };
        for xs in [positions(&[on.status, off.status]), positions(&[&on.last])] {
            assert_eq!(xs.len(), 3, "missing column for {:?}", s.lang);
            assert!(
                xs.windows(2).all(|pair| (pair[0] - pair[1]).abs() < 1.),
                "misaligned: {xs:?}"
            );
        }
    }
}
