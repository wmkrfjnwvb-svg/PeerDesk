#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
use super::*;
use crate::gui::i18n::ZH;

fn e(name: &str, dir: bool, size: u64, modified: u64) -> Entry {
    Entry {
        name: name.into(),
        dir,
        size,
        modified,
    }
}

fn listing(entries: Vec<Entry>) -> Reply {
    Reply::List {
        entries,
        truncated: false,
    }
}

fn names(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|r| match r {
            Row::Item(i) => format!("{}{}", "  ".repeat(i.depth), i.entry.name),
            Row::Note { depth, note } => format!(
                "{}<{}>",
                "  ".repeat(*depth),
                match note {
                    Note::Loading => "加载中".to_owned(),
                    Note::Empty => "空".to_owned(),
                    Note::Failed(why) => format!("失败:{why}"),
                }
            ),
        })
        .collect()
}

/// /r 下：夹 A（含 x.txt、子夹 S）、夹 B（空）、b.txt、a.txt。
fn tree() -> Tree {
    let mut t = Tree::default();
    t.reset("/r");
    assert_eq!(
        t.set_listing(
            "/r",
            listing(vec![
                e("b.txt", false, 20, 5),
                e("A", true, 0, 1),
                e("a.txt", false, 10, 9),
                e("B", true, 0, 2),
            ])
        ),
        Landed::Root
    );
    t
}

fn expand_a(t: &mut Tree) {
    assert!(t.expand("/r/A"));
    t.set_listing(
        "/r/A",
        listing(vec![e("x.txt", false, 1, 1), e("S", true, 0, 1)]),
    );
}

// ── 排序 ──

#[test]
fn sort_click_flips_and_picks_sensible_first_direction() {
    let mut s = Sort::default();
    assert_eq!(s.mark(SortKey::Name), Some(true));
    assert_eq!(s.mark(SortKey::Size), None);
    s.click(SortKey::Name);
    assert_eq!(s.mark(SortKey::Name), Some(false));
    s.click(SortKey::Size);
    assert_eq!(s.mark(SortKey::Size), Some(false), "大小先大后小");
    s.click(SortKey::Size);
    assert_eq!(s.mark(SortKey::Size), Some(true));
    s.click(SortKey::Modified);
    assert_eq!(s.mark(SortKey::Modified), Some(false), "时间先新后旧");
    s.click(SortKey::Name);
    assert_eq!(s.mark(SortKey::Name), Some(true), "换回名称先升序");
}

#[test]
fn sort_keeps_folders_first_in_both_directions() {
    let mut t = tree();
    let order = |t: &Tree| names(&t.rows());
    assert_eq!(order(&t), ["A", "B", "a.txt", "b.txt"]);
    t.set_sort(Sort {
        key: SortKey::Name,
        ascending: false,
    });
    assert_eq!(order(&t), ["B", "A", "b.txt", "a.txt"], "文件夹仍在前");
    t.set_sort(Sort {
        key: SortKey::Size,
        ascending: false,
    });
    assert_eq!(order(&t), ["A", "B", "b.txt", "a.txt"]);
    t.set_sort(Sort {
        key: SortKey::Size,
        ascending: true,
    });
    assert_eq!(order(&t), ["A", "B", "a.txt", "b.txt"]);
    t.set_sort(Sort {
        key: SortKey::Modified,
        ascending: false,
    });
    assert_eq!(order(&t), ["B", "A", "a.txt", "b.txt"], "新的在前");
    assert_eq!(t.sort().key, SortKey::Modified);
}

#[test]
fn sort_ties_fall_back_to_name_and_ignore_case() {
    let s = Sort {
        key: SortKey::Size,
        ascending: false,
    };
    let mut v = [
        e("b", false, 1, 0),
        e("A", false, 1, 0),
        e("a", false, 1, 0),
    ];
    v.sort_by(|x, y| s.order(x, y));
    let n: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(n, ["A", "a", "b"], "大小相同按名字升序，不随降序翻转");
}

// ── 目录树和懒加载 ──

#[test]
fn tree_lazy_load_transitions() {
    let mut t = tree();
    assert!(t.has_root());
    assert_eq!(t.root_entries().len(), 4);
    assert!(!t.is_open("/r/A"));
    // 展开：没有缓存 → 加载中，并要去请求
    assert!(t.expand("/r/A"));
    assert!(t.is_open("/r/A"));
    assert_eq!(names(&t.rows()), ["A", "  <加载中>", "B", "a.txt", "b.txt"]);
    // 正在加载时再展开：不重复请求
    assert!(!t.expand("/r/A"));
    // 列出来了：子项缩进一层
    t.set_listing(
        "/r/A",
        listing(vec![e("x.txt", false, 1, 1), e("S", true, 0, 1)]),
    );
    assert_eq!(
        names(&t.rows()),
        ["A", "  S", "  x.txt", "B", "a.txt", "b.txt"]
    );
    // 空文件夹
    assert!(t.expand("/r/B"));
    t.set_listing("/r/B", listing(vec![]));
    assert!(names(&t.rows()).contains(&"  <空>".to_owned()));
    // 折叠再展开：缓存立刻就在，同时重新去列
    t.collapse("/r/A");
    assert!(!t.is_open("/r/A"));
    assert_eq!(names(&t.rows())[..2], ["A", "B"]);
    assert!(t.expand("/r/A"));
    assert!(
        names(&t.rows()).contains(&"  x.txt".to_owned()),
        "先显示缓存，不闪成加载中"
    );
    // 根和展开的都要刷新
    assert_eq!(t.refresh_paths(), ["/r", "/r/A", "/r/B"]);
    // 根自己不能“展开”
    assert!(!t.expand("/r"));
}

