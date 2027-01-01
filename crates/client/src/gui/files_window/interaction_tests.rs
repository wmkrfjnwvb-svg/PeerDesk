//! 真正提交 egui 输入帧。只使用临时目录，复制只检查输出命令，不接系统剪贴板。
use super::*;
use crate::gui::{
    i18n::{EN, ZH},
    theme,
};
use egui::{Event, FullOutput, OutputCommand, PointerButton, Pos2};

struct Page {
    ctx: egui::Context,
    window: FilesWindow,
    dir: PathBuf,
    transfers: bool,
    size: egui::Vec2,
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Page {
    fn new(tag: &str, s: &'static Strings, transfers: bool) -> Self {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-files-ui-{tag}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let local = dir.join("files");
        std::fs::create_dir(&local).unwrap();
        for file in ["alpha.txt", "bravo.txt"] {
            std::fs::write(local.join(file), b"sandbox").unwrap();
        }
        let mut paths = FilePaths::default();
        paths.set_local(local.to_str().unwrap());
        paths.save(&dir).unwrap();
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        ctx.set_theme(if s.fm_local == ZH.fm_local {
            egui::Theme::Light
        } else {
            egui::Theme::Dark
        });
        let window = FilesWindow::new(dir.clone(), s);
        assert_eq!(PathBuf::from(&window.local.path), local);
        Self {
            ctx,
            window,
            dir,
            transfers,
            size: egui::vec2(1000., 700.),
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            if self.transfers {
                egui::CentralPanel::default().show(ctx, |ui| {
                    self.window.transfers_list(ui, &Palette::of(ctx));
                });
            } else {
                self.window.ui(ctx, &[], None);
            }
        })
    }

    fn render(&mut self) -> FullOutput {
        self.frame(vec![]);
        self.frame(vec![])
    }

    fn click(&mut self, label: &str, button: PointerButton) -> FullOutput {
        let view = self.render();
        let pos = hit(&view, label).unwrap_or_else(|| panic!("missing {label}"));
        self.click_at(pos, button)
    }

    fn click_at(&mut self, pos: Pos2, button: PointerButton) -> FullOutput {
        let event = |pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Event::PointerMoved(pos), event(true)]);
        self.frame(vec![event(false)])
    }

    fn key(&mut self, key: Key) {
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        self.frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn add(&mut self, name: &str) -> u64 {
        self.window.queue.add(
            Direction::Upload,
            self.dir.join("files"),
            "/remote".into(),
            vec![name.into()],
        )
    }
}

fn hit(view: &FullOutput, label: &str) -> Option<Pos2> {
    view.shapes.iter().rev().find_map(|shape| {
        let egui::Shape::Text(t) = &shape.shape else {
            return None;
        };
        let visible = t.visual_bounding_rect().intersect(shape.clip_rect);
        (t.galley.text() == label && visible.is_positive()).then(|| visible.center())
    })
}

#[test]
fn right_click_copy_path_keeps_target_when_menu_receives_arrows() {
    for s in [&ZH, &EN] {
        let mut page = Page::new("copy", s, false);
        page.click("alpha.txt", PointerButton::Primary);
        page.click("bravo.txt", PointerButton::Secondary);
        assert!(hit(&page.render(), s.fm_copy_path).is_some());
        page.key(Key::ArrowUp);
        let output = page.click(s.fm_copy_path, PointerButton::Primary);
        let expected = page.dir.join("files/bravo.txt");
        assert!(
            output.platform_output.commands.iter().any(|cmd| {
                matches!(cmd, OutputCommand::CopyText(t) if std::path::Path::new(t) == expected)
            }),
            "{:?}",
            output.platform_output.commands
        );
        assert!(hit(&page.render(), s.fm_copy_path).is_none());
    }
}

#[test]
fn right_click_create_and_rename_folder_updates_disk_and_listing() {
    for s in [&ZH, &EN] {
        let mut page = Page::new("create", s, false);
        page.click("alpha.txt", PointerButton::Secondary);
        page.click(s.fm_new_folder, PointerButton::Primary);
        let folder = page.dir.join("files").join(s.fm_new_folder);
        assert!(folder.is_dir());
        page.render();
        page.frame(vec![Event::Text("Work items".into())]);
        page.key(Key::Enter);
        assert!(page.dir.join("files/Work items").is_dir());
        assert!(!folder.exists());
        assert!(hit(&page.render(), "Work items").is_some());
    }
}

