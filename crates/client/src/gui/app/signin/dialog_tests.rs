//! 在无窗口的 egui 帧中检查真实布局和键盘操作，不访问系统账号或短信服务。
use super::*;
use crate::gui::i18n::{EN, ZH};

fn frame(
    form: &mut Editor,
    ctx: &egui::Context,
    state: &State,
    p: &Palette,
    s: &Strings,
    width: f32,
    events: Vec<egui::Event>,
) -> (Vec<String>, Option<Command>) {
    let (output, command) = render(form, ctx, state, p, s, width, events);
    let mut labels = Vec::new();
    for item in output.shapes {
        if let egui::Shape::Text(t) = item.shape {
            let center = t.visual_bounding_rect().center();
            if item.clip_rect.contains(center) && (0.0..=width).contains(&center.x) {
                labels.push(t.galley.text().to_owned());
            }
        }
    }
    (labels, command)
}

fn render(
    form: &mut Editor,
    ctx: &egui::Context,
    state: &State,
    p: &Palette,
    s: &Strings,
    width: f32,
    events: Vec<egui::Event>,
) -> (egui::FullOutput, Option<Command>) {
    let mut command = None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 570.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            command = form.dialog(ctx, p, s, state, false).command;
        },
    );
    (output, command)
}

#[test]
fn visible_steps_distinguish_no_sms_from_sent_and_cover_each_theme() {
    for (s, p, width) in [
        (&ZH, &Palette::LIGHT, 320.),
        (&EN, &Palette::LIGHT, 302.),
        (&EN, &Palette::DARK, 390.),
        (&ZH, &Palette::DARK, 720.),
    ] {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        ctx.set_visuals(theme::visuals(p));
        let mut form = Editor::default();
        form.open_cloud();
        form.phone = "13900001122".into();
        let mut state = State::default();
        let zh = s.lang == Lang::Zh;
        for (step, title, action) in [
            (
                SmsStep::Idle,
                if zh { "手机号" } else { "Mobile number" },
                if zh { "获取验证码" } else { "Send code" },
            ),
            (
                SmsStep::Picture(Picture::fixture(false, unix_now() + 120)),
                if zh {
                    "短信尚未发送"
                } else {
                    "No SMS sent yet"
                },
                if zh {
                    "验证并发送"
                } else {
                    "Verify and send"
                },
            ),
            (
                SmsStep::Picture(Picture::fixture(true, unix_now() + 120)),
                if zh { "已更换图片" } else { "New image" },
                icon::ARROWS_CLOCKWISE,
            ),
            (
                SmsStep::Picture(Picture::fixture(false, 0)),
                if zh { "已过期" } else { "expired" },
                if zh { "换一张" } else { "New image" },
            ),
            (
                SmsStep::Sent { at: unix_now() },
                if zh { "短信已发送" } else { "Code sent" },
                if zh { "登录" } else { "Sign in" },
            ),
        ] {
            state.sms = step;
            frame(&mut form, &ctx, &state, p, s, width, vec![]);
            let (labels, _) = frame(&mut form, &ctx, &state, p, s, width, vec![]);
            assert!(
                labels.iter().any(|label| label.contains(title)),
                "{title} @ {width} {labels:?}"
            );
            assert!(
                labels.iter().any(|label| label == action),
                "{action} @ {width} {labels:?}"
            );
            assert!(
                labels.iter().any(|label| label == s.own_server),
                "{labels:?}"
            );
            if !matches!(state.sms, SmsStep::Idle) {
                assert!(
                    labels.iter().any(|label| label == "+86 139 •••• 1122"),
                    "{labels:?}"
                );
                assert!(!labels.iter().any(|label| label.contains("13900001122")));
            }
            let privacy = if zh { "隐私政策" } else { "Privacy policy" };
            assert!(labels.iter().any(|label| label == privacy), "{labels:?}");
        }
    }
}

