//! VT 解析保留跨包的 UTF-8、光标移动及屏幕擦除状态。只有解析完输出才能确认序号。
//! 每次刷新向系统界面发纯文本快照，终端控制序列不交给原生控件。
use super::{display, Command, Events, Worker};
use crate::json_string;
use peerdesk_net::term_client::{self, CellSize, TermEvent, Theme};
use peerdesk_net::Link;
use std::time::Duration;

const COLS: u16 = 80;
const ROWS: u16 = 24;
/// History is scoped to this handle. Keep the per-frame JNI/Swift snapshot
/// bounded even for a long-running command producing continuous output.
const HISTORY: usize = 512;
const CELL: CellSize = CellSize {
    width: 8,
    height: 16,
};

struct Screen {
    parser: vt100::Parser,
    expected: Option<u64>,
}

impl Screen {
    fn new() -> Self {
        Self {
            parser: vt100::Parser::new(ROWS, COLS, HISTORY),
            expected: None,
        }
    }
    fn snapshot(&mut self, at: u64, bytes: &[u8]) {
        let (rows, cols) = self.parser.screen().size();
        self.parser = vt100::Parser::new(rows, cols, HISTORY);
        self.parser.process(bytes);
        self.expected = Some(at);
    }
    fn output(&mut self, at: u64, bytes: &[u8]) -> Result<u64, String> {
        if self.expected.is_some_and(|expected| expected != at) {
            return Err("终端输出不连续，请重新连接".into());
        }
        let next = at
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| "终端输出序号无效".to_owned())?;
        self.parser.process(bytes);
        self.expected = Some(next);
        Ok(next)
    }
    fn resize(&mut self, cols: u16, rows: u16) {
        let screen = self.parser.screen_mut();
        let (row, _) = screen.cursor_position();
        if row >= rows && !screen.alternate_screen() {
            // set_size truncates the bottom. Move the oldest lines into
            // history first, keeping the active prompt above the keyboard.
            // A second decoder applies the local scroll without disturbing
            // a partial UTF-8 character or escape sequence on the wire.
            let mut local = vt100::Parser::new(1, 1, 0);
            std::mem::swap(screen, local.screen_mut());
            local.process(format!("\x1b[{}S", row + 1 - rows).as_bytes());
            std::mem::swap(screen, local.screen_mut());
        }
        screen.set_size(rows, cols);
    }

    fn draw(&mut self, events: &Events) {
        let screen = self.parser.screen_mut();
        let (rows, cols) = screen.size();
        let (row, col) = screen.cursor_position();
        // Screen events can be coalesced. Send a self-contained view, keeping
        // grid dimensions and the PTY cursor relative to the live page.
        screen.set_scrollback(HISTORY);
        let history = screen.scrollback();
        let mut remaining = history;
        let mut text = String::new();
        while remaining > 0 {
            let count = remaining.min(usize::from(rows));
            // A row from before rotation can be wider than the current grid.
            for line in screen.rows(0, u16::MAX).take(count) {
                text.push_str(&line);
                text.push('\n');
            }
            remaining -= count;
            screen.set_scrollback(remaining);
        }
        for (i, line) in screen.rows(0, cols).enumerate() {
            if i > 0 {
                text.push('\n');
            }
            text.push_str(&line);
        }
        let text = json_string(&text);
        let visible = !screen.hide_cursor();
        events.send(
            "screen",
            format!(
                r#","text":{text},"cols":{cols},"rows":{rows},"historyRows":{history},"cursorRow":{row},"cursorCol":{col},"cursorVisible":{visible}"#
            ),
        );
    }
}