#[test]
fn tree_nested_expand_collapse_and_failure() {
    let mut t = tree();
    expand_a(&mut t);
    assert!(t.expand("/r/A/S"));
    t.set_listing("/r/A/S", listing(vec![e("deep", false, 1, 1)]));
    assert!(names(&t.rows()).contains(&"    deep".to_owned()));
    // 折叠外层：里面展开的也折叠，重新展开外层时 S 是收起的
    t.collapse("/r/A");
    assert!(!t.is_open("/r/A/S"));
    assert!(t.expand("/r/A"));
    assert!(!names(&t.rows()).contains(&"    deep".to_owned()));
    // 名字相近的文件夹不受影响（/r/A 不是 /r/AB 的祖先）
    assert!(!is_inside("/r/AB", "/r/A"));
    assert!(is_inside("/r/A/S", "/r/A"));
    assert!(is_inside("C:\\x\\y", "C:\\x"));
    assert!(is_inside("/a", "/"));
    assert!(!is_inside("/r/A", "/r/A"));
    assert!(!is_inside("/q", "/r"));
    // 展开的文件夹读不了：下面显示原因，不影响别处
    assert_eq!(
        t.set_listing("/r/A", Reply::Failed("没有权限".into())),
        Landed::Child
    );
    assert!(names(&t.rows()).contains(&"  <失败:没有权限>".to_owned()));
    // 重试成功就恢复
    assert!(t.expand("/r/B"));
    t.set_listing("/r/A", listing(vec![e("x", false, 0, 0)]));
    assert!(names(&t.rows()).contains(&"  x".to_owned()));
    // 折叠后才到的结果：只缓存
    t.collapse("/r/B");
    assert_eq!(t.set_listing("/r/B", listing(vec![])), Landed::Child);
    assert!(t.listing("/r/B").is_some());
    assert!(t.listing("/nope").is_none());
    // 别的答复不对
    assert!(matches!(t.set_listing("/r/A", Reply::Done), Landed::Child));
}

#[test]
fn root_failure_keeps_the_old_listing_and_reset_clears() {
    let mut t = tree();
    assert_eq!(
        t.set_listing("/r", Reply::Failed("打不开".into())),
        Landed::RootFailed("打不开".into())
    );
    assert_eq!(t.root_entries().len(), 4, "原来的列表还在");
    assert!(matches!(
        t.set_listing("/r", Reply::Ready),
        Landed::RootFailed(_)
    ));
    t.set_listing(
        "/r",
        Reply::List {
            entries: vec![],
            truncated: true,
        },
    );
    assert!(t.truncated);
    expand_a(&mut t);
    t.reset("/other");
    assert!(!t.has_root() && !t.truncated && t.rows().is_empty());
    assert!(t.refresh_paths() == ["/other"]);
}

#[test]
fn tree_on_windows_paths() {
    let mut t = Tree::default();
    t.reset("C:\\Users");
    t.set_listing("C:\\Users", listing(vec![e("李", true, 0, 0)]));
    assert!(t.expand("C:\\Users\\李"));
    t.set_listing("C:\\Users\\李", listing(vec![e("a.txt", false, 1, 1)]));
    let rows = t.rows();
    let Some(Row::Item(item)) = rows.get(1) else {
        panic!("{rows:?}")
    };
    assert_eq!(item.path, "C:\\Users\\李\\a.txt");
    assert_eq!(item.dir, "C:\\Users\\李");
    assert_eq!(item.depth, 1);
}

// ── 选择 ──

fn rows_of(t: &Tree) -> Vec<Row> {
    t.rows()
}

fn sel_paths(s: &Selection, rows: &[Row]) -> Vec<String> {
    s.picked(rows).iter().map(Picked::path).collect()
}

#[test]
fn click_ctrl_shift_selection() {
    let t = tree();
    let rows = rows_of(&t); // A B a.txt b.txt
    let mut s = Selection::default();
    assert!(s.is_empty());
    s.click(&rows, "/r/a.txt", Mods::default());
    assert_eq!(sel_paths(&s, &rows), ["/r/a.txt"]);
    // Ctrl：加选，再点取消
    let ctrl = Mods {
        ctrl: true,
        shift: false,
    };
    s.click(&rows, "/r/A", ctrl);
    assert_eq!(sel_paths(&s, &rows), ["/r/A", "/r/a.txt"]);
    s.click(&rows, "/r/a.txt", ctrl);
    assert_eq!(sel_paths(&s, &rows), ["/r/A"]);
    // Shift：从锚点（上一次 Ctrl 点的 a.txt）到这里，替换原来的
    let shift = Mods {
        ctrl: false,
        shift: true,
    };
    s.click(&rows, "/r/b.txt", shift);
    assert_eq!(sel_paths(&s, &rows), ["/r/a.txt", "/r/b.txt"]);
    s.click(&rows, "/r/B", shift);
    assert_eq!(sel_paths(&s, &rows), ["/r/B", "/r/a.txt"]);
    // 锚点不变：再往另一头
    assert_eq!(s.cursor(), Some("/r/B"));
    // Ctrl+Shift：在原来的基础上加一段
    s.select_only("/r/A");
    s.click(
        &rows,
        "/r/a.txt",
        Mods {
            ctrl: true,
            shift: true,
        },
    );
    assert_eq!(s.len(), 3);
    // 没有锚点时 Shift 当普通点击；点不存在的项不动
    let mut s2 = Selection::default();
    s2.click(&rows, "/r/b.txt", shift);
    assert_eq!(sel_paths(&s2, &rows), ["/r/b.txt"]);
    s2.click(&rows, "/不在", Mods::default());
    assert_eq!(sel_paths(&s2, &rows), ["/r/b.txt"]);
    s2.clear();
    assert!(s2.is_empty() && s2.cursor().is_none());
}