#[test]
fn cancel_confirmation_does_not_apply_to_transfers_started_after_it_opened() {
    for s in [&ZH, &EN] {
        let mut page = Page::new("cancel", s, true);
        let first = page.add("alpha.txt");
        page.click(s.xfer_cancel_all, PointerButton::Primary);
        page.render();
        let second = page.add("bravo.txt");
        page.click(s.xfer_cancel_all, PointerButton::Primary);
        assert_eq!(
            page.window.queue.get(first).unwrap().state,
            State::Cancelled
        );
        assert_eq!(page.window.queue.get(second).unwrap().state, State::Queued);
        let visible = page.render();
        assert!(hit(&visible, s.xfer_cancelled).is_some());
        assert!(hit(&visible, s.xfer_queued).is_some());
    }
}

#[test]
fn retry_keeps_paste_job_bound_to_its_own_transfer() {
    let mut page = Page::new("retry", &EN, true);
    let id = page.add("alpha.txt");
    let mut job = Job::new(
        1,
        "test",
        "peer",
        vec![page.dir.join("files/alpha.txt")],
        1,
        Instant::now(),
    );
    job.stage = paste::Stage::Queued;
    job.tasks = vec![id];
    page.window.jobs.push(job);
    page.click(icon::X, PointerButton::Primary);
    assert_eq!(page.window.queue.get(id).unwrap().state, State::Cancelled);
    page.click(EN.undo, PointerButton::Primary);
    let current = page.window.jobs[0].tasks[0];
    assert_eq!(
        page.window.queue.get(current).map(|t| &t.state),
        Some(&State::Queued)
    );
    assert!(hit(&page.render(), EN.xfer_queued).is_some());
}

#[test]
fn empty_queue_has_no_clear_action_and_escape_keeps_transfer() {
    let mut page = Page::new("empty", &EN, true);
    assert!(hit(&page.render(), EN.xfer_clear_done).is_none());
    page.add("alpha.txt");
    page.click(EN.xfer_cancel_all, PointerButton::Primary);
    assert!(hit(&page.render(), EN.xfer_confirm_keep).is_some());
    page.key(Key::Escape);
    assert!(hit(&page.render(), EN.xfer_confirm_keep).is_none());
    assert_eq!(page.window.queue.active_count(), 1);
}

#[test]
fn end_key_scrolls_the_actual_last_row_into_view() {
    let mut page = Page::new("scroll", &ZH, false);
    page.size = egui::vec2(680., 440.);
    for i in 0..96 {
        std::fs::write(page.dir.join(format!("files/row-{i:02}.txt")), b"").unwrap();
    }
    page.render();
    page.key(Key::F5);
    page.key(Key::End);
    let view = page.render();
    assert!(hit(&view, "row-95.txt").is_some());
    page.click("row-95.txt", PointerButton::Secondary);
    let target = page.window.menu.as_ref().and_then(|m| m.target.clone());
    assert!(
        target.as_ref().is_some_and(|p| p.ends_with("row-95.txt")),
        "{target:?}"
    );
    let menu_position = hit(&page.render(), ZH.fm_copy_path);
    let result = page.click(ZH.fm_copy_path, PointerButton::Primary);
    assert!(
        result.platform_output.commands.iter().any(|command| {
            matches!(command, OutputCommand::CopyText(value) if value.ends_with("row-95.txt"))
        }),
        "menu_position {menu_position:?}, menu {:?}, commands {:?}",
        page.window.menu,
        result.platform_output.commands
    );
}