pub(super) async fn run(link: &Link, worker: &mut Worker) -> Result<(), String> {
    let open = term_client::open(link, COLS, ROWS, CELL, Theme::default());
    let mut session = tokio::select! {
        () = crate::stopped(&mut worker.stop) => return Ok(()),
        result = tokio::time::timeout(Duration::from_secs(20), open) => {
            result.map_err(|_| "打开终端超时".to_owned())?.map_err(display)?
        }
    };
    let mut screen = Screen::new();
    let mut dirty = false;
    let mut repaint = tokio::time::interval(Duration::from_millis(32));
    repaint.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = crate::stopped(&mut worker.stop) => {
                // 关闭页面即结束远端工具，给 Close 足够时间发出，不能只断开流把 shell 留在主机。
                session.input.close();
                let _ = tokio::time::timeout(Duration::from_secs(1), async {
                    while let Some(event) = session.events.recv().await {
                        if matches!(event, TermEvent::Closed(_) | TermEvent::Exit { .. } | TermEvent::Refused { .. }) {
                            break;
                        }
                    }
                }).await;
                return Ok(());
            }
            Some(command) = worker.commands.recv() => match command {
                Command::Input(text) => session.input.input(text.as_bytes()),
                Command::Resize(cols, rows) => {
                    screen.resize(cols, rows);
                    session.input.resize(cols, rows, CELL);
                    dirty = true;
                }
                Command::Upload { .. } | Command::Download { .. } |
                Command::List(_) | Command::CreateDir { .. } | Command::Places | Command::Cancel => {
                    return Err("终端操作无效".into());
                }
            },
            _ = repaint.tick(), if dirty => {
                screen.draw(&worker.events);
                dirty = false;
            }
            event = session.events.recv() => match event {
                Some(TermEvent::Opened { .. }) => dirty = true,
                Some(TermEvent::Snapshot { at, bytes, .. }) => {
                    screen.snapshot(at, &bytes);
                    session.input.ack(at);
                    dirty = true;
                }
                Some(TermEvent::Output { at, bytes }) => {
                    session.input.ack(screen.output(at, &bytes)?);
                    dirty = true;
                }
                Some(TermEvent::Exit { code }) => {
                    screen.draw(&worker.events);
                    return if code == 0 { Ok(()) } else { Err(format!("终端进程已退出（{code}）")) };
                }
                Some(TermEvent::Refused { reason, .. } | TermEvent::Closed(reason)) => return Err(reason),
                None => return Err("终端连接已关闭".into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_is_parsed_before_ack_and_snapshots_reset_the_sequence() {
        let mut s = Screen::new();
        let text = "你好".as_bytes();
        assert_eq!(s.output(0, text.get(..2).unwrap_or_default()), Ok(2));
        assert_eq!(s.output(2, text.get(2..).unwrap_or_default()), Ok(6));
        assert_eq!(s.parser.screen().contents(), "你好");
        assert!(s.output(17, b"x").is_err());
        s.snapshot(25, b"\x1b[2J\x1b[H\x1b[31mtest\x1b[0m");
        assert_eq!(s.output(25, b"\rT"), Ok(27));
        s.resize(48, 20);
        let e = Events::default();
        s.draw(&e);
        let result = e.pop().unwrap_or_default();
        assert!(result.contains("Test"));
        assert!(result.contains("\"cursorCol\":1"));
        assert!(result.contains("\"cols\":48"));
        assert!(!result.contains("\\u001b"));
    }

    fn frame(screen: &mut Screen) -> String {
        let events = Events::default();
        screen.draw(&events);
        assert_eq!(screen.parser.screen().scrollback(), 0);
        events.pop().unwrap()
    }

    #[test]
    fn history_is_ordered_bounded_and_private_to_the_main_screen() {
        let mut s = Screen::new();
        s.resize(22, 3);
        let lines = (0..HISTORY + 5)
            .map(|i| format!("line-{i:04}\r\n"))
            .collect::<String>();
        let at = s.output(0, lines.as_bytes()).unwrap();
        let first = frame(&mut s);
        assert!(first.contains(&format!("\"historyRows\":{HISTORY},")));
        assert!(first.contains(r#""text":"line-0003\u000aline-0004\u000aline-0005"#));
        assert!(!first.contains("line-0002"));
        assert_eq!(first, frame(&mut s));
        let at = s.output(at, b"\x1b[?1049hfull-screen").unwrap();
        let alternate = frame(&mut s);
        assert!(alternate.contains("\"historyRows\":0,"));
        assert!(!alternate.contains("line-"));
        s.output(at, b"\x1b[?1049l").unwrap();
        assert_eq!(first, frame(&mut s));
        s.snapshot(77, b"fresh");
        let fresh = frame(&mut s);
        assert!(fresh.contains("fresh") && !fresh.contains("line-"));
    }

    #[test]
    fn a_smaller_keyboard_viewport_preserves_the_prompt_and_pending_utf8() {
        let mut s = Screen::new();
        s.resize(24, 4);
        let at = s
            .output(0, b"long-first-row\r\nsecond\r\nthird\r\n$ \xe4")
            .unwrap();
        s.resize(9, 2);
        s.output(at, b"\xbd\xa0").unwrap();
        let view = frame(&mut s);
        assert!(
            view.contains(r#"long-first-row\u000asecond\u000athird\u000a$ 你"#),
            "{view}"
        );
        assert!(view.contains("\"historyRows\":2,\"cursorRow\":1,"));
        s.resize(80, 24);
        assert!(frame(&mut s).contains(r#"third\u000a$ 你"#));
    }
}