#[test]
fn select_all_and_prune() {
    let mut t = tree();
    expand_a(&mut t);
    let rows = rows_of(&t);
    let mut s = Selection::default();
    s.select_all(&rows);
    assert_eq!(s.len(), 6, "展开的子项也算");
    assert_eq!(s.cursor(), Some("/r/b.txt"));
    // 折叠后看不到的子项不再选中
    t.collapse("/r/A");
    let rows = rows_of(&t);
    s.prune(&rows);
    assert_eq!(s.len(), 4);
    s.select_only("/r/A/x.txt");
    s.prune(&rows);
    assert!(s.is_empty() && s.cursor().is_none());
    // 提示行不是条目
    let mut t = tree();
    t.expand("/r/A");
    let mut s = Selection::default();
    s.select_all(&t.rows());
    assert_eq!(s.len(), 4);
    // 全选后锚点和光标已有就不改
    s.select_only("/r/B");
    s.select_all(&t.rows());
    assert_eq!(s.cursor(), Some("/r/B"));
}

#[test]
fn keyboard_moves() {
    let t = tree();
    let rows = rows_of(&t); // A B a.txt b.txt
    let mut s = Selection::default();
    // 还没有光标：向下选第一项，向上选最后一项
    assert_eq!(s.move_by(&rows, Step::Down, false).as_deref(), Some("/r/A"));
    s.clear();
    assert_eq!(
        s.move_by(&rows, Step::Up, false).as_deref(),
        Some("/r/b.txt")
    );
    s.clear();
    assert_eq!(
        s.move_by(&rows, Step::Page(5), false).as_deref(),
        Some("/r/A")
    );
    s.clear();
    assert_eq!(
        s.move_by(&rows, Step::Page(-5), false).as_deref(),
        Some("/r/b.txt")
    );
    // 正常移动，到头停住
    s.select_only("/r/B");
    assert_eq!(
        s.move_by(&rows, Step::Down, false).as_deref(),
        Some("/r/a.txt")
    );
    assert_eq!(
        s.move_by(&rows, Step::Down, false).as_deref(),
        Some("/r/b.txt")
    );
    assert_eq!(
        s.move_by(&rows, Step::Down, false).as_deref(),
        Some("/r/b.txt")
    );
    assert_eq!(
        s.move_by(&rows, Step::Up, false).as_deref(),
        Some("/r/a.txt")
    );
    assert_eq!(
        s.move_by(&rows, Step::First, false).as_deref(),
        Some("/r/A")
    );
    assert_eq!(s.move_by(&rows, Step::Up, false).as_deref(), Some("/r/A"));
    assert_eq!(
        s.move_by(&rows, Step::Last, false).as_deref(),
        Some("/r/b.txt")
    );
    assert_eq!(
        s.move_by(&rows, Step::Page(-2), false).as_deref(),
        Some("/r/B")
    );
    assert_eq!(s.len(), 1);
    // Shift：向下扩选，再往回收缩
    s.select_only("/r/A");
    s.move_by(&rows, Step::Down, true);
    s.move_by(&rows, Step::Down, true);
    assert_eq!(sel_paths(&s, &rows), ["/r/A", "/r/B", "/r/a.txt"]);
    s.move_by(&rows, Step::Up, true);
    assert_eq!(sel_paths(&s, &rows), ["/r/A", "/r/B"]);
    // 没有锚点时 Shift+方向键从光标开始
    let mut s = Selection::default();
    s.move_by(&rows, Step::Down, true);
    assert_eq!(s.len(), 1);
    // 空列表
    assert_eq!(Selection::default().move_by(&[], Step::Down, false), None);
}

#[test]
fn rubber_band_selection() {
    let t = tree();
    let rows = rows_of(&t);
    let mut s = Selection::default();
    s.select_only("/r/b.txt");
    let base = s.snapshot();
    // 不按 Ctrl：基础是空的，只选框里的
    s.set_from_hits(&rows, &[0, 1], &BTreeSet::new());
    assert_eq!(sel_paths(&s, &rows), ["/r/A", "/r/B"]);
    // 按着 Ctrl：保留原来的
    s.set_from_hits(&rows, &[0, 99], &base);
    assert_eq!(sel_paths(&s, &rows), ["/r/A", "/r/b.txt"]);
}

#[test]
fn group_selection_by_directory() {
    let mut t = tree();
    expand_a(&mut t);
    let rows = rows_of(&t);
    let mut s = Selection::default();
    s.select_all(&rows);
    let groups = group_by_dir(&s.picked(&rows));
    assert_eq!(
        groups,
        [
            (
                "/r".to_owned(),
                vec!["A".into(), "B".into(), "a.txt".into(), "b.txt".into()]
            ),
            ("/r/A".to_owned(), vec!["S".into(), "x.txt".into()]),
        ]
    );
}

// ── 按字母跳转 ──