#[test]
fn keyboard_follows_each_step_and_does_not_submit_early() {
    let ctx = egui::Context::default();
    let _ = theme::install(&ctx);
    let mut form = Editor::default();
    form.open_cloud();
    let mut state = State::default();
    let draw = |form: &mut Editor, state: &State, events| {
        frame(form, &ctx, state, &Palette::LIGHT, &ZH, 350., events).1
    };
    let enter = || vec![device_tests::press(egui::Key::Enter)];
    draw(&mut form, &state, vec![]);
    draw(&mut form, &state, vec![]);
    draw(
        &mut form,
        &state,
        vec![egui::Event::Paste("+86 139-0000-1122".into())],
    );
    assert_eq!(form.phone, "13900001122");
    assert!(
        matches!(draw(&mut form,&state,enter()),Some(Command::Sms(phone)) if phone=="13900001122")
    );
    state.sms = SmsStep::Picture(Picture::fixture(false, unix_now() + 120));
    draw(&mut form, &state, vec![]);
    draw(&mut form, &state, vec![egui::Event::Text("aB345".into())]);
    assert!(
        matches!(draw(&mut form,&state,enter()),Some(Command::VerifyCaptcha(value)) if value=="aB345")
    );
    state.sms = SmsStep::Picture(Picture::fixture(true, unix_now() + 120));
    draw(&mut form, &state, vec![]);
    assert!(form.answer.is_empty());
    draw(&mut form, &state, vec![egui::Event::Text("A1234".into())]);
    assert!(
        matches!(draw(&mut form,&state,enter()),Some(Command::VerifyCaptcha(value)) if value=="A1234")
    );
    state.sms = SmsStep::Sent { at: unix_now() };
    draw(&mut form, &state, vec![]);
    draw(&mut form, &state, vec![egui::Event::Text("012345".into())]);
    assert!(matches!(draw(&mut form,&state,enter()),Some(Command::Login(code)) if code=="012345"));
    assert!(form.code.is_empty());
}

#[test]
fn custom_console_fields_are_labeled_and_do_not_show_cloud_actions() {
    let ctx = egui::Context::default();
    let _ = theme::install(&ctx);
    let server = Server {
        addr: SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
        pin: None,
    };
    let mut form = Editor {
        active: true,
        custom: Some(server),
        focus: Some(form::Field::Url),
        ..Default::default()
    };
    let state = State::default();
    frame(&mut form, &ctx, &state, &Palette::DARK, &ZH, 320., vec![]);
    let (labels, _) = frame(&mut form, &ctx, &state, &Palette::DARK, &ZH, 320., vec![]);
    for label in ["账号服务地址（HTTPS）", "用户名", "密码", "登录"] {
        assert!(labels.iter().any(|l| l == label), "{label} {labels:?}");
    }
    assert!(!labels
        .iter()
        .any(|l| l == "获取验证码" || l == "隐私政策" || l == ZH.own_server));
}

#[test]
fn unsuccessful_resend_does_not_claim_delivery_or_restart_countdown() {
    let ctx = egui::Context::default();
    let _ = theme::install(&ctx);
    let mut form = Editor::default();
    form.open_cloud();
    form.phone = "13900001122".into();
    form.pending = Some(form::Action::Send);
    let mut state = State::default();
    state.sms = SmsStep::Sent {
        at: unix_now().saturating_sub(10),
    };
    state.error = Some(Failure::Limited);
    frame(&mut form, &ctx, &state, &Palette::LIGHT, &ZH, 320., vec![]);
    let (labels, _) = frame(&mut form, &ctx, &state, &Palette::LIGHT, &ZH, 320., vec![]);
    assert!(labels.iter().any(|l| l.contains("未能重发")), "{labels:?}");
    assert!(!labels
        .iter()
        .any(|l| l.contains("短信已发送") || l.contains("秒后")));
    assert!(labels.iter().any(|l| l == "重新发送"));
    assert!(labels.iter().any(|l| l.contains("频繁")));
    assert!(labels.iter().any(|l| l == "短信验证码"));
}

