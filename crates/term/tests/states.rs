//! 快照对各种终端状态的还原：每个用例手写一小段转义序列，把仿真器带到一个具体状态，
//! 快照还原后逐项比较，再接着喂同样的后续输出，两边仍然一致。
//! （真实程序的输出见 `oracle.rs`；这里是为了把真实录制里不一定出现的状态逐个钉住。）

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::cast_precision_loss
)]

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use peerdesk_term::emu::Emu;
use peerdesk_term::oracle::diff;
use peerdesk_term::snapshot::{snapshot, SnapshotOptions};

const COLS: u16 = 40;
const ROWS: u16 = 12;

fn new_emu() -> Emu {
    Emu::new(COLS, ROWS, 1000)
}

/// 喂 `setup` 后做快照并还原，比较；再各喂 `follow`，再比较。
fn check(name: &str, setup: &[u8], follow: &[u8]) {
    let mut a = new_emu();
    a.feed(setup);
    let snap = snapshot(&mut a, &SnapshotOptions::default());
    let mut b = new_emu();
    b.feed(&snap.bytes);
    if let Some(d) = diff(&mut a, &mut b) {
        panic!(
            "{name}: 还原后不一致：{d}\n快照：{:?}",
            String::from_utf8_lossy(&snap.bytes)
        );
    }
    a.feed(follow);
    b.feed(follow);
    if let Some(d) = diff(&mut a, &mut b) {
        panic!("{name}: 继续输出后不一致：{d}");
    }
}

const MORE: &[u8] =
    b"more\x1b[1;32mgreen\r\nline two\r\n\x1b[2Kx\x1b[3Cy\n\n\n\n\n\n\n\n\n\n\n\n\n\nend";

#[test]
fn empty_terminal() {
    check("空", b"", MORE);
}

#[test]
fn pen_colors_and_attributes() {
    check("笔", b"\x1b[1;3;4;31;44mhello", MORE);
    check("真彩", b"\x1b[38;2;10;20;30;48;2;200;100;50mtrue", MORE);
    check(
        "256 色",
        b"\x1b[38;5;196;48;5;21m256 \x1b[7mrev\x1b[0m \x1b[2;9;8mx\x1b[22;28m",
        MORE,
    );
    check("亮色", b"\x1b[91;102mbright", MORE);
    check(
        "下划线种类",
        b"\x1b[4:2ma\x1b[4:3mb\x1b[4:4mc\x1b[4:5md\x1b[24me",
        MORE,
    );
    check(
        "下划线颜色",
        b"\x1b[4;58;2;1;2;3mx\x1b[58;5;99my\x1b[59mz\x1b[4;58;2;9;8;7m",
        MORE,
    );
}

#[test]
fn cursor_position_and_shape() {
    check("光标位置", b"\x1b[5;10Hx\x1b[3;3H", MORE);
    for shape in 0..=6 {
        check("形状", format!("\x1b[{shape} qabc").as_bytes(), MORE);
    }
    check("隐藏光标", b"abc\x1b[?25l", MORE);
}

#[test]
fn pending_wrap_at_the_last_column() {
    let line: Vec<u8> = std::iter::repeat_n(b'x', usize::from(COLS)).collect();
    check("等待换行", &line, b"y\r\nz");
    let mut colored = b"\x1b[41m".to_vec();
    colored.extend(&line);
    check("等待换行带背景", &colored, b"y\r\nz");
    // 最后一列是宽字符的后半。
    let mut wide: Vec<u8> = std::iter::repeat_n(b'x', usize::from(COLS) - 2).collect();
    wide.extend("中".as_bytes());
    check("宽字符在行尾", &wide, b"y\r\nz");
    // 等待换行时的零宽字符。
    let mut zw = line.clone();
    zw.extend("\u{301}".as_bytes());
    check("等待换行加零宽", &zw, b"y\r\nz");
}