#[test]
fn type_to_jump() {
    let mut t = Tree::default();
    t.reset("/r");
    t.set_listing(
        "/r",
        listing(vec![
            e("apple", false, 0, 0),
            e("Avocado", false, 0, 0),
            e("banana", false, 0, 0),
            e("bandana", false, 0, 0),
            e("cherry", false, 0, 0),
        ]),
    );
    let rows = t.rows();
    let mut ta = TypeAhead::default();
    assert_eq!(ta.find(&rows, None), None, "没输入过");
    assert_eq!(ta.push('b', 10.0), "b");
    assert_eq!(ta.find(&rows, None).as_deref(), Some("/r/banana"));
    // 单字母循环（光标已经在匹配项上时跳到下一个）
    let mut ta = TypeAhead::default();
    ta.push('a', 20.0);
    assert_eq!(ta.find(&rows, None).as_deref(), Some("/r/apple"));
    assert_eq!(
        ta.find(&rows, Some("/r/apple")).as_deref(),
        Some("/r/Avocado")
    );
    assert_eq!(
        ta.find(&rows, Some("/r/Avocado")).as_deref(),
        Some("/r/apple"),
        "循环回头"
    );
    // 连续输入拼成前缀，不分大小写；从光标开始，已经匹配就不动
    let mut ta = TypeAhead::default();
    ta.push('B', 30.0);
    ta.push('a', 30.3);
    ta.push('n', 30.6);
    ta.push('d', 30.9);
    assert_eq!(
        ta.find(&rows, Some("/r/banana")).as_deref(),
        Some("/r/bandana")
    );
    // 隔太久：重新开始
    assert_eq!(ta.push('c', 40.0), "c");
    assert_eq!(
        ta.find(&rows, Some("/r/bandana")).as_deref(),
        Some("/r/cherry")
    );
    // 没有匹配
    ta.push('z', 40.1);
    assert_eq!(ta.find(&rows, None), None);
}

// ── 右键菜单 ──

fn ctx(side: Side) -> MenuCtx {
    MenuCtx {
        side,
        on_item: true,
        count: 1,
        single_dir: false,
        single_file: true,
        connected: true,
        ops: true,
        clip: ClipState::Empty,
    }
}

fn state(entries: &[MenuEntry], act: Act) -> (bool, Option<String>) {
    entries
        .iter()
        .find_map(|m| match m {
            MenuEntry::Item {
                act: a,
                enabled,
                why_not,
            } if *a == act => Some((*enabled, why_not.clone())),
            MenuEntry::Item { .. } | MenuEntry::Separator => None,
        })
        .unwrap()
}

fn acts(entries: &[MenuEntry]) -> Vec<Option<Act>> {
    entries
        .iter()
        .map(|m| match m {
            MenuEntry::Item { act, .. } => Some(*act),
            MenuEntry::Separator => None,
        })
        .collect()
}

#[test]
fn menu_layout_for_items_and_blank_space() {
    let on_item = menu(&ctx(Side::Local), &ZH);
    assert_eq!(
        acts(&on_item),
        [
            Some(Act::Open),
            Some(Act::SendToOther),
            None,
            Some(Act::Copy),
            Some(Act::Paste),
            None,
            Some(Act::Rename),
            Some(Act::NewFolder),
            Some(Act::Refresh),
            None,
            Some(Act::CopyPath),
            Some(Act::Properties),
            None,
            Some(Act::Delete),
        ]
    );
    let blank = menu(
        &MenuCtx {
            on_item: false,
            count: 0,
            single_file: false,
            ..ctx(Side::Remote)
        },
        &ZH,
    );
    assert_eq!(
        acts(&blank),
        [
            Some(Act::Paste),
            None,
            Some(Act::NewFolder),
            Some(Act::NewFile),
            None,
            Some(Act::Refresh),
            Some(Act::CopyPath),
        ]
    );
}