#[test]
fn header_and_form_have_separate_rows_when_changing_steps() {
    for (width, height) in [(302., 350.), (390., 480.), (720., 540.)] {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        ctx.set_visuals(theme::visuals(&Palette::LIGHT));
        let mut form = Editor::default();
        form.open_cloud();
        form.phone = "13800138000".into();
        let mut state = State::default();
        for step in [
            SmsStep::Idle,
            SmsStep::Picture(Picture::fixture(false, unix_now() + 120)),
            SmsStep::Sent { at: unix_now() },
        ] {
            state.sms = step;
            let frames = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, height),
                )),
                ..Default::default()
            };
            let first = if matches!(state.sms, SmsStep::Idle) {
                "手机号"
            } else {
                "+86 138 •••• 8000"
            };
            let mut render = || {
                ctx.run(frames(), |ctx| {
                    let _ = form.dialog(ctx, &Palette::LIGHT, &ZH, &state, false);
                })
            };
            let _ = render();
            let output = render();
            let bounds = |needle: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|item| {
                        let egui::Shape::Text(t) = &item.shape else {
                            return None;
                        };
                        (t.galley.text() == needle).then(|| t.visual_bounding_rect())
                    })
                    .unwrap_or_else(|| panic!("missing {needle} at {width}"))
            };
            let header = bounds("登录 PeerDesk");
            let body = bounds(first);
            assert!(
                body.top() >= header.bottom() + 4.,
                "{width}: {header:?} {body:?}"
            );
        }
    }
}

#[test]
fn startup_requires_matching_login_in_both_modes() {
    for address in [
        "",
        "signal.peerdesk.cn",
        "SIGNAL.PEERDESK.CN:443",
        "api.peerdesk.cn:4433",
        "bad address",
    ] {
        let config = ServerSettings {
            addr: Some(address.into()),
            ..Default::default()
        };
        let server = config.server(&ZH).ok();
        assert!(needs_account(server, &State::default()), "{address}");
    }
    let local = ServerSettings {
        addr: Some("127.0.0.1:4433".into()),
        ..Default::default()
    };
    assert!(needs_account(local.server(&ZH).ok(), &State::default()));
}

#[test]
fn startup_self_hosted_is_password_only_and_escape_never_selects_cloud() {
    for (s, p, width) in [(&ZH, &Palette::LIGHT, 380.), (&EN, &Palette::DARK, 700.)] {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        ctx.set_visuals(theme::visuals(p));
        let mut editor = Editor {
            at_launch: true,
            ..Default::default()
        };
        editor.open_cloud();
        let state = State::default();
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(&mut editor, &ctx, &state, p, s, width, vec![]);
        let (labels, command) = frame(&mut editor, &ctx, &state, p, s, width, vec![escape.clone()]);
        assert!(command.is_none());
        assert!(
            labels.iter().any(|label| label == s.own_server),
            "{labels:?}"
        );
        assert_eq!(
            labels.iter().filter(|l| *l == icon::X).count(),
            usize::from(!cfg!(target_os = "macos"))
        );
        editor.server_draft = Some(ServerSettings::default());
        let _ = frame(&mut editor, &ctx, &state, p, s, width, vec![]);
        let (labels, cmd) = frame(&mut editor, &ctx, &state, p, s, width, vec![escape]);
        let zh = s.lang == Lang::Zh;
        for label in [
            s.server_addr,
            if zh { "用户名" } else { "Username" },
            if zh { "密码" } else { "Password" },
        ] {
            assert!(labels.iter().any(|l| l == label), "{labels:?}");
        }
        assert!(!labels.iter().any(|label| matches!(
            label.as_str(),
            "手机号" | "Mobile number" | "获取验证码" | "Send code"
        )));
        assert!(cmd.is_none() && editor.server_draft.is_some() && editor.active);
    }
}

