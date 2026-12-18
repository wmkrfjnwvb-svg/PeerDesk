use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::sync::mpsc;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::{PollMode, RustConnection, Stream};
use x11rb::utils::RawFdContainer;
use x11rb::x11_utils::{Serialize, TryParse};

const CLIP: u32 = 100;
const FORMATS: u32 = 101;
const URIS: u32 = 102;
const FILES: u32 = 103;
const CUT: u32 = 104;

// 内存流只接收本次请求，直接驱动 x11rb 的序列号、请求检查和事件解码。
#[derive(Default)]
struct Display {
    pending: Vec<u8>,
    replies: VecDeque<u8>,
    sequence: u16,
    window: u32,
    refuse: bool,
    disconnect: bool,
    writes: Vec<(u32, u32, u8, Vec<u8>)>,
    notifications: Vec<(u32, u32)>,
}

fn word(packet: &[u8], offset: usize) -> u32 {
    u32::from_ne_bytes(packet[offset..offset + 4].try_into().unwrap())
}

impl Display {
    fn reply(&mut self, value: u32) {
        let mut packet = [0; 32];
        packet[0] = 1;
        packet[2..4].copy_from_slice(&self.sequence.to_ne_bytes());
        packet[8..12].copy_from_slice(&value.to_ne_bytes());
        self.replies.extend(packet);
    }

    fn events(&mut self) {
        let mut packet = [0; 32];
        packet[0] = MAP_NOTIFY_EVENT;
        packet[2..4].copy_from_slice(&self.sequence.to_ne_bytes());
        self.replies.extend(packet);
        for (owner, selection, target, property) in [
            (0, CLIP, URIS, 1),
            (self.window, 99, URIS, 1),
            (self.window, CLIP, FORMATS, NONE),
            (self.window, CLIP, CUT, 77),
            (self.window, CLIP, URIS, 78),
            (self.window, CLIP, FILES, 79),
            (self.window, CLIP, 999, 80),
            (self.window, CLIP, URIS, 81),
        ] {
            let event = SelectionRequestEvent {
                response_type: SELECTION_REQUEST_EVENT,
                sequence: self.sequence,
                time: 55,
                owner,
                requestor: 42,
                selection,
                target,
                property,
            }
            .serialize();
            let mut bytes = [0; 32];
            bytes[..event.len()].copy_from_slice(&event);
            self.replies.extend(bytes);
        }
        packet[0] = SELECTION_CLEAR_EVENT;
        self.replies.extend(packet);
    }

    fn route(&mut self, msg: &[u8]) {
        self.sequence += 1;
        match msg[0] {
            QUERY_EXTENSION_REQUEST | GET_INPUT_FOCUS_REQUEST => self.reply(0),
            INTERN_ATOM_REQUEST => {
                let name = &msg[8..8 + usize::from(u16::from_ne_bytes([msg[4], msg[5]]))];
                self.reply(match name {
                    b"CLIPBOARD" => CLIP,
                    b"TARGETS" => FORMATS,
                    b"text/uri-list" => URIS,
                    b"x-special/gnome-copied-files" => FILES,
                    b"application/x-kde-cutselection" => CUT,
                    _ => panic!("未知原子"),
                });
            }
            CREATE_WINDOW_REQUEST => self.window = word(msg, 4),
            SET_SELECTION_OWNER_REQUEST => {
                assert_eq!((word(msg, 4), word(msg, 8)), (self.window, CLIP))
            }
            GET_SELECTION_OWNER_REQUEST => {
                self.reply(if self.refuse { NONE } else { self.window });
                if !self.refuse {
                    self.events();
                }
            }
            CHANGE_PROPERTY_REQUEST => {
                assert_eq!(word(msg, 4), 42);
                let len = usize::try_from(word(msg, 20)).unwrap() * usize::from(msg[16]) / 8;
                self.writes.push((
                    word(msg, 8),
                    word(msg, 12),
                    msg[16],
                    msg[24..24 + len].to_vec(),
                ));
            }
            SEND_EVENT_REQUEST => {
                let (event, _) = SelectionNotifyEvent::try_parse(&msg[12..]).unwrap();
                assert_eq!(
                    (word(msg, 4), event.requestor, event.selection, event.time),
                    (42, 42, CLIP, 55)
                );
                self.notifications.push((event.target, event.property));
            }
            opcode => panic!("意外请求 {opcode}"),
        }
    }
}

#[derive(Default)]
struct Memory(RefCell<Display>);

impl Stream for Memory {
    fn poll(&self, mode: PollMode) -> io::Result<()> {
        assert!(mode.writable() || !self.0.borrow().replies.is_empty());
        Ok(())
    }

    fn write(&self, buf: &[u8], _: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        let mut s = self.0.borrow_mut();
        if s.disconnect && buf.first() == Some(&SEND_EVENT_REQUEST) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        s.pending.extend_from_slice(buf);
        while s.pending.len() >= 4 {
            let n = usize::from(u16::from_ne_bytes([s.pending[2], s.pending[3]])) * 4;
            assert!(n >= 4);
            if n > s.pending.len() {
                break;
            }
            let request = s.pending.drain(..n).collect::<Vec<_>>();
            s.route(&request);
        }
        Ok(buf.len())
    }

