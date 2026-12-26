//! 在独立的临时设备簿中用真实控件完成编辑，避免污染其他测试的托盘、终端和数据目录。
use super::device_tests::{click, press};
use super::*;
use crate::gui::i18n::ZH;
use egui::{Event, Key, PointerButton, Pos2};

#[test]
fn manage_devices() {
    const CHILD: &str = "PEERDESK_TEST_BOOK_CHILD";
    if std::env::var_os(CHILD).is_some() {
        assert!(std::env::var_os(SELFTEST_ENV).is_some());
        let sandbox = default_data_dir();
        assert_eq!(sandbox.parent(), Some(std::env::temp_dir().as_path()));
        assert!(sandbox
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("peerdesk-device-flow-"));
        exercise();
        return;
    }
    let dir = std::env::temp_dir().join(format!("peerdesk-device-flow-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(HOST_OFF_FILE), "").unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "gui::app::device_flow::manage_devices",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env(SELFTEST_ENV, "host")
        .env(CODE_DEMO_ENV, "123456789")
        .env("PEERDESK_DATA_DIR", &dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(dir);
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

struct Page {
    ctx: egui::Context,
    app: App,
    width: f32,
}

impl Page {
    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(self.width, MAIN_WINDOW[1]),
            )),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                self.app.devices_section(ui, &Palette::LIGHT);
            });
            self.app.book_or_update_prompt(ctx, &Palette::LIGHT);
        })
    }

    fn hit(&mut self, target: &str, button: PointerButton) {
        // 弹出菜单需要先测量文字再定位；按可见文字点击，不依赖按钮的像素坐标。
        self.frame(vec![]);
        let view = self.frame(vec![]);
        let pos = view
            .shapes
            .iter()
            .rev()
            .find_map(|item| {
                let egui::Shape::Text(t) = &item.shape else {
                    return None;
                };
                (t.galley.text().trim() == target).then(|| t.visual_bounding_rect().center())
            })
            .unwrap_or_else(|| panic!("missing button {target}"));
        self.frame(click(pos, button));
    }

    fn choose(&mut self, label: &str) {
        self.hit(label, PointerButton::Primary);
    }

    fn menu(&mut self, row: &str, label: &str) {
        self.hit(row, PointerButton::Secondary);
        self.choose(label);
    }

    fn type_text(&mut self, value: &str) {
        self.frame(vec![]);
        self.frame(vec![]);
        self.frame(vec![Event::Text(value.into())]);
    }
}

fn exercise() {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, &ZH, None);
    let id = app
        .book
        .remember("987654321", "", PeerOs::Windows, "Studio", 10)
        .unwrap();
    let team = app.book.add_group(None, "Team", 11).unwrap();
    let mut page = Page {
        ctx,
        app,
        width: MAIN_WINDOW[0],
    };
    page.app.focus_search = true;
    page.type_text("Stu");
    assert_eq!(page.app.history_query, "Stu");
    page.app.history_query.clear();
    page.width = 680.;
    page.menu("Studio", ZH.add_favorite);
    assert!(page.app.book.device(id).unwrap().favorite);
    page.width = MAIN_WINDOW[0];
    page.menu("Studio", ZH.remove_favorite);
    assert!(!page.app.book.device(id).unwrap().favorite);
    page.menu("Studio", ZH.copy_address);
    assert_eq!(page.app.toast.as_ref().unwrap().0, ZH.copied);
    page.menu("Studio", ZH.move_to_group);
    page.choose("Team");
    assert_eq!(page.app.book.device(id).unwrap().group, Some(team));
    page.menu("Studio", ZH.rename);
    page.type_text(&"长".repeat(41));
    page.frame(vec![press(Key::Enter)]);
    assert!(page.app.editing.is_some());
    page.choose(ZH.cancel);
    page.menu("Studio", ZH.rename);
    page.type_text("Desk");
    page.choose(ZH.save);
    assert_eq!(page.app.book.device(id).unwrap().title(), "Desk");
    page.menu("Desk", ZH.move_to_group);
    page.choose(ZH.new_group);
    page.type_text("Other");
    page.choose(ZH.save);
    page.menu("Team", ZH.new_subgroup);
    page.type_text("Sub");
    page.choose(ZH.save);
    assert_eq!(page.app.book.groups().len(), 3);
    page.menu("Team", ZH.rename);
    page.type_text("Work");
    page.choose(ZH.save);
    page.menu("Work", ZH.delete_group);
    page.choose(ZH.delete_group);
    assert!(page.app.book.group(team).is_none());
    assert_eq!(page.app.book.device(id).unwrap().group, None);
    page.choose(ZH.tab_recent);
    page.app.device_code = None;
    page.app.service = Some(crate::unattended::Status {
        running: true,
        code: Some(123456789),
        detail: String::new(),
    });
    page.menu("Desk", ZH.forget_device);
    page.choose(ZH.cancel);
    assert!(page.app.book.device(id).is_some());
    page.app.service = None;
    page.app.reason_of = Some(id);
    page.menu("Desk", ZH.forget_device);
    page.choose(ZH.forget_device);
    assert!(page.app.book.device(id).is_none());
    assert!(page.app.reason_of.is_none());
    assert_eq!(page.app.toast.as_ref().unwrap().0, ZH.device_removed);
    assert!(Book::load(&page.app.data_dir, 12).device(id).is_none());
    failed_removals(&mut page);
}

