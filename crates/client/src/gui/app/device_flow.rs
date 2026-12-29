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
    // 旧密码库即使不可用，也不能影响删除设备或被自动更新。
    let legacy = page.app.data_dir.join("passwords.vault");
    std::fs::write(&legacy, b"PDV1").unwrap();
    page.menu("Build", ZH.forget_device);
    page.choose(ZH.forget_device);
    assert!(page.app.book.device(id).is_none());
    assert_eq!(std::fs::read(legacy).unwrap(), b"PDV1");
    assert_eq!(page.app.toast.as_ref().unwrap().0, ZH.device_removed);
    // Account devices use the normal searchable list. A presence refresh must keep
    // selection and prior local connection history, even after a cloud deletion.
    page.app.bind_book(Some("synthetic".into()));
    let local = page
        .app
        .book
        .remember("100000011", "local-pin", PeerOs::Mac, "Mac", 17)
        .unwrap();
    let now = unix_now();
    let mut dir = Arc::new(crate::gui::account::Directory {
        book_version: Some("a".repeat(64)),
        peers: serde_json::from_value(serde_json::json!([
            {"name":"Mac","platform":"macOS","code":"100000011","last_seen":now},
            {"name":"Mac","platform":"macOS","code":"100000012","last_seen":now}
        ]))
        .unwrap(),
        contacts: serde_json::from_value(serde_json::json!([
            {"name":"Remote lab","favorite":true,"code":"100000012","group":["Work"]},
            {"name":"Saved desk","favorite":false,"code":"100000011","group":[]}
        ]))
        .unwrap(),
        ..Default::default()
    });
    page.app.merge_directory(&dir);
    page.app.merge_directory(&dir);
    let peer = page.app.book.device_at("100000012").unwrap().id;
    let known = page.app.book.device(local).unwrap();
    assert_eq!(known.pin, "local-pin");
    assert_eq!(known.title(), "Saved desk");
    assert_eq!(
        page.app.list_status(known, now),
        crate::gui::presence::Presence::Online
    );
    assert_eq!(page.app.book.recent(10).len(), 1);
    assert_eq!(page.app.book.favorites().len(), 1);
    let peer_info = Arc::make_mut(&mut dir).peers.first_mut().unwrap();
    peer_info.last_seen = now.saturating_sub(151);
    page.app.merge_directory(&dir);
    assert_ne!(
        page.app
            .list_status(page.app.book.device(local).unwrap(), now),
        crate::gui::presence::Presence::Online
    );
    page.app.tab = Tab::Favorites;
    page.app.history_query = "lab".into();
    // Separate the preceding delete confirmation from this double click in egui time.
    for _ in 0..60 {
        page.frame(vec![]);
    }
    page.choose("Remote lab");
    page.choose("Remote lab");
    assert_eq!(page.app.form.remembered(), "100000012");
    assert_eq!(page.app.book.device_at("100000012").unwrap().id, peer);
    let next = Arc::new(crate::gui::account::Directory {
        book_version: Some("b".repeat(64)),
        ..Default::default()
    });
    page.app.merge_directory(&next);
    assert!(page.app.book.device(peer).is_none());
    assert_eq!(page.app.book.recent(10).first().unwrap().last_used, 17);
    page.app.bind_book(None);
    page.app.merge_directory(&dir);
    assert!(page.app.book.devices().is_empty());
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
    size: egui::Vec2,
    ctx: egui::Context,
    app: App,
    frame: eframe::Frame,
}