#[test]
fn wide_characters_and_wrapping() {
    // 宽字符放不下：行尾留一个空位，字符挤到下一行。
    let mut v: Vec<u8> = std::iter::repeat_n(b'x', usize::from(COLS) - 1).collect();
    v.extend("中文字".as_bytes());
    check("宽字符挤到下一行", &v, MORE);
    let long: String = "宽".repeat(70);
    check("整行宽字符", long.as_bytes(), MORE);
    let mut long_line: Vec<u8> = std::iter::repeat_n(b'a', 200).collect();
    long_line.extend(b"\r\nshort\r\n");
    check("很长的换行", &long_line, MORE);
    check(
        "组合字符",
        "e\u{301}\u{302} a\u{200d}b 👨\u{200d}👩 ❤\u{fe0f} 🇨🇳".as_bytes(),
        MORE,
    );
}

#[test]
fn scroll_region_origin_and_scrolling() {
    check("滚动区域", b"\x1b[3;8r\x1b[5;1Habc", MORE);
    check(
        "滚动区域里滚过",
        b"\x1b[3;8r\x1b[8;1H1\n2\n3\n4\n5\n6\n7\n8\n9",
        MORE,
    );
    check("原点模式", b"\x1b[3;8r\x1b[?6h\x1b[2;3Hxyz", MORE);
    check("只有 top", b"\x1b[4rx", MORE);
    // 历史 + 滚动区域：区域滚动不进 scrollback。
    check(
        "区域外有 scrollback",
        b"1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n\x1b[2;5r\x1b[5;1H\n\n\n",
        MORE,
    );
}

#[test]
fn modes() {
    check("插入模式", b"abcdef\r\x1b[4hXY", MORE);
    check("换行即回车", b"\x1b[20habc\ndef", MORE);
    check("关自动换行", b"\x1b[?7l", &[b'z'; 100]);
    check("应用光标键和小键盘", b"\x1b[?1h\x1b=", MORE);
    check("括号粘贴", b"\x1b[?2004h", MORE);
    check("鼠标 1000", b"\x1b[?1000h\x1b[?1006h", MORE);
    check("鼠标 1002", b"\x1b[?1002h\x1b[?1006h\x1b[?1004h", MORE);
    check("鼠标 1003 UTF8", b"\x1b[?1003h\x1b[?1005h", MORE);
    check("关备用滚动", b"\x1b[?1007l\x1b[?1042l", MORE);
    check("kitty 键盘", b"\x1b[=5;1u", MORE);
    check("kitty 键盘 全部", b"\x1b[=31;1u", MORE);
}

#[test]
fn saved_cursor() {
    check(
        "存光标",
        b"\x1b[5;5H\x1b[31m\x1b7\x1b[1;1H\x1b[0mabc",
        b"\x1b8Z",
    );
    check(
        "存光标在备用屏",
        b"p\x1b[?1049h\x1b[5;5H\x1b[32m\x1b7\x1b[1;1Hq",
        b"\x1b8Z",
    );
}

#[test]
fn palette_and_title() {
    check(
        "调色板",
        b"\x1b]4;1;rgb:ff/00/00\x07\x1b]4;200;rgb:01/02/03\x07\x1b]10;rgb:aa/bb/cc\x07\x1b]11;rgb:10/20/30\x07\x1b]12;rgb:99/88/77\x07",
        MORE,
    );
    check("标题", "\x1b]2;标题 title\x07x".as_bytes(), MORE);
    check("标题栈", b"\x1b]2;one\x07\x1b[22t\x1b]2;two\x07", MORE);
}

#[test]
fn hyperlinks() {
    check(
        "链接已关闭",
        b"\x1b]8;id=a;https://example.com/x\x1b\\link\x1b]8;;\x1b\\ plain",
        MORE,
    );
    check(
        "链接没关",
        b"\x1b]8;id=a;https://example.com/x\x1b\\link",
        b"more",
    );
    check(
        "没有 id 的链接",
        b"\x1b]8;;https://a.b\x1b\\l1\x1b]8;;\x1b\\ \x1b]8;;https://a.b\x1b\\l2\x1b]8;;\x1b\\",
        MORE,
    );
}