#[test]
fn narrow_paste_progress_keeps_cancel_visible_and_clickable() {
    use std::sync::atomic::Ordering::Relaxed;
    for s in [&EN, &ZH] {
        let mut page = Page::new("progress", s, true);
        // 粘贴窗口最小宽度 420，去掉窗口两侧的留白。
        page.size = egui::vec2(396., 390.);
        let id = page.add("very-long-archive-file-of-working-documents.zip");
        let task = page
            .window
            .queue
            .start(id, Instant::now() - Duration::from_secs(4))
            .unwrap();
        task.progress.done.store(1 << 28, Relaxed);
        task.progress.total.store(1 << 29, Relaxed);
        let view = page.render();
        for text in [s.xfer_cancel_all, s.xfer_state_running, icon::X] {
            let pos = hit(&view, text).unwrap_or_else(|| panic!("missing {text}"));
            assert!(
                pos.x < page.size.x && pos.y < page.size.y,
                "outside {text} at {pos:?}"
            );
        }
        assert!(view.shapes.iter().any(|shape| {
            matches!(&shape.shape,egui::Shape::Text(t) if t.galley.text().contains("50%"))
        }));
        page.click(icon::X, PointerButton::Primary);
        assert_eq!(page.window.queue.get(id).unwrap().state, State::Cancelled);
    }
}

#[test]
fn arrow_keys_in_menu_open_properties_then_escape_back_to_selected_folder() {
    let mut page = Page::new("keys", &EN, false);
    std::fs::create_dir(page.dir.join("files/subfolder")).unwrap();
    page.render();
    page.key(Key::F5);
    page.click("subfolder", PointerButton::Secondary);
    page.render();
    page.key(Key::ArrowUp);
    page.key(Key::ArrowUp);
    page.key(Key::Enter);
    page.render();
    assert!(page.window.menu.is_none());
    assert!(page.window.props.is_some());
    page.key(Key::Escape);
    assert!(page.window.props.is_none());
    assert!(page
        .window
        .local
        .selection
        .cursor()
        .unwrap()
        .ends_with("subfolder"));
}

#[test]
fn offline_upload_menu_is_disabled_without_disabling_local_actions() {
    let mut page = Page::new("offline", &EN, false);
    page.click("alpha.txt", PointerButton::Secondary);
    page.click(EN.fm_upload, PointerButton::Primary);
    assert!(page.window.menu.is_some());
    let copied = page.click(EN.fm_copy_path, PointerButton::Primary);
    assert!(copied.platform_output.commands.iter().any(|command| {
        matches!(command, OutputCommand::CopyText(value) if value.ends_with("alpha.txt"))
    }));
}

#[test]
fn compact_name_retains_extension_and_numeric_suffix() {
    let mut page = Page::new("names", &ZH, false);
    page.size = egui::vec2(730., 520.);
    let name = "a-long-versioned-release-2026-12-18-26.zip";
    std::fs::write(page.dir.join("files").join(name), b"").unwrap();
    page.render();
    page.key(Key::F5);
    let view = page.render();
    assert!(view.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text().contains('…') && t.galley.text().ends_with("26.zip"))
    }));
}

#[test]
fn a_short_file_menu_keeps_keyboard_navigation_and_selection() {
    for s in [&ZH, &EN] {
        let mut page = Page::new("short-menu", s, false);
        page.size = egui::vec2(680., 340.);
        page.click("bravo.txt", PointerButton::Secondary);
        page.key(Key::ArrowUp);
        page.key(Key::ArrowUp);
        for _ in 0..24 {
            page.render();
        }
        assert!(hit(&page.render(), s.fm_properties).is_some());
        page.key(Key::Enter);
        assert!(page.window.props.is_some());
        assert!(page.window.menu.is_none());
        page.key(Key::Escape);
        assert!(page.window.props.is_none());
        assert!(page
            .window
            .local
            .picked()
            .iter()
            .any(|file| file.name == "bravo.txt"));
    }
}