fn failed_removals(page: &mut Page) {
    let id = page
        .app
        .book
        .remember("876543210", "", PeerOs::Linux, "Build", 13)
        .unwrap();
    // 正在确认时记录被别处移除，关闭旧提示，不能再对下一台设备执行操作。
    page.menu("Build", ZH.forget_device);
    page.app.book.forget(id, 14).unwrap();
    page.frame(vec![]);
    assert!(page.app.removal.is_none());
    let id = page
        .app
        .book
        .remember("876543210", "", PeerOs::Linux, "Build", 15)
        .unwrap();
    // 模拟写盘失败。记录保留、密码不动。
    let tmp = page
        .app
        .data_dir
        .join(crate::gui::book::FILE)
        .with_extension("txt.tmp");
    std::fs::create_dir(&tmp).unwrap();
    page.menu("Build", ZH.forget_device);
    page.choose(ZH.forget_device);
    assert!(page.app.book.device(id).is_some());
    assert!(page.app.book_error.is_some());
    std::fs::remove_dir(tmp).unwrap();
    // 只模拟锁定的凭据，不打开测试机的钥匙串。
    struct Locked;
    impl crate::vault::KeyStore for Locked {
        fn load(&self) -> Result<Option<[u8; 32]>, crate::vault::KeyError> {
            Err(crate::vault::KeyError::Other("locked".into()))
        }
        fn store(&self, _: &[u8; 32]) -> Result<(), String> {
            panic!("移除设备不应创建密钥")
        }
    }
    page.app.saved_passwords = SavedPasswords::new(&page.app.data_dir, &Locked);
    std::fs::write(page.app.data_dir.join(crate::vault::FILE), "PDV1").unwrap();
    page.menu("Build", ZH.forget_device);
    page.choose(ZH.forget_device);
    assert!(page.app.book.device(id).is_none());
    assert!(page.app.toast.is_none());
    assert_eq!(page.app.status.text, ZH.password_remove_failed);
}