#[test]
fn tabs_and_erased_cells() {
    check("制表符", b"a\tb\t\tc\r\n\tx", MORE);
    check("制表符带背景", b"\x1b[44m\x1b[2J\x1b[H\ta\x1b[0m\tb", MORE);
    check(
        "擦除带背景",
        b"\x1b[44m\x1b[2Jabc\x1b[K\x1b[3;3H\x1b[1J",
        MORE,
    );
    check(
        "擦除到屏幕尾",
        b"line1\r\nline2\r\n\x1b[41m\x1b[1;3H\x1b[J",
        MORE,
    );
    check("插入删除", b"abcdefgh\r\x1b[3@\x1b[2P\x1b[2L\x1b[M", MORE);
}

#[test]
fn alternate_screen() {
    // 主屏有 scrollback、光标在中间；备用屏里有内容、自己的光标和笔。
    let mut setup = Vec::new();
    for i in 0..40 {
        setup.extend(format!("primary line {i}\r\n").as_bytes());
    }
    setup.extend(b"\x1b[31mred\x1b[0m\x1b[3;5H");
    setup.extend(b"\x1b[?1049h\x1b[2J\x1b[H\x1b[44malt screen\x1b[0m\r\nsecond\x1b[?1000h\x1b[?1006h\x1b[8;9H\x1b[1m");
    check("备用屏", &setup, MORE);
    // 退出备用屏后主屏原样恢复。
    check("备用屏退出", &setup, b"\x1b[?1049l\x1b[?1000lback");
    // 备用屏里设置了滚动区域、等待换行。
    let mut with_region = setup.clone();
    with_region.extend(b"\x1b[2;9r\x1b[9;1H");
    with_region.extend([b'z'; 40]);
    check("备用屏滚动区域", &with_region, b"\x1b[?1049l");
}

#[test]
fn synchronized_update_in_progress() {
    // 同步更新进行到一半：快照前会先把攒着的字节处理掉。
    check(
        "同步更新",
        b"before\x1b[?2026hinside \x1b[5;5Hsync",
        b"\x1b[?2026lafter",
    );
}