#[test]
fn compact_file_dialogs_keep_actions_visible_for_long_paths_and_batches() {
    for s in [&ZH, &EN] {
        let mut page = Page::new("compact-dialog", s, false);
        page.size = egui::vec2(320., 240.);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, page.size);
        let visible = |view: &FullOutput, label: &str| {
            assert!(
                view.shapes.iter().rev().any(|sh| matches!(&sh.shape,
                    egui::Shape::Text(t) if t.galley.text() == label &&
                    sh.clip_rect.intersect(screen).contains_rect(t.visual_bounding_rect())
                )),
                "missing {label}"
            );
        };
        page.window.props = Some(vec![("Path".into(), "/folder/".repeat(100))]);
        visible(&page.render(), s.xfer_close);
        page.click(s.xfer_close, PointerButton::Primary);
        assert!(page.window.props.is_none());

        let items = (1..=8)
            .map(|i| Picked {
                dir: String::new(),
                name: format!("file-{i}.pdf"),
                is_dir: false,
            })
            .collect();
        page.window.delete = Some(DeletePrompt::new(Side::Local, items, PeerOs::Windows));
        let view = page.render();
        visible(&view, s.fm_delete_perm_btn);
        visible(&view, s.cancel);
        visible(
            &view,
            &page.window.delete.as_ref().unwrap().confirm_label(s),
        );
        page.click(s.fm_delete_perm_btn, PointerButton::Primary);
        let view = page.render();
        visible(&view, s.fm_delete_forever);
        visible(&view, s.cancel);
        page.click(s.cancel, PointerButton::Primary);
        assert!(page.window.delete.is_none());
    }
}

#[test]
fn permanent_delete_can_be_cancelled_without_changing_the_selection() {
    for s in [&ZH, &EN] {
        let mut page = Page::new("permanent-cancel", s, false);
        page.size = egui::vec2(680., 440.);
        page.click("alpha.txt", PointerButton::Primary);
        page.key(Key::Delete);
        page.click(s.fm_delete_perm_btn, PointerButton::Primary);
        assert!(matches!(
            page.window.delete.as_ref().map(|d| &d.stage),
            Some(DeleteStage::Permanent)
        ));
        page.click(s.cancel, PointerButton::Primary);
        assert!(page.window.delete.is_none());
        assert!(page.dir.join("files/alpha.txt").is_file());
        assert!(page
            .window
            .local
            .picked()
            .iter()
            .any(|file| file.name == "alpha.txt"));
    }
}

#[test]
fn narrow_transfers_display_the_next_task_and_expand_inline() {
    for s in [&ZH, &EN] {
        let mut page = Page::new("next-task", s, true);
        page.size = egui::vec2(396., 390.);
        let first = page.add("alpha.txt");
        page.add("bravo.txt");
        let view = page.render();
        assert!(hit(&view, "bravo.txt").is_some());
        page.click(icon::CARET_RIGHT, PointerButton::Primary);
        assert_eq!(page.window.expanded.len(), 1);
        page.click(icon::CARET_DOWN, PointerButton::Primary);
        assert!(page.window.expanded.is_empty());
        assert_eq!(page.window.queue.get(first).unwrap().state, State::Queued);
    }
}

#[test]
fn select_all_from_header_keeps_the_other_pane_untouched() {
    for s in [&EN, &ZH] {
        let mut page = Page::new("header-selection", s, false);
        page.render();
        let id = egui::Id::new(("files-select-all", s.fm_local));
        let check = page.ctx.read_response(id).expect("header checkbox");
        assert!(check.rect.center().x < 150.);
        page.click_at(check.rect.center(), PointerButton::Primary);
        assert_eq!(page.window.local.picked().len(), 2);
        assert!(page.window.remote.picked().is_empty());
        page.size = egui::vec2(740., 920.);
        page.render();
        assert_eq!(page.window.local.picked().len(), 2);
    }
}

#[test]
fn tools_and_active_file_remain_identifiable_in_a_short_window() {
    for s in [&EN, &ZH] {
        let mut page = Page::new("compact-navigation", s, false);
        let file = "design-review-0498.pdf";
        std::fs::write(page.dir.join("files").join(file), b"test").unwrap();
        page.render();
        page.key(Key::F5);
        for (width, height) in [(640., 420.), (740., 1060.), (1024., 600.), (1380., 900.)] {
            page.size = egui::vec2(width, height);
            let view = page.render();
            assert!(
                hit(&view, icon::TERMINAL_WINDOW).is_some(),
                "terminal hidden at {width}"
            );
            assert!(
                hit(&view, s.fm_title_peer).is_some(),
                "file title clipped at {width}"
            );
            assert!(hit(&view, file).is_some(), "short name lost at {width}");
            if width >= 1024. {
                let tab = hit(&view, s.row_terminal).unwrap();
                assert!(
                    tab.x < 100. && tab.y > 100.,
                    "missing left tool rail: {tab:?}"
                );
            }
            assert!(page.window.take_switch().is_none());
        }
    }
}