#[test]
fn menu_enabled_by_selection_and_capability() {
    // 本机一个文件：全能用，粘贴要看剪贴板
    let m = menu(&ctx(Side::Local), &ZH);
    for act in [
        Act::Open,
        Act::SendToOther,
        Act::Copy,
        Act::Rename,
        Act::Delete,
        Act::Properties,
    ] {
        assert_eq!(state(&m, act), (true, None), "{act:?}");
    }
    let (ok, why) = state(&m, Act::Paste);
    assert!(!ok && why.unwrap().contains("复制"));
    // 对方一个文件：不能“打开”，要用下载
    let (ok, why) = state(&menu(&ctx(Side::Remote), &ZH), Act::Open);
    assert!(!ok && why.unwrap().contains("下载"));
    // 对方是文件夹：可以进入
    let dir = MenuCtx {
        single_dir: true,
        single_file: false,
        ..ctx(Side::Remote)
    };
    assert_eq!(state(&menu(&dir, &ZH), Act::Open), (true, None));
    // 多选：不能打开、不能重命名，能删除、复制、发送
    let many = MenuCtx {
        count: 3,
        single_file: false,
        ..ctx(Side::Local)
    };
    let m = menu(&many, &ZH);
    assert!(!state(&m, Act::Open).0);
    assert!(!state(&m, Act::Rename).0);
    assert!(state(&m, Act::Delete).0 && state(&m, Act::Copy).0 && state(&m, Act::SendToOther).0);
    // 老的对方：删除、重命名灰掉并说明办法；新建、刷新、传输照常
    let old = MenuCtx {
        ops: false,
        ..ctx(Side::Remote)
    };
    let m = menu(&old, &ZH);
    for act in [Act::Delete, Act::Rename] {
        let (ok, why) = state(&m, act);
        assert!(!ok && why.unwrap().contains("升级"), "{act:?}");
    }
    assert!(state(&m, Act::NewFolder).0 && state(&m, Act::Refresh).0 && state(&m, Act::Copy).0);
    // 本机栏不看对方的能力
    let local_old = MenuCtx {
        ops: false,
        ..ctx(Side::Local)
    };
    assert!(state(&menu(&local_old, &ZH), Act::Delete).0);
    // 没选中东西
    let none = MenuCtx {
        count: 0,
        single_file: false,
        ..ctx(Side::Local)
    };
    let m = menu(&none, &ZH);
    for act in [
        Act::Delete,
        Act::Copy,
        Act::SendToOther,
        Act::Properties,
        Act::Open,
        Act::Rename,
    ] {
        assert!(!state(&m, act).0, "{act:?}");
    }
    // 没连上对方：对方栏的操作和所有传输都灰掉，本机栏的删除和重命名不受影响
    let off = MenuCtx {
        connected: false,
        ..ctx(Side::Remote)
    };
    let local_off = MenuCtx {
        side: Side::Local,
        ..off
    };
    let local_items = menu(&local_off, &ZH);
    assert!(!state(&local_items, Act::SendToOther).0);
    assert!(state(&local_items, Act::Copy).0);
    let m = menu(&off, &ZH);
    for act in [
        Act::Delete,
        Act::Rename,
        Act::Copy,
        Act::SendToOther,
        Act::NewFolder,
        Act::Refresh,
        Act::Paste,
    ] {
        let (ok, why) = state(&m, act);
        assert!(!ok && why.unwrap().contains("连上"), "{act:?}");
    }
    assert!(
        state(
            &menu(
                &MenuCtx {
                    connected: false,
                    ..ctx(Side::Local)
                },
                &ZH
            ),
            Act::Delete
        )
        .0
    );
    assert!(state(&m, Act::CopyPath).0);
}

#[test]
fn paste_depends_on_where_the_clipboard_came_from() {
    let with = |clip| {
        state(
            &menu(
                &MenuCtx {
                    clip,
                    ..ctx(Side::Remote)
                },
                &ZH,
            ),
            Act::Paste,
        )
    };
    assert!(!with(ClipState::Empty).0);
    let (ok, why) = with(ClipState::FromSame);
    assert!(!ok && why.unwrap().contains("同一栏"));
    assert_eq!(with(ClipState::FromOther), (true, None));
}

#[test]
fn menu_labels_and_shortcuts() {
    assert_eq!(
        label(Act::Delete, Side::Local, PeerOs::Mac, &ZH),
        "删除（移到废纸篓）"
    );
    assert_eq!(
        label(Act::Delete, Side::Remote, PeerOs::Windows, &ZH),
        "删除（移到回收站）"
    );
    assert_eq!(
        label(Act::SendToOther, Side::Local, PeerOs::Linux, &ZH),
        "上传到对方"
    );
    assert_eq!(
        label(Act::SendToOther, Side::Remote, PeerOs::Linux, &ZH),
        "下载到本机"
    );
    for act in [
        Act::Open,
        Act::Copy,
        Act::Paste,
        Act::Rename,
        Act::NewFolder,
        Act::NewFile,
        Act::Refresh,
        Act::CopyPath,
        Act::Properties,
    ] {
        assert!(!label(act, Side::Local, PeerOs::Unknown, &ZH).is_empty());
    }
    assert_eq!(shortcut(Act::Copy, false), "Ctrl+C");
    assert_eq!(shortcut(Act::Copy, true), "⌘C");
    assert_eq!(shortcut(Act::Paste, true), "⌘V");
    assert_eq!(shortcut(Act::Paste, false), "Ctrl+V");
    assert_eq!(shortcut(Act::Delete, false), "Delete");
    assert_eq!(shortcut(Act::Delete, true), "⌘⌫");
    assert_eq!(shortcut(Act::Rename, true), "F2");
    assert_eq!(shortcut(Act::Open, false), "Enter");
    assert_eq!(shortcut(Act::Refresh, false), "F5");
    assert_eq!(shortcut(Act::Properties, false), "");
    assert_eq!(Side::Local.other(), Side::Remote);
    assert_eq!(Side::Remote.other(), Side::Local);
}

// ── 拖放 ──

fn pick(dir: &str, name: &str, is_dir: bool) -> Picked {
    Picked {
        dir: dir.into(),
        name: name.into(),
        is_dir,
    }
}

#[test]
fn drag_image_text_counts_items() {
    let one = Dragged {
        side: Side::Local,
        items: vec![pick("/r", "a.txt", false)],
    };
    assert_eq!(one.image_text(&ZH), "a.txt");
    let three = Dragged {
        side: Side::Local,
        items: vec![
            pick("/r", "a", false),
            pick("/r", "b", false),
            pick("/q", "c", true),
        ],
    };
    assert_eq!(three.image_text(&ZH), "a 等 3 项");
    assert_eq!(
        Dragged {
            side: Side::Local,
            items: vec![]
        }
        .image_text(&ZH),
        ""
    );
}