/// Exercise the entire eframe update, including sidebar, layout, clipping and persistence.
/// The child process has a fresh profile and never starts a host, polls a server or modifies
/// login settings. Only synthetic device names and device codes are used.
#[test]
fn navigate_and_identify_devices() {
    const CHILD: &str = "PEERDESK_NAV_TEST_PROFILE";
    if let Some(path) = std::env::var_os(CHILD) {
        let root = default_data_dir();
        assert_eq!(root, PathBuf::from(path));
        assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
        assert!(root
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("peerdesk-nav-"));
        assert_eq!(std::env::var(SELFTEST_ENV).as_deref(), Ok("host"));
        let strings = match std::env::var("PEERDESK_LANG").as_deref() {
            Ok("zh") => &ZH,
            _ => &crate::gui::i18n::EN,
        };
        launch_navigation(strings);
        return;
    }
    for lang in ["en", "zh"] {
        let dir = std::env::temp_dir().join(format!("peerdesk-nav-{}-{lang}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(HOST_OFF_FILE), "").unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "gui::app::device_flow::navigate_and_identify_devices",
                "--nocapture",
            ])
            .env(CHILD, &dir)
            .env("PEERDESK_DATA_DIR", &dir)
            .env(SELFTEST_ENV, "host")
            .env("PEERDESK_LANG", lang)
            .env_remove(PAGE_ENV)
            .env_remove(TAB_ENV)
            .env_remove(TERM_ENV)
            .env_remove("PEERDESK_GUI_FILES")
            .env_remove("PEERDESK_GUI_SEARCH")
            .env(CODE_DEMO_ENV, "123456789")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(dir);
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{lang}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

struct Shell {
    ctx: egui::Context,
    app: App,
    frame: eframe::Frame,
}

impl Shell {
    fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
        self.draw_at(events, MAIN_WINDOW.into(), 1.)
    }

    fn draw_at(&mut self, events: Vec<Event>, size: egui::Vec2, scale: f32) -> egui::FullOutput {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        self.ctx.run(input, |ctx| {
            eframe::App::update(&mut self.app, ctx, &mut self.frame)
        })
    }

    fn check_resizing(&mut self, s: &Strings) {
        // 同一个窗口来回跨过原有断点。系统像素密度与应用可用宽度分别变化。
        for (width, scale) in [
            (919., 2.),
            (960., 1.),
            (720., 2.),
            (640., 1.25),
            (480., 1.5),
            (800., 1.75),
            (360., 2.),
            (719., 1.5),
            (920., 1.),
            (1180., 2.),
        ] {
            let size = egui::vec2(width, if width <= 800. { 600. } else { 680. });
            self.draw_at(vec![], size, scale);
            let out = self.draw_at(vec![], size, scale);
            let mut last = 0.;
            for label in [s.nav_start, s.nav_devices, s.nav_transfers] {
                let mut hits = out.shapes.iter().filter_map(|item| {
                    let egui::Shape::Text(t) = &item.shape else {
                        return None;
                    };
                    (t.galley.text() == label).then_some((t.visual_bounding_rect(), item.clip_rect))
                });
                let (r, clip) = hits
                    .next()
                    .unwrap_or_else(|| panic!("missing {label} at {width}"));
                assert!(hits.next().is_none(), "duplicate {label} at {width}");
                assert!(
                    r.top() >= 0.
                        && r.bottom() <= 108.
                        && r.left() >= last
                        && r.right() <= width
                        && clip.contains_rect(r),
                    "{label} at {width} x{scale}: {r:?}, clip={clip:?}"
                );
                last = r.right();
            }
            if width >= 720. {
                for label in [s.code_hint, s.device_code, s.temporary, s.recent_title] {
                    assert!(out.shapes.iter().any(|item| matches!(&item.shape,
                        egui::Shape::Text(t) if t.galley.text() == label && item.clip_rect.contains_rect(t.visual_bounding_rect()))),
                        "missing field {label} at {width}");
                }
            }
            if width >= 800. {
                // 最近连接与凭据卡片都应保留右侧边距。英文按钮曾把整页撑宽。
                for shape in &out.shapes {
                    if let egui::Shape::Rect(r) = &shape.shape {
                        if r.rect.width() > 250.
                            && r.rect.height() > 140.
                            && r.stroke.color == Palette::of(&self.ctx).line
                        {
                            assert!(
                                r.rect.right() <= width - f32::from(MAIN_MARGIN) + 1.,
                                "right gutter at {width}: {:?}",
                                r.rect
                            );
                        }
                    }
                }
                for label in [s.col_name, s.col_status, s.col_last, s.col_actions] {
                    assert!(out.shapes.iter().any(|item| matches!(&item.shape,
                        egui::Shape::Text(t) if t.galley.text() == label && item.clip_rect.contains_rect(t.visual_bounding_rect()))),
                        "missing column {label} at {width}");
                }
            }
        }
    }

    // 最短窗口首次打开也能直接输入并连接；切到设置时首项不能被两行目录挤走。
    fn check_compact_pages(&mut self, s: &Strings) {
        use SettingsGroup::{About, General, ThisPc};
        for (width, scale) in [(400., 2.), (360., 1.75)] {
            let size = egui::vec2(width, 300.);
            for (page, group, labels) in [
                (super::Page::Home, General, &[s.code_hint, s.connect][..]),
                (super::Page::Settings, General, &[s.autostart_label]),
                (super::Page::Settings, ThisPc, &[s.host_view_only]),
                (super::Page::Settings, About, &[s.check_update]),
                (super::Page::Devices, General, &[s.devices_title]),
                (
                    super::Page::Transfers,
                    General,
                    &[s.transfer_history, s.xfer_none],
                ),
            ] {
                self.app.page = page;
                self.app.settings_group = group;
                self.draw_at(vec![], size, scale);
                let out = self.draw_at(vec![], size, scale);
                for label in labels {
                    let visible = out.shapes.iter().any(|item| {
                        matches!(&item.shape, egui::Shape::Text(t)
                            if t.galley.text() == *label
                                && !t.galley.elided
                                && item.clip_rect.contains_rect(t.visual_bounding_rect())
                                && t.visual_bounding_rect().bottom() < 260.
                                && t.galley.job.sections.iter().all(|section|
                                    section.format.font_id.size <= font::TITLE))
                    });
                    assert!(
                        visible,
                        "{page:?} at {width} × 300: missing or oversized {label}"
                    );
                }
            }
        }
        self.app.page = super::Page::Home;
    }

    // 主窗在 800 × 600 放大到 200% 后，每页底部的实际操作仍能滚进视口。
    fn check_short_scroll(&mut self, s: &Strings) {
        let size = egui::vec2(400., 300.);
        let mut missing = Vec::new();
        for (page, target) in [
            (super::Page::Transfers, s.xfer_pick),
            (super::Page::Devices, "987 654 321"),
            (super::Page::Settings, s.open_logs),
        ] {
            self.app.page = page;
            self.app.settings_group = SettingsGroup::General;
            self.draw_at(vec![Event::PointerMoved(egui::pos2(140., 160.))], size, 1.);
            let found = (0..32).any(|_| {
                let wheel = Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., -32.),
                    modifiers: egui::Modifiers::NONE,
                };
                let out = self.draw_at(vec![wheel], size, 1.);
                out.shapes.iter().any(|item| {
                    matches!(&item.shape,
                    egui::Shape::Text(t) if t.galley.text().contains(target)
                        && item.clip_rect.contains_rect(t.visual_bounding_rect())
                        && t.visual_bounding_rect().bottom() <= 260.)
                })
            });
            if !found {
                missing.push(target);
            }
        }
        assert!(missing.is_empty(), "unreachable at 400 × 300: {missing:?}");
        self.app.page = super::Page::Home;
        self.draw(vec![Event::PointerGone]);
    }

    // 在最窄可用内容区直接画弹框，检查文字实际矩形和按钮间距，不触发安装、连接或权限变更。
    fn check_dialogs(&mut self, s: &Strings) {
        let size = egui::vec2(360., 300.);
        let area = egui::Rect::from_min_size(Pos2::ZERO, size);
        self.app.form.addr = "987654321".into();
        self.app.password_prompt = true;
        self.app.updater.state = update::State::Available(peerdesk_core::update::Manifest {
            platform: "linux-x64".into(),
            version: "0.2.0".into(),
            commit: "33ff44a".into(),
            commit_time: 1200,
            file: "demo".into(),
            size: 5_000_000,
            sha256: "a".repeat(64),
        });
        let permission = if self.app.host_view_only {
            s.host_view_only_disable
        } else {
            s.host_view_only_enable
        };
        type Prompt = fn(&mut App, &egui::Context, &Palette);
        let prompts: [(Prompt, &str, &str); 3] = [
            (App::connection_prompt, s.connect, s.cancel),
            (App::update_prompt, s.update_install, s.update_later),
            (App::confirm_permission_change, permission, s.cancel),
        ];
        for (show, action, cancel) in prompts {
            let mut draw = || {
                self.ctx.run(
                    egui::RawInput {
                        screen_rect: Some(area),
                        ..Default::default()
                    },
                    |ctx| show(&mut self.app, ctx, &Palette::of(ctx)),
                )
            };
            for _ in 0..3 {
                draw();
            }
            let out = draw();
            let mut labels = Vec::new();
            for item in &out.shapes {
                if let egui::Shape::Text(t) = &item.shape {
                    let r = t.visual_bounding_rect();
                    let name = t.galley.text();
                    // 空密码输入层没有字形，由另一层绘制提示。
                    if name.is_empty() {
                        continue;
                    }
                    assert!(
                        area.shrink(12.).contains_rect(r)
                            && item.clip_rect.expand(1.).contains_rect(r),
                        "{name:?} at {r:?}, clip {:?}",
                        item.clip_rect
                    );
                    labels.push((name, r));
                }
            }
            let find = |name| {
                labels
                    .iter()
                    .rev()
                    .find(|(caption, _)| *caption == name)
                    .unwrap_or_else(|| panic!("missing {name} in {labels:?}"))
                    .1
            };
            let (back, go) = (find(cancel), find(action));
            assert!(back.right() + space::S8 < go.left());
            assert!((back.center().y - go.center().y).abs() < 2.);
        }
    }

    fn labels(&mut self) -> Vec<(String, Pos2)> {
        self.draw(vec![]);
        self.draw(vec![])
            .shapes
            .into_iter()
            .filter_map(|item| {
                let egui::Shape::Text(t) = item.shape else {
                    return None;
                };
                let rect = t.visual_bounding_rect();
                // galley.text() still contains the full value when egui truncated the visible label.
                let shown: String = t
                    .galley
                    .rows
                    .iter()
                    .flat_map(|r| r.glyphs.iter().map(|g| g.chr))
                    .collect();
                item.clip_rect
                    .contains(rect.center())
                    .then_some((shown, rect.center()))
            })
            .collect()
    }

    fn choose(&mut self, text: &str) {
        let labels = self.labels();
        let (_, pos) = labels
            .iter()
            .find(|(s, _)| s.trim() == text)
            .or_else(|| labels.iter().find(|(s, _)| s.ends_with(text)))
            .unwrap_or_else(|| panic!("missing {text:?} in {labels:?}"));
        self.draw(click(*pos, PointerButton::Primary));
    }
}