#[test]
fn rename_survives_a_shorter_viewport_and_reveals_the_active_editor() {
    let mut page = Page::new("rename-viewport", &EN, false);
    for index in 0..20 {
        std::fs::write(page.dir.join(format!("files/z-{index:02}.txt")), b"").unwrap();
    }
    page.size = egui::vec2(1200., 900.);
    page.render();
    page.key(Key::F5);
    page.key(Key::End);
    page.key(Key::F2);
    page.render();
    assert!(page.window.local.rename.is_some());
    page.size = egui::vec2(640., 420.);
    let view = page.render();
    assert!(
        hit(&view, "z-19.txt").is_some(),
        "resizing hid the in-place editor"
    );
    page.frame(vec![Event::Text("edited".into())]);
    page.key(Key::Enter);
    assert!(page.dir.join("files/edited.txt").is_file());
}

#[test]
fn opening_transfer_history_leaves_a_usable_file_row() {
    for s in [&EN, &ZH] {
        let mut page = Page::new("history-viewport", s, false);
        page.size = egui::vec2(640., 420.);
        page.add("alpha.txt");
        page.window.history_open = true;
        page.render();
        let visible = page.window.pane_ui_state(Side::Local).view_h;
        assert!(visible >= ROW_H, "history reduced the list to {visible}");
    }
}

#[test]
fn paging_by_one_visible_list_never_skips_unseen_items() {
    let mut page = Page::new("paging", &ZH, false);
    for index in 0..60 {
        std::fs::write(page.dir.join(format!("files/z-{index:02}.txt")), b"").unwrap();
    }
    page.render();
    page.key(Key::F5);
    for size in [[640., 420.], [1050., 1030.]] {
        page.size = size.into();
        page.render();
        page.key(Key::Home);
        let rows = page.window.local.rows();
        let available = page.window.pane_ui_state(Side::Local).view_h;
        let index = (available / ROW_H).floor().to_usize().unwrap().max(1);
        page.key(Key::PageDown);
        assert_eq!(
            page.window.local.selection.cursor(),
            Some(rows[index].item().unwrap().path.as_str())
        );
        page.key(Key::PageUp);
        assert_eq!(
            page.window.local.selection.cursor(),
            Some(rows[0].item().unwrap().path.as_str())
        );
    }
}

#[test]
fn address_shortcut_selects_the_local_path_and_escape_restores_it() {
    let mut page = Page::new("address", &EN, false);
    page.render();
    let original = page.window.local.path.clone();
    for pressed in [true, false] {
        page.frame(vec![Event::Key {
            key: Key::L,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }]);
    }
    page.render();
    page.frame(vec![Event::Text("replacement".into())]);
    assert_eq!(page.window.local.addr_text(), "replacement");
    page.key(Key::Escape);
    assert_eq!(page.window.local.addr_text(), original);
    assert!(page.window.remote.addr_text().is_empty());
}

#[test]
fn connected_session_does_not_reserve_an_empty_notice() {
    use crate::gui::state::ViewPhase;
    let mut page = Page::new("file-banner", &ZH, false);
    let session = Session {
        title: "PeerDesk — 123 456 789".into(),
        link: None,
        name: String::new(),
        phase: ViewPhase::Connected {
            peer: String::new(),
            remote: "127.0.0.1:4433".parse().unwrap(),
            route: peerdesk_net::rendezvous::Path::Direct,
            detail: String::new(),
        },
    };
    page.window.open_for(&session.title);
    let baseline = hit(&page.render(), ZH.fm_title_peer).unwrap().y;
    for _ in 0..2 {
        let frame = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, page.size)),
            ..Default::default()
        };
        let output = page.ctx.run(frame, |ctx| {
            page.window.ui(ctx, std::slice::from_ref(&session), None);
        });
        let position = hit(&output, ZH.fm_title_peer).unwrap().y;
        assert!(
            (baseline - position).abs() <= 1.,
            "toolbar moved {baseline} -> {position}"
        );
    }
}