#[test]
fn drop_across_panes_transfers_into_the_target_folder() {
    let d = Dragged {
        side: Side::Local,
        items: vec![
            pick("/home/u", "a.txt", false),
            pick("/home/u/p", "b", true),
        ],
    };
    assert_eq!(
        drop_on(&d, Side::Remote, "C:\\Users\\x\\docs", false, &ZH),
        DropPlan::Transfer {
            to_dir: "C:\\Users\\x\\docs".into(),
            groups: vec![
                ("/home/u".into(), vec!["a.txt".into()]),
                ("/home/u/p".into(), vec!["b".into()]),
            ],
        },
        "传输不需要对方支持移动"
    );
    assert_eq!(
        drop_on(
            &Dragged {
                side: Side::Local,
                items: vec![]
            },
            Side::Remote,
            "/x",
            true,
            &ZH
        ),
        DropPlan::No(None)
    );
}

#[test]
fn drop_within_a_pane_moves_into_folders() {
    let d = Dragged {
        side: Side::Local,
        items: vec![pick("/r", "a.txt", false), pick("/r", "S", true)],
    };
    // 放到同栏的文件夹上：移动
    assert_eq!(
        drop_on(&d, Side::Local, "/r/A", true, &ZH),
        DropPlan::Move {
            to_dir: "/r/A".into(),
            groups: vec![("/r".into(), vec!["a.txt".into(), "S".into()])],
        }
    );
    // 放到自己身上或里面
    for target in ["/r/S", "/r/S/deep"] {
        assert_eq!(
            drop_on(&d, Side::Local, target, true, &ZH),
            DropPlan::No(Some("不能把文件夹移到它自己里面"))
        );
    }
    // 名字相近的不算里面
    assert!(matches!(
        drop_on(&d, Side::Local, "/r/SS", true, &ZH),
        DropPlan::Move { .. }
    ));
    // 本来就在那个文件夹里：什么也不做，不高亮
    let inside = Dragged {
        side: Side::Local,
        items: vec![pick("/r/A", "x", false)],
    };
    assert_eq!(
        drop_on(&inside, Side::Local, "/r/A", true, &ZH),
        DropPlan::No(None)
    );
    // 一部分已经在目标里：只移其余的
    let mixed = Dragged {
        side: Side::Local,
        items: vec![pick("/r/A", "x", false), pick("/r", "y", false)],
    };
    assert_eq!(
        drop_on(&mixed, Side::Local, "/r/A", true, &ZH),
        DropPlan::Move {
            to_dir: "/r/A".into(),
            groups: vec![("/r".into(), vec!["y".into()])],
        }
    );
    // 对方版本太旧：说明办法（对方栏内的拖动）
    let remote = Dragged {
        side: Side::Remote,
        items: vec![pick("/r", "a.txt", false)],
    };
    let DropPlan::No(Some(why)) = drop_on(&remote, Side::Remote, "/r/A", false, &ZH) else {
        panic!("应当说明原因");
    };
    assert!(why.contains("升级"));
}

// ── 重命名和新建 ──

fn exists_in<'a>(names: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
    move |n| names.contains(&n)
}

#[test]
fn rename_validation_and_commit() {
    let taken = ["b.txt", "CON.bak"];
    let exists = exists_in(&taken);
    let mut r = RenameEdit::new("/r", "a.txt");
    assert!(r.fresh && r.text == "a.txt");
    // 没改：直接结束
    assert_eq!(r.commit(false, &exists, &ZH), Commit::Unchanged);
    // 合格的新名字
    r.text = "报告.txt".into();
    r.check(false, &exists, &ZH);
    assert_eq!(r.error, None);
    assert_eq!(
        r.commit(false, &exists, &ZH),
        Commit::Do {
            dir: "/r".into(),
            from: "a.txt".into(),
            to: "报告.txt".into()
        }
    );
    // 各种不合格：输入框留着，原因写出来
    for (text, windows, hint) in [
        ("", false, "不能为空"),
        ("a/b", false, "分隔符"),
        ("..", false, ".."),
        ("b.txt", false, "已经有"),
        ("x:y", true, "Windows"),
        ("CON", true, "保留名"),
        ("end.", true, "结尾"),
    ] {
        r.text = text.into();
        assert_eq!(r.commit(windows, &exists, &ZH), Commit::Invalid, "{text}");
        assert!(
            r.error.as_deref().unwrap().contains(hint),
            "{text}: {:?}",
            r.error
        );
    }
    // 改回去：错误消失
    r.text = "a.txt".into();
    r.check(false, &exists, &ZH);
    assert_eq!(r.error, None);
    // Windows 上只改大小写不算撞名
    let upper = ["a.txt"];
    let mut r = RenameEdit::new("C:\\x", "a.txt");
    r.text = "A.txt".into();
    assert!(matches!(
        r.commit(true, &exists_in(&upper), &ZH),
        Commit::Do { .. }
    ));
    // 别的系统上 a.txt 和 A.txt 是两个文件
    let both = ["A.txt"];
    let mut r = RenameEdit::new("/x", "a.txt");
    r.text = "A.txt".into();
    assert_eq!(r.commit(false, &exists_in(&both), &ZH), Commit::Invalid);
}

#[test]
fn rename_selects_the_stem_only() {
    let mut r = RenameEdit::new("/r", "报告.final.docx");
    assert_eq!(r.select_len(false), "报告.final".chars().count());
    assert_eq!(r.select_len(true), "报告.final.docx".chars().count());
    r.text = ".bashrc".into();
    assert_eq!(r.select_len(false), 7, "点开头的是隐藏文件，不是扩展名");
    r.text = "Makefile".into();
    assert_eq!(r.select_len(false), 8);
}