#[test]
fn startup_shows_phone_code_and_sign_in_before_a_request() {
    let mut editor = Editor {
        at_launch: true,
        ..Default::default()
    };
    editor.open_cloud();
    let ctx = egui::Context::default();
    let _ = theme::install(&ctx);
    let state = State::default();
    frame(
        &mut editor,
        &ctx,
        &state,
        &Palette::LIGHT,
        &ZH,
        1120.,
        vec![],
    );
    let (labels, cmd) = frame(
        &mut editor,
        &ctx,
        &state,
        &Palette::LIGHT,
        &ZH,
        1120.,
        vec![],
    );
    assert!(cmd.is_none());
    for label in ["+86", "获取验证码", "登录", "隐私政策", ZH.own_server] {
        assert!(labels.iter().any(|s| s == label), "{label} {labels:?}");
    }
}
#[test]
fn pasted_phone_is_normalized_before_explicit_send() {
    let mut editor = Editor {
        at_launch: true,
        ..Default::default()
    };
    editor.open_cloud();
    let ctx = egui::Context::default();
    let _ = theme::install(&ctx);
    let state = State::default();
    let mut draw = |events| {
        frame(
            &mut editor,
            &ctx,
            &state,
            &Palette::LIGHT,
            &ZH,
            1120.,
            events,
        )
        .1
    };
    assert!(draw(vec![]).is_none());
    assert!(draw(vec![egui::Event::Paste(" +86 (139) 0000-1122 ".into())]).is_none());
    assert!(
        matches!(draw(vec![device_tests::press(egui::Key::Enter)]),Some(Command::Sms(number)) if number=="13900001122")
    );
}
#[test]
fn startup_is_a_single_centered_form_across_steps() {
    for w in [720., 1120., 1440.] {
        let mut editor = Editor {
            at_launch: true,
            ..Default::default()
        };
        editor.open_cloud();
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        let mut state = State::default();
        editor.phone = "13900001122".into();
        let mut action_y = None;
        for step in [
            SmsStep::Idle,
            SmsStep::Picture(Picture::fixture(false, unix_now() + 120)),
            SmsStep::Sent { at: unix_now() },
        ] {
            state.sms = step;
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(w, 600.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    editor.dialog(ctx, &Palette::LIGHT, &ZH, &state, false);
                },
            );
            let mut count = 0;
            for item in out.shapes {
                let egui::Shape::Text(t) = item.shape else {
                    continue;
                };
                let label = t.galley.text();
                if matches!(label, "登录 PeerDesk" | "登录" | "验证并发送" | "隐私政策")
                {
                    let center = t.visual_bounding_rect().center();
                    assert!(
                        (center.x - w * 0.5).abs() < 4. && item.clip_rect.contains(center),
                        "{w} {label} {center:?}"
                    );
                    count += 1;
                    if matches!(label, "登录" | "验证并发送") {
                        let y = *action_y.get_or_insert(center.y);
                        assert!((center.y - y).abs() <= 1., "{label}: {y}, {center:?}");
                    }
                }
            }
            assert_eq!(count, 3);
        }
    }
}

#[test]
fn cold_start_offers_continue_or_another_account_without_auto_submit() {
    for (s, p, label) in [
        (&ZH, &Palette::LIGHT, "继续登录"),
        (&EN, &Palette::DARK, "Continue"),
    ] {
        let mut editor = Editor {
            at_launch: true,
            ..Default::default()
        };
        editor.open_cloud();
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        let mut state = State::default();
        state.resume = true;
        let _ = frame(&mut editor, &ctx, &state, p, s, 380., vec![]);
        let (labels, cmd) = frame(&mut editor, &ctx, &state, p, s, 380., vec![]);
        assert!(cmd.is_none());
        assert!(
            labels.iter().any(|l| l == label) && labels.iter().any(|l| l == s.own_server),
            "{labels:?}"
        );
        let (output, none) = render(&mut editor, &ctx, &state, p, s, 380., vec![]);
        assert!(none.is_none());
        let pos = output
            .shapes
            .into_iter()
            .find_map(|item| {
                let egui::Shape::Text(t) = item.shape else {
                    return None;
                };
                (t.galley.text() == label).then(|| t.visual_bounding_rect().center())
            })
            .unwrap();
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (_, down) = frame(
            &mut editor,
            &ctx,
            &state,
            p,
            s,
            380.,
            vec![egui::Event::PointerMoved(pos), press(true)],
        );
        assert!(down.is_none());
        let (_, click) = frame(&mut editor, &ctx, &state, p, s, 380., vec![press(false)]);
        assert!(matches!(click, Some(Command::Continue)));
        let (_, idle) = frame(&mut editor, &ctx, &state, p, s, 380., vec![]);
        assert!(idle.is_none());
    }
}