#[test]
fn narrow_file_window_retains_the_end_of_the_peer_address() {
    let mut page = Page::new("file-peer", &EN, false);
    page.window
        .open_for("PeerDesk — [2001:db8:1234:5678:9012:3456:abcd:ff00]:48172");
    page.size = egui::vec2(640., 420.);
    let output = page.render();
    assert!(output.shapes.iter().any(|item| {
        let egui::Shape::Text(t) = &item.shape else {
            return false;
        };
        let shown: String = t
            .galley
            .rows
            .iter()
            .flat_map(|row| row.glyphs.iter().map(|g| g.chr))
            .collect();
        shown.ends_with("48172") && t.visual_bounding_rect().right() <= item.clip_rect.right()
    }));
}

#[test]
fn long_parent_path_keeps_the_open_folder_identifiable() {
    let mut page = Page::new("file-folder", &EN, false);
    page.size = egui::vec2(640., 420.);
    page.window.local.path = format!("/Projects/{}/Renders", "Design/".repeat(16));
    let output = page.render();
    assert!(hit(&output, "Renders").is_some());
}

#[test]
fn shortened_address_returns_the_complete_directory_on_focus_and_copy() {
    let mut page = Page::new("file-addr-long", &ZH, false);
    page.size = egui::vec2(640., 420.);
    let full = format!("C:\\{}Renders", "Archive\\Drafts\\".repeat(6));
    page.window.local.path.clone_from(&full);
    let view = page.render();
    let short = view
        .shapes
        .iter()
        .find_map(|item| {
            let egui::Shape::Text(t) = &item.shape else {
                return None;
            };
            let shown = t.galley.text();
            (shown.starts_with("C:") && shown.ends_with("Renders") && shown.contains('…'))
                .then_some(shown)
        })
        .expect("preserve the drive and folder without abrupt clipping");
    page.click(short, PointerButton::Primary);
    let _ = page.render();
    let copied = page.frame(vec![Event::Copy]);
    assert!(copied
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd,OutputCommand::CopyText(t) if *t ==full)));
    page.key(Key::Escape);
    assert_eq!(page.window.local.addr_text(), full);
}

#[test]
fn search_limits_selection_and_history_restores_each_folder() {
    let mut page = Page::new("filter-history", &EN, false);
    let folder = page.dir.join("files").join("Alpha resources");
    std::fs::create_dir(&folder).unwrap();
    page.render();
    page.key(Key::F5);
    page.render();
    page.click("bravo.txt", PointerButton::Primary);
    page.window.search_files(Side::Local);
    page.render();
    page.frame(vec![Event::Text("alpha".into())]);
    let view = page.render();
    assert!(hit(&view, "bravo.txt").is_none());
    assert!(page.window.local.picked().is_empty());
    assert!(hit(&view, "alpha.txt").is_some());
    page.click("Alpha resources", PointerButton::Primary);
    page.key(Key::Enter);
    page.render();
    assert_eq!(PathBuf::from(&page.window.local.path), folder);
    assert!(page.window.local_ui.location.filter.is_none());
    page.window.jump(Side::Local, true, None);
    let view = page.render();
    assert_eq!(
        page.window.local_ui.location.filter.as_deref(),
        Some("alpha")
    );
    assert!(hit(&view, "bravo.txt").is_none());
    assert!(hit(&view, "alpha.txt").is_some());
    page.window.jump(Side::Local, false, None);
    page.render();
    assert_eq!(PathBuf::from(&page.window.local.path), folder);
    let previous = page.window.local_ui.previous.len();
    page.window.go(
        Side::Local,
        page.dir.join("missing").display().to_string(),
        None,
    );
    page.render();
    assert_eq!(page.window.local_ui.previous.len(), previous);
    assert_eq!(PathBuf::from(&page.window.local.path), folder);
}

#[test]
fn history_modal_blocks_file_commands_and_escape_preserves_the_selection() {
    let mut page = Page::new("history-modal", &EN, false);
    page.click("alpha.txt", PointerButton::Primary);
    page.add("alpha.txt");
    page.window.history_open = true;
    let view = page.render();
    assert!(hit(&view, EN.transfer_history).is_some());
    page.key(Key::Delete);
    assert!(page.window.delete.is_none());
    page.key(Key::Escape);
    assert!(!page.window.history_open);
    assert_eq!(page.window.local.picked().len(), 1);
}