    fn read(&self, buf: &mut [u8], _: &mut Vec<RawFdContainer>) -> io::Result<usize> {
        let mut s = self.0.borrow_mut();
        if s.replies.is_empty() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = buf.len().min(s.replies.len());
        for (dest, src) in buf.iter_mut().zip(s.replies.drain(..n)) {
            *dest = src;
        }
        Ok(n)
    }
}

fn display() -> RustConnection<Memory> {
    RustConnection::for_connected_stream(
        Memory::default(),
        Setup {
            roots: vec![Screen {
                root: 1,
                ..Screen::default()
            }],
            resource_id_base: 1 << 20,
            resource_id_mask: 0xffff,
            maximum_request_length: u16::MAX,
            ..Setup::default()
        },
    )
    .unwrap()
}

#[test]
fn only_paste_requests_read_files_and_each_request_gets_one_reply() {
    let conn = display();
    let owner = AtomicU32::new(NONE);
    let (tx, rx) = mpsc::sync_channel(1);
    let reads = std::cell::Cell::new(0);
    let fetch = || {
        assert_eq!(
            owner.load(Ordering::Acquire),
            conn.stream().0.borrow().window
        );
        reads.set(reads.get() + 1);
        if reads.get() == 3 {
            return Err("取消".to_owned());
        }
        Ok(vec!["/a b".into(), "/c".into()])
    };
    serve(&conn, 0, &owner, &fetch, &tx).unwrap();
    assert_eq!(
        rx.try_recv().unwrap(),
        Ok(u64::MAX - u64::from(conn.stream().0.borrow().window))
    );
    assert_eq!(reads.get(), 3);
    assert_eq!(owner.load(Ordering::Acquire), NONE);
    let s = conn.stream().0.borrow();
    assert_eq!(
        s.notifications,
        [
            (FORMATS, FORMATS),
            (CUT, 77),
            (URIS, 78),
            (FILES, 79),
            (999, NONE),
            (URIS, NONE)
        ]
    );
    assert_eq!(
        s.writes,
        [
            (
                FORMATS,
                AtomEnum::ATOM.into(),
                32,
                [FORMATS, URIS, FILES, CUT]
                    .into_iter()
                    .flat_map(u32::to_ne_bytes)
                    .collect()
            ),
            (77, CUT, 8, b"0".to_vec()),
            (78, URIS, 8, b"file:///a%20b\r\nfile:///c\r\n".to_vec()),
            (79, FILES, 8, b"copy\nfile:///a%20b\nfile:///c".to_vec()),
        ]
    );
}

#[test]
fn registration_errors_reach_the_caller_without_releasing_a_new_owner() {
    let local = AtomicU32::new(7);
    drop(Owner(&local, 6));
    assert_eq!(local.load(Ordering::Acquire), 7);
    for (screen, reason) in [(1, "X11 屏幕不可用"), (0, "无法取得剪贴板")] {
        let result = publish_with(move |ready| {
            let conn = display();
            conn.stream().0.borrow_mut().refuse = true;
            serve(
                &conn,
                screen,
                &AtomicU32::new(0),
                &|| panic!("未取得所有权前不应读取文件"),
                ready,
            )
        });
        assert_eq!(result, Err(reason.to_owned()));
    }
    assert_eq!(
        publish_with(|ready| {
            ready.send(Ok(9))?;
            Ok(())
        }),
        Ok(9)
    );
    assert_eq!(owner(), NONE);
}

#[test]
fn separators_in_names_cannot_inject_more_files() {
    assert_eq!(
        uri(Path::new("/tmp/文 #%\nx")),
        "file:///tmp/%E6%96%87%20%23%25%0Ax"
    );
}

#[test]
fn oversized_file_lists_fail_cleanly_without_suppressing_notifications() {
    let conn = display();
    let (tx, rx) = mpsc::sync_channel(1);
    let owner = AtomicU32::new(NONE);
    // 即使原始路径都不长，URI 转义后的总大小也可能超过 X11 普通请求的上限。
    let fetch = || {
        Ok((0..1000)
            .map(|i| PathBuf::from(format!("/{}{i}", " ".repeat(100))))
            .collect())
    };
    serve(&conn, 0, &owner, &fetch, &tx).unwrap();
    assert_eq!(
        rx.try_recv(),
        Ok(Ok(u64::MAX - u64::from(conn.stream().0.borrow().window)))
    );
    let state = conn.stream().0.borrow();
    assert_eq!(state.writes.len(), 2);
    assert_eq!(
        state.notifications,
        [
            (FORMATS, FORMATS),
            (CUT, 77),
            (URIS, NONE),
            (FILES, NONE),
            (999, NONE),
            (URIS, NONE)
        ]
    );
}

#[test]
fn broken_notification_releases_the_owner_and_a_missing_ready_is_an_error() {
    let conn = display();
    conn.stream().0.borrow_mut().disconnect = true;
    let owner = AtomicU32::new(NONE);
    let (tx, rx) = mpsc::sync_channel(1);
    let fetch = || panic!("格式查询不应读取内容");
    assert!(serve(&conn, 0, &owner, &fetch, &tx).is_err());
    assert_eq!(
        rx.try_recv(),
        Ok(Ok(u64::MAX - u64::from(conn.stream().0.borrow().window)))
    );
    assert_eq!(owner.load(Ordering::Acquire), NONE);
    assert!(publish_with(|_| Ok(())).is_err());
}