impl Shell {
    fn draw(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            eframe::App::update(&mut self.app, ctx, &mut self.frame)
        })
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
        size: MAIN_WINDOW.into(),
        ctx,
        app,
        frame: eframe::Frame::_new_kittest(),
    };
    // The same destinations stay on the left in landscape, portrait and at
    // fractional scaling breakpoints. Switching pages must preserve the draft.
    shell.app.form.addr = "123456789".to_owned();
    for [w, h] in [
        [720., 600.],
        [768., 1024.],
        [960., 680.],
        [1095., 640.],
        [1096., 640.],
        [1440., 900.],
    ] {
        shell.size = egui::vec2(w, h);
        let labels = shell.labels();
        for name in [s.nav_start, s.nav_devices, s.nav_transfers, s.nav_settings] {
            assert!(
                labels
                    .iter()
                    .any(|(text, pos)| text == name && pos.x < 150.),
                "left navigation missing {name:?} at {w}x{h}: {labels:?}"
            );
        }
        // Revealing the password must not push its copy and renew actions to
        // a second line. Keep those targets stationary in both languages.
        let control = |glyph: &str| {
            labels
                .iter()
                .find(|(label, _)| label == glyph)
                .unwrap_or_else(|| panic!("missing credential control {glyph} at {w}x{h}"))
                .1
        };
        // Keep the title bar free for dragging. The server indicator stays
        // below Settings and opens Network without altering the current draft.
        assert!(!labels
            .iter()
            .any(|(label, _)| label == "PeerDesk" || label == s.server_online));
        let status = control(if s.lang == Lang::Zh {
            s.connected
        } else {
            s.presence_online
        });
        assert!(status.x < session_nav::RAIL && status.y > h - 60. && status.y < h);
        assert!(status.y > control(s.nav_settings).y);
        let eye = control(icon::EYE);
        let renew = control(icon::ARROWS_CLOCKWISE);
        assert!(
            (eye.y - renew.y).abs() < 3.,
            "credential actions wrapped at {w}x{h}: {eye:?}, {renew:?}"
        );
        assert!(labels.iter().any(|(label, point)| label == icon::COPY
            && point.x > eye.x
            && point.x < renew.x
            && (point.y - eye.y).abs() < 3.));
        if w >= 960. {
            assert!(
                eye.x > 460. && eye.y > h - 150.,
                "credentials should sit in the bottom access bar at {w}x{h}"
            );
        }
        shell.app.settings_group = SettingsGroup::General;
        shell.draw(click(status, PointerButton::Primary));
        assert_eq!(shell.app.page, super::Page::Settings);
        assert_eq!(shell.app.settings_group, SettingsGroup::Network);
        shell.choose(s.nav_devices);
        assert_eq!(shell.app.page, super::Page::Devices);
        shell.choose(s.nav_transfers);
        assert_eq!(shell.app.page, super::Page::Transfers);
        shell.choose(s.nav_settings);
        assert_eq!(shell.app.page, super::Page::Settings);
        shell.choose(s.nav_start);
        assert_eq!(shell.app.page, super::Page::Home);
        assert_eq!(shell.app.form.addr.replace(' ', ""), "123456789");
    }
    shell.size = MAIN_WINDOW.into();
    shell.app.form.addr.clear();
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
    }
    // Submitting the target must not start a connection before password confirmation.
    shell.app.form.addr = "987654321".to_owned();
    shell.app.focus_addr = true;
    shell.draw(vec![]);
    shell.draw(vec![press(Key::Enter)]);
    shell.draw(vec![]);
    assert!(shell.app.password_prompt);
    assert!(shell.app.views.is_empty());
    let sms_labels = shell.labels();
    for action in [
        s.own_server,
        if s.lang == Lang::Zh {
            "获取验证码"
        } else {
            "Send code"
        },
    ] {
        assert!(
            sms_labels.iter().any(|(label, _)| label == action),
            "Missing login action {action}: {sms_labels:?}"
        );
    }
    shell.app.form_password = "unsaved-test".to_owned();
    shell.draw(vec![press(Key::Escape)]);
    assert!(!shell.app.password_prompt);
    assert!(shell.app.form_password.is_empty());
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
    let home = shell.labels();
    assert!(
        home.iter().any(|(label, _)| label == s.recent_title),
        "home should show the recent device strip"
    );
    for code in ["987 654 321", "987 654 322"] {
        assert!(
            home.iter().any(|(label, _)| label.contains(code)),
            "home must distinguish same-name computers: {code}"
        );
    }
    shell.app.focus_addr = true;
    shell.draw(vec![]);
    shell.draw(vec![Event::Text("studio".into())]);
    let matches = shell.labels();
    let choice = matches
        .iter()
        .find(|(label, _)| label.contains("Studio") && label.contains("987 654 322"))
        .unwrap_or_else(|| panic!("missing matching name and code: {matches:?}"));
    shell.draw(click(choice.1, PointerButton::Primary));
    assert_eq!(shell.app.form.addr, "987 654 322");
    assert!(!shell.app.password_prompt);
    assert!(shell.app.views.is_empty());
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
    shell.size = egui::vec2(720., 600.);
    let compact = shell.labels();
    for glyph in [icon::FOLDER, icon::TERMINAL_WINDOW] {
        assert_eq!(
            compact.iter().filter(|(label, _)| label == glyph).count(),
            2,
            "each compact device row should offer direct file and terminal access"
        );
    }
    let count = history::count_text(2, 2, s);
    assert!(
        compact.iter().any(|(label, _)| label == &count),
        "Devices with unknown presence must not appear offline: {compact:?}"
    );
    for (code, pin) in [("987654321", "a"), ("987654322", "b")] {
        shell
            .app
            .book
            .learn_fingerprint(code, &pin.repeat(64))
            .unwrap();
    }
    shell.app.presence_demo = true;
    let known = shell.labels();
    let online = s
        .devices_online_count
        .replace("{on}", "2")
        .replace("{total}", "2");
    assert!(
        known.iter().any(|(label, _)| label == &online),
        "Missing online count: {known:?}"
    );
    shell.size = MAIN_WINDOW.into();
    shell.choose(icon::GEAR_SIX);
    shell.choose(SettingsGroup::Network.label(s));
    shell.app.register_failed = true;
    let labels = shell.labels();
    assert!(
        !labels.iter().any(|(label, _)| label == s.server_online),
        "Network settings disagree with the footer: {labels:?}"
    );
    let offline = if s.lang == Lang::Zh {
        "未连接"
    } else {
        s.presence_offline
    };
    assert!(labels
        .iter()
        .any(|(label, pos)| label == offline && pos.x < session_nav::RAIL));
    shell.app.register_failed = false;
    shell.size = egui::vec2(1120., 720.);
    let tabs = shell.labels();
    let general = tabs
        .iter()
        .find(|(label, _)| label == SettingsGroup::General.label(s))
        .unwrap()
        .1;
    let network = tabs
        .iter()
        .find(|(label, _)| label == SettingsGroup::Network.label(s))
        .unwrap()
        .1;
    assert!(
        (general.y - network.y).abs() < 3. && network.x > general.x,
        "Settings tabs must share a single top row"
    );
    shell.size = egui::vec2(720., 600.);
    shell.choose(SettingsGroup::ThisPc.label(s));
    shell.choose(s.security);
    let security = shell.labels();
    assert!(
        security
            .iter()
            .any(|(label, _)| label == s.security_confirm),
        "Missing confirmation field: {security:?}"
    );
    shell.choose(s.temporary);
    shell.size = MAIN_WINDOW.into();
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
}