fn row_text(e: &Emu, line: i32) -> String {
    let grid = e.term().grid();
    (0..usize::from(COLS))
        .map(|c| grid[Line(line)][Column(c)].c)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn history(e: &Emu) -> usize {
    e.term().grid().history_size()
}

#[test]
fn history_limits() {
    let mut a = Emu::new(COLS, ROWS, 1000);
    for i in 0..100 {
        a.feed(format!("line {i:03}\r\n").as_bytes());
    }
    assert_eq!(history(&a), 100 + 1 - usize::from(ROWS));
    let restore = |a: &mut Emu, opts: &SnapshotOptions| {
        let snap = snapshot(a, opts);
        let mut b = Emu::new(COLS, ROWS, 1000);
        b.feed(&snap.bytes);
        (b, snap)
    };
    // 不限制：全部带上。
    let (mut b, _) = restore(&mut a, &SnapshotOptions::default());
    assert!(diff(&mut a, &mut b).is_none());
    // 限制行数：只带最近的 10 行 scrollback，屏幕一样。
    let opts = SnapshotOptions {
        max_history_lines: 10,
        ..SnapshotOptions::default()
    };
    let (b, _) = restore(&mut a, &opts);
    assert_eq!(history(&b), 10);
    for line in -10..i32::from(ROWS) {
        assert_eq!(row_text(&a, line), row_text(&b, line), "第 {line} 行");
    }
    // 限制行数为 0：只有屏幕。
    let opts = SnapshotOptions {
        max_history_lines: 0,
        ..SnapshotOptions::default()
    };
    let (b, _) = restore(&mut a, &opts);
    assert_eq!(history(&b), 0);
    assert_eq!(row_text(&a, 0), row_text(&b, 0));
    // 限制字节：scrollback 部分不超过预算，保留的是最近的行。
    let opts = SnapshotOptions {
        max_history_bytes: 200,
        ..SnapshotOptions::default()
    };
    let (b, snap) = restore(&mut a, &opts);
    assert!(history(&b) > 0 && history(&b) < 30, "{}", history(&b));
    assert!(
        snap.bytes.len() < 200 + 40 * usize::from(ROWS) + 600,
        "{}",
        snap.bytes.len()
    );
    for line in -i32::try_from(history(&b)).unwrap()..i32::from(ROWS) {
        assert_eq!(row_text(&a, line), row_text(&b, line), "第 {line} 行");
    }
}

#[test]
fn history_never_starts_in_the_middle_of_a_wrapped_line() {
    let mut a = Emu::new(COLS, ROWS, 1000);
    // 每个逻辑行 100 个字符 = 3 个物理行。
    for i in 0..30 {
        a.feed(format!("{}\r\n", format!("{i:02}").repeat(50)).as_bytes());
    }
    for keep in 0..40 {
        let opts = SnapshotOptions {
            max_history_lines: keep,
            ..SnapshotOptions::default()
        };
        let snap = snapshot(&mut a, &opts);
        let mut b = Emu::new(COLS, ROWS, 1000);
        b.feed(&snap.bytes);
        // 起点调整到逻辑行开头，所以最早那一行不会是“上一行的延续”。
        let first = -i32::try_from(history(&b)).unwrap();
        if history(&b) > 0 {
            let prev_wrapped = b.term().grid()[Line(first - 1 + 1)][Column(0)].c;
            assert_ne!(prev_wrapped, ' ');
        }
        assert!(history(&b) <= keep);
    }
}

#[test]
fn pending_bytes_are_reported_for_unfinished_sequences() {
    let cases: &[(&[u8], usize)] = &[
        (b"abc", 0),
        (b"abc\x1b", 1),
        (b"abc\x1b[", 2),
        (b"abc\x1b[3", 3),
        (b"abc\x1b[31", 4),
        (b"abc\x1b[31m", 0),
        (b"abc\x1b]2;ti", 6),
        (b"abc\x1b]2;ti\x07", 0),
        (b"abc\x1b]2;ti\x1b", 1),
        (b"abc\x1b]2;ti\x1b\\", 0),
        (b"\x1bPqabc", 6),
        (b"\x1bPqabc\x1b\\", 0),
        (b"\x1b(", 2),
        (b"\x1b(0", 0),
        (b"\x1b7", 0),
        (b"\x1b[31\x18", 0),
        (b"\x1b[31\x1b[", 2),
        (b"\xe4\xb8", 2),
        (b"\xe4", 1),
        (b"\xe4\xb8\xad", 0),
        (b"\xf0\x9f\x98", 3),
        (b"ok\xff", 0),
        (b"\x1b[?2004", 7),
    ];
    for (bytes, want) in cases {
        let mut e = new_emu();
        e.feed(bytes);
        assert_eq!(
            e.pending_len(),
            Some(*want),
            "{:?}",
            String::from_utf8_lossy(bytes)
        );
        // 分成两次喂：结果相同。
        let mut e2 = new_emu();
        for b in *bytes {
            e2.feed(std::slice::from_ref(b));
        }
        assert_eq!(e2.pending_len(), Some(*want), "逐字节 {bytes:?}");
        assert_eq!(e2.fed(), u64::try_from(bytes.len()).unwrap());
    }
    // 太长的 OSC（大段 OSC 52、内嵌图片）：不知道多长，返回 None；结束时记下位置。
    let mut e = new_emu();
    e.feed(b"abc\x1b]52;c;");
    assert_eq!(e.pending_len(), Some(7));
    e.feed(&vec![b'a'; 70_000]);
    assert_eq!(e.pending_len(), None);
    let snap = snapshot(&mut e, &SnapshotOptions::default());
    assert_eq!(snap.pending, None);
    assert_eq!(e.take_overlong_end(), None, "还没结束");
    e.feed(b"more");
    assert_eq!(e.pending_len(), None);
    let before = e.fed();
    e.feed(b"\x07tail");
    assert_eq!(e.pending_len(), Some(0));
    assert_eq!(e.take_overlong_end(), Some(before + 1));
    assert_eq!(e.take_overlong_end(), None, "只取一次");
    // 结束位置在一个块的中间时也对。
    let mut e = new_emu();
    e.feed(b"\x1b]1337;File=");
    e.feed(&vec![b'x'; 100_000]);
    e.feed(b"\x1b\\ok");
    assert_eq!(e.take_overlong_end(), Some(12 + 100_000 + 2));
}

/// 快照 + 没结束的尾巴：在每个字节处切断一段混合了各种序列的输出。
#[test]
fn cut_at_every_byte_of_a_mixed_stream() {
    let stream: &[u8] = "plain \x1b[1;31mred\x1b[0m 中文😀\x1b]2;title\x07\x1b[5;5H\x1b[?1049h\x1b[2J\x1b[3;3Halt\x1b]8;;http://x\x1b\\l\x1b]8;;\x1b\\\x1b[?1049lend\r\n\x1bP1$rabc\x1b\\tail".as_bytes();
    let mut reference = new_emu();
    reference.feed(stream);
    for cut in 0..=stream.len() {
        let mut a = new_emu();
        a.feed(&stream[..cut]);
        let pending = a.pending_len().unwrap();
        let snap = snapshot(&mut a, &SnapshotOptions::default());
        assert_eq!(snap.pending, Some(pending));
        let mut b = new_emu();
        b.feed(&snap.bytes);
        if let Some(d) = diff(&mut a, &mut b) {
            panic!("切在 {cut}：{d}");
        }
        b.feed(&stream[cut - pending..]);
        if let Some(d) = diff(&mut b, &mut reference) {
            panic!("切在 {cut}（未结束 {pending}）后继续：{d}");
        }
    }
}

/// 检验“标准答案”本身：故意弄坏的快照必须被比较函数发现，否则测试没有意义。
#[test]
fn the_oracle_detects_damage() {
    let mut setup = Vec::new();
    for i in 0..30 {
        setup.extend(format!("\x1b[3{}mline {i}\x1b[0m\r\n", i % 8).as_bytes());
    }
    setup.extend(b"\x1b[?1000h\x1b[3;9r\x1b]2;t\x07\x1b[5 q\x1b[4;4Hx");
    let mut a = new_emu();
    a.feed(&setup);
    let good = snapshot(&mut a, &SnapshotOptions::default()).bytes;
    let try_with = |bytes: &[u8]| -> bool {
        let mut b = new_emu();
        b.feed(bytes);
        diff(&mut a_clone(&setup), &mut b).is_none()
    };
    assert!(try_with(&good), "没弄坏的快照应该一致");
    let text = String::from_utf8(good.clone()).unwrap();
    let mutations: Vec<(&str, String)> = vec![
        ("去掉鼠标模式", text.replace("\x1b[?1000h", "")),
        ("去掉滚动区域", text.replace("\x1b[3;9r", "")),
        ("去掉标题", text.replace("\x1b]2;t\x1b\\", "")),
        ("光标形状", text.replace("\x1b[5 q", "\x1b[2 q")),
        ("改一个字", text.replacen("line 7", "line 8", 1)),
        ("去掉颜色", text.replacen("\x1b[0;34m", "\x1b[0m", 1)),
        ("丢掉最旧的一行", text.replacen("line 0", "", 1)),
        ("丢掉末尾", text[..text.len() - 40].to_owned()),
    ];
    for (what, bad) in mutations {
        assert_ne!(bad, text, "{what}：没有改动，用例失效");
        assert!(!try_with(bad.as_bytes()), "{what}：比较函数没发现差异");
    }
}

fn a_clone(setup: &[u8]) -> Emu {
    let mut e = new_emu();
    e.feed(setup);
    e
}

#[test]
fn tab_near_the_end_and_wide_char_after_gap() {
    check("行尾的制表符", b"\x1b[1;38Ha\t\tb", MORE);
    // 宽字符放不下被挤到下一行，前面有一大段空白：光标要先跳到最后一列。
    check(
        "空白后的行尾宽字符",
        "\x1b[1;5Hx\x1b[1;40H中后".as_bytes(),
        MORE,
    );
    check(
        "链接 id 带冒号",
        b"\x1b]8;id=a:b;https://e.com\x1b\\x\x1b]8;;\x1b\\",
        MORE,
    );
}

#[test]
fn the_oracle_reports_every_kind_of_difference() {
    let base = |feed: &[u8], cols: u16| {
        let mut e = Emu::new(cols, ROWS, 1000);
        e.feed(feed);
        e
    };
    assert!(diff(&mut base(b"a", COLS), &mut base(b"a", COLS + 1))
        .unwrap()
        .contains("尺寸"));
    assert!(diff(&mut base(b"a", COLS), &mut base(b"b", COLS))
        .unwrap()
        .contains("第 0 行第 0 列"));
    assert!(diff(&mut base(b"a", COLS), &mut base(b"a\x1b[2;3H", COLS))
        .unwrap()
        .contains("屏幕状态"));
    assert!(diff(
        &mut base(b"\x1b]4;1;rgb:1/2/3\x07", COLS),
        &mut base(b"", COLS)
    )
    .unwrap()
    .contains("调色板"));
    assert!(diff(&mut base(b"\x1b[?1049h", COLS), &mut base(b"", COLS))
        .unwrap()
        .contains("模式"));
    // 两边都在备用屏、模式相同，但主屏内容不同。
    let a = b"x\x1b[?1049h".as_slice();
    let b = b"y\x1b[?1049h".as_slice();
    assert!(diff(&mut base(a, COLS), &mut base(b, COLS))
        .unwrap()
        .contains("主屏"));
    // 备用屏内容不同。
    let a = b"\x1b[?1049hx".as_slice();
    let b = b"\x1b[?1049hy".as_slice();
    assert!(diff(&mut base(a, COLS), &mut base(b, COLS))
        .unwrap()
        .contains("备用屏"));
}

#[test]
fn host_emulator_answers_queries_with_the_controllers_theme() {
    use peerdesk_term::proto::{CellSize, Theme};
    let mut e = new_emu();
    // 默认深色主题：OSC 11 问背景色。
    e.feed(b"\x1b]11;?\x07");
    assert_eq!(e.take_replies(), b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07");
    let mut palette = Theme::default().palette;
    palette[1] = [0xaa, 0xbb, 0xcc];
    let theme = Theme {
        bg: [0xff, 0xff, 0xf0],
        fg: [0x10, 0x20, 0x30],
        cursor: [1, 2, 3],
        palette,
    };
    e.set_theme(theme);
    e.feed(
        b"\x1b]11;?\x1b\\\x1b]10;?\x07\x1b]12;?\x07\x1b]4;1;?\x07\x1b]4;21;?\x07\x1b]4;244;?\x07",
    );
    let r = String::from_utf8(e.take_replies()).unwrap();
    assert!(r.contains("\x1b]11;rgb:ffff/ffff/f0f0\x1b\\"), "{r:?}");
    assert!(r.contains("\x1b]10;rgb:1010/2020/3030\x07"), "{r:?}");
    assert!(r.contains("\x1b]12;rgb:0101/0202/0303\x07"), "{r:?}");
    assert!(r.contains("\x1b]4;1;rgb:aaaa/bbbb/cccc\x07"), "{r:?}");
    assert!(r.contains("\x1b]4;21;rgb:0000/0000/ffff\x07"), "{r:?}");
    assert!(r.contains("\x1b]4;244;rgb:8080/8080/8080\x07"), "{r:?}");
    // 程序自己设过的颜色优先。
    e.feed(b"\x1b]11;rgb:12/34/56\x07\x1b]11;?\x07");
    assert_eq!(e.take_replies(), b"\x1b]11;rgb:1212/3434/5656\x07");
    // 像素尺寸：CSI 14 t；字符尺寸：CSI 18 t。
    e.set_cell_size(CellSize {
        width: 9,
        height: 18,
    });
    e.feed(b"\x1b[14t\x1b[18t");
    assert_eq!(e.take_replies(), b"\x1b[4;216;360t\x1b[8;12;40t");
    // 查询太多时有上限，不会无限攒。
    for _ in 0..200 {
        e.feed(b"\x1b]11;?\x07");
    }
    assert!(e.take_replies().len() < 64 * 1024);
}