fn launch_navigation(s: &'static Strings) {
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, s, None);
    app.phase = HostPhase::Listening {
        port: 0,
        ipv6: false,
    };
    let mut shell = Shell {
        ctx,
        app,
        frame: eframe::Frame::_new_kittest(),
    };
    assert!(!shell.app.low_latency_test);
    shell.choose(s.low_latency_test);
    assert!(shell.app.low_latency_test);
    for (name, intent) in [
        (s.row_files, Intent::Files),
        (s.row_terminal, Intent::Terminal),
        (s.remote_control, Intent::Remote),
    ] {
        shell.choose(name);
        assert_eq!(shell.app.connect_mode, intent);
        assert_eq!(
            shell
                .labels()
                .iter()
                .any(|(text, _)| text == s.low_latency_test),
            intent == Intent::Remote,
        );
        assert!(shell.app.low_latency_test);
    }
    // Submitting the target must not start a connection before password confirmation.
    shell.app.form.addr = "987654321".to_owned();
    shell.app.focus_addr = true;
    shell.draw(vec![]);
    shell.draw(vec![press(Key::Enter)]);
    shell.draw(vec![]);
    assert!(shell.app.password_prompt);
    assert!(shell.app.views.is_empty());
    shell.draw(vec![press(Key::Enter)]);
    assert!(shell.app.password_prompt && shell.app.password_error.is_some());
    assert!(shell.app.views.is_empty());
    shell.draw(vec![]);
    shell.app.form_password = "unsaved-test".to_owned();
    shell.draw(vec![press(Key::Escape)]);
    assert!(!shell.app.password_prompt);
    assert!(shell.app.form_password.is_empty());
    assert!(shell.app.password_error.is_none());
    shell.app.form.addr.clear();
    shell.choose(s.nav_transfers);
    shell.choose(s.connect);
    assert_eq!(shell.app.page, super::Page::Home);
    for code in ["987654321", "987654322"] {
        shell
            .app
            .book
            .remember(
                code,
                "",
                PeerOs::Windows,
                "Studio Office Computer",
                unix_now(),
            )
            .unwrap();
    }
    shell.check_resizing(s);
    shell.check_compact_pages(s);
    shell.check_short_scroll(s);
    shell.choose(s.nav_transfers);
    shell.choose(s.xfer_pick);
    assert_eq!(shell.app.page, super::Page::Devices);
    assert!(shell.app.low_latency_test);
    shell.choose(s.low_latency_test);
    assert!(!shell.app.low_latency_test);
    let labels = shell.labels();
    for code in ["987 654 321", "987 654 322"] {
        assert!(
            labels.iter().any(|(label, _)| label.contains(code)),
            "device code is clipped: {code}, {labels:?}"
        );
    }
    shell.choose(icon::GEAR_SIX);
    for group in [
        SettingsGroup::About,
        SettingsGroup::Network,
        SettingsGroup::ThisPc,
        SettingsGroup::General,
    ] {
        shell.choose(group.label(s));
        assert_eq!(shell.app.settings_group, group);
    }
    for (label, expected) in [
        (s.appearance_dark, Appearance::Dark),
        (s.appearance_light, Appearance::Light),
    ] {
        shell.choose(label);
        shell.draw(vec![]);
        assert_eq!(Appearance::load(&shell.app.data_dir), expected);
        assert_eq!(
            shell.ctx.style().visuals.dark_mode,
            expected == Appearance::Dark
        );
    }
    shell.choose(s.nav_start);
    assert_eq!(shell.app.page, super::Page::Home);
    assert!(shell.app.host.is_none() && shell.app.watcher.is_none());
    shell.check_dialogs(s);
}