#[test]
fn new_names_are_unique() {
    let taken = ["新建文件夹", "新建文件夹 (2)", "新建文件.txt"];
    let exists = exists_in(&taken);
    assert_eq!(unique_name("别的", &exists), "别的");
    assert_eq!(unique_name("新建文件夹", &exists), "新建文件夹 (3)");
    assert_eq!(unique_name("新建文件.txt", &exists), "新建文件 (2).txt");
    assert_eq!(unique_name(".env", &exists_in(&[".env"])), ".env (2)");
}

// ── 删除确认、属性 ──

#[test]
fn delete_prompt_says_where_things_go() {
    let items = vec![pick("/r", "a.txt", false), pick("/r", "夹", true)];
    let mut p = DeletePrompt::new(Side::Remote, items.clone(), PeerOs::Windows);
    assert_eq!(p.title(&ZH), "删除 a.txt、夹？");
    assert_eq!(p.title(&crate::gui::i18n::EN), "Delete a.txt, 夹?");
    assert!(p.body(&ZH).contains("对方电脑的回收站"), "{}", p.body(&ZH));
    assert_eq!(p.confirm_label(&ZH), "移到回收站");
    assert!(!p.permanent());
    // 永久删除要再确认一次，并且说清楚找不回来
    p.escalate();
    assert!(p.permanent());
    assert!(p.title(&ZH).starts_with("永久删除"));
    assert!(p.body(&ZH).contains("找不回来") && p.body(&ZH).contains("对方电脑"));
    assert_eq!(p.confirm_label(&ZH), "永久删除");
    // 本机 + macOS：废纸篓
    let p = DeletePrompt::new(Side::Local, items, PeerOs::Mac);
    assert!(p.body(&ZH).contains("本机的废纸篓"));
    assert_eq!(p.confirm_label(&ZH), "移到废纸篓");
    // 很多项：只列前三个
    let many: Vec<Picked> = (0..5)
        .map(|i| pick("/r", &format!("f{i}"), false))
        .collect();
    let p = DeletePrompt::new(Side::Local, many, PeerOs::Linux);
    assert_eq!(p.title(&ZH), "删除 f0、f1、f2 等 5 项？");
    let mut p2 = p.clone();
    p2.escalate();
    assert!(p2.body(&ZH).contains("本机"));
    assert_eq!(trash_name(PeerOs::Unknown, &ZH), "回收站");
}

#[test]
fn properties_for_one_and_many() {
    let mut t = tree();
    expand_a(&mut t);
    let rows = t.rows();
    let mut s = Selection::default();
    assert!(properties(&rows, &s, &ZH).is_empty());
    s.select_only("/r/a.txt");
    let p = properties(&rows, &s, &ZH);
    assert_eq!(p[0], ("名称".into(), "a.txt".into()));
    assert_eq!(p[1], ("位置".into(), "/r".into()));
    assert_eq!(p[2], ("类型".into(), "TXT 文件".into()));
    assert_eq!(p[3].1, "10 B（10 字节）");
    assert!(p[4].1.contains("1970-01-01"), "{p:?}");
    // 文件夹没有大小；没有修改时间说未知；没扩展名
    s.select_only("/r/B");
    let p = properties(&rows, &s, &ZH);
    assert_eq!(p[2].1, "文件夹");
    assert!(!p.iter().any(|(k, _)| k == "大小"));
    let mut t2 = Tree::default();
    t2.reset("/q");
    t2.set_listing(
        "/q",
        listing(vec![e("Makefile", false, 1, 0), e(".env", false, 1, 0)]),
    );
    let rows2 = t2.rows();
    s.select_only("/q/Makefile");
    let p = properties(&rows2, &s, &ZH);
    assert_eq!(p[2].1, "文件");
    assert_eq!(p.last().unwrap().1, "未知");
    s.select_only("/q/.env");
    assert_eq!(properties(&rows2, &s, &ZH)[2].1, "文件");
    // 多项
    s.select_all(&rows);
    let p = properties(&rows, &s, &ZH);
    assert_eq!(p[0].1, "6 项（3 个文件夹，3 个文件）");
    assert!(p[1].1.starts_with("31 B"), "{p:?}");
}

#[test]
fn arrow_keys_expand_collapse_and_walk_the_tree() {
    let mut t = tree();
    let rows = t.rows(); // A B a.txt b.txt
                         // 右：折叠的文件夹展开；文件不动；不认识的路径不动
    assert_eq!(arrow_right(&rows, "/r/A"), Nav::Expand("/r/A".into()));
    assert_eq!(arrow_right(&rows, "/r/a.txt"), Nav::Nothing);
    assert_eq!(arrow_right(&rows, "/nope"), Nav::Nothing);
    // 左：根下的项没有上一层
    assert_eq!(arrow_left(&rows, "/r/a.txt"), Nav::Nothing);
    assert_eq!(arrow_left(&rows, "/r/A"), Nav::Nothing);
    assert_eq!(arrow_left(&rows, "/nope"), Nav::Nothing);
    // 展开后：右进到第一个子项；左回到所在文件夹；展开着的文件夹左是折叠
    expand_a(&mut t);
    let rows = t.rows(); // A S x.txt B ...
    assert_eq!(arrow_right(&rows, "/r/A"), Nav::MoveTo("/r/A/S".into()));
    assert_eq!(arrow_left(&rows, "/r/A/x.txt"), Nav::MoveTo("/r/A".into()));
    assert_eq!(arrow_left(&rows, "/r/A"), Nav::Collapse("/r/A".into()));
    // 展开着但还在加载 / 是空的：下面是提示行，右键不动
    assert!(t.expand("/r/B"));
    let rows = t.rows();
    assert_eq!(arrow_right(&rows, "/r/B"), Nav::Nothing);
    // 展开着的最后一项：后面没有行了
    let mut one = Tree::default();
    one.reset("/o");
    one.set_listing("/o", listing(vec![e("d", true, 0, 0)]));
    one.expand("/o/d");
    one.set_listing("/o/d", listing(vec![]));
    assert_eq!(arrow_right(&one.rows(), "/o/d"), Nav::Nothing);
    let mut last = Tree::default();
    last.reset("/o");
    last.set_listing("/o", listing(vec![e("d", true, 0, 0)]));
    last.expand("/o/d");
    assert_eq!(arrow_right(&last.rows(), "/o/d"), Nav::Nothing);
    last.collapse("/o/d");
    last.set_listing("/o/d", listing(vec![e("c", false, 0, 0)]));
    last.expand("/o/d");
    assert_eq!(
        arrow_right(&last.rows(), "/o/d"),
        Nav::MoveTo("/o/d/c".into())
    );
}

#[test]
fn error_hints_say_what_to_do() {
    assert!(error_hint("打不开 /x：没有权限", Side::Local, &ZH)
        .unwrap()
        .contains("完全磁盘访问"));
    assert!(error_hint("没有权限", Side::Remote, &ZH)
        .unwrap()
        .contains("对方"));
    assert!(error_hint("打不开 /x：不存在", Side::Remote, &ZH)
        .unwrap()
        .contains("上一级"));
    assert_eq!(error_hint("磁盘坏了", Side::Local, &ZH), None);
}

// ── 操作的目标文件夹（右键点的文件夹、当前所在的文件夹）──

#[test]
fn right_click_target_folder_is_where_you_clicked() {
    let mut t = tree();
    expand_a(&mut t);
    let rows = t.rows();
    // 点在文件夹节点上：就是它（子文件夹也一样，不是根）
    assert_eq!(target_dir(&rows, Some("/r/A"), "/r"), "/r/A");
    assert_eq!(target_dir(&rows, Some("/r/A/S"), "/r"), "/r/A/S");
    // 点在文件上：文件所在的文件夹
    assert_eq!(target_dir(&rows, Some("/r/A/x.txt"), "/r"), "/r/A");
    assert_eq!(target_dir(&rows, Some("/r/a.txt"), "/r"), "/r");
    // 空白处、列表里已经没有的路径：这一栏的当前目录
    assert_eq!(target_dir(&rows, None, "/r"), "/r");
    assert_eq!(target_dir(&rows, Some("/r/gone"), "/r"), "/r");
}

#[test]
fn current_folder_follows_the_selection() {
    let mut t = tree();
    expand_a(&mut t);
    let rows = t.rows();
    let mut s = Selection::default();
    assert_eq!(focus_dir(&rows, &s, "/r"), "/r", "没选：根目录");
    // 选了一个文件夹（报告第 8 条：左栏选文件夹，下载应该落进去）
    s.select_only("/r/B");
    assert_eq!(focus_dir(&rows, &s, "/r"), "/r/B");
    // 选了一个文件：它所在的文件夹
    s.select_only("/r/A/x.txt");
    assert_eq!(focus_dir(&rows, &s, "/r"), "/r/A");
    s.select_only("/r/a.txt");
    assert_eq!(focus_dir(&rows, &s, "/r"), "/r");
    // 多选：都在同一个文件夹里就是它；跨文件夹回到根
    s.select_many(&["/r/A/x.txt".into(), "/r/A/S".into()]);
    assert_eq!(focus_dir(&rows, &s, "/r"), "/r/A");
    s.select_many(&["/r/A/x.txt".into(), "/r/a.txt".into()]);
    assert_eq!(focus_dir(&rows, &s, "/r"), "/r");
    // 选了两个文件夹：不猜，根目录
    s.select_many(&["/r/A".into(), "/r/B".into()]);
    assert_eq!(focus_dir(&rows, &s, "/r"), "/r");
}

#[test]
fn select_many_sets_anchor_and_ignores_empty() {
    let t = tree();
    let rows = t.rows();
    let mut s = Selection::default();
    s.select_many(&[]);
    assert!(s.is_empty());
    s.select_many(&["/r/a.txt".into(), "/r/b.txt".into()]);
    assert_eq!(s.len(), 2);
    assert_eq!(s.cursor(), Some("/r/a.txt"));
    assert_eq!(sel_paths(&s, &rows), ["/r/a.txt", "/r/b.txt"]);
}

#[test]
fn landed_names_follow_conflict_renames() {
    let names = vec!["a.txt".to_owned(), "夹".to_owned()];
    assert_eq!(landed_names(&names, &[]), names);
    let saved = [
        ("a.txt".to_owned(), "a (2).txt".to_owned()),
        // 夹里面的文件改了名，夹本身的名字不变
        ("夹/x.txt".to_owned(), "夹/x (2).txt".to_owned()),
    ];
    assert_eq!(landed_names(&names, &saved), ["a (2).txt", "夹"]);
    // 最终路径带目录的不是顶层改名
    let nested = [("a.txt".to_owned(), "d/a.txt".to_owned())];
    assert_eq!(landed_names(&names, &nested), names);
}

#[test]
fn context_menu_is_as_wide_as_explorers() {
    const { assert!(MENU_WIDTH >= 200.0 && MENU_WIDTH <= 260.0) };
    const { assert!(MENU_ROW_H >= 22.0) };
}
