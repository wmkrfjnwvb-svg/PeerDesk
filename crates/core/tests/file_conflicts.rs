//! 文件传输的冲突、拒绝、取消、名字检查，以及和老版本的线上兼容。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use peerdesk_core::file::{
    check_name_for, check_path, check_path_safe, explain, fit_reason, keep_both_name, Choice,
    ConflictMode, Decision, FileMeta, FileMsg, FileReceiver, FileSender, FileStat, MemStore,
    NameProblem, Outcome, ReceiverOptions, RefuseReason, Store, MAX_REASON_LEN,
    MAX_REASON_LEN_LONG,
};
use peerdesk_core::proto::{Caps, PeerOs};
use peerdesk_core::Error;

fn meta(path: &str, data: &[u8]) -> FileMeta {
    FileMeta {
        path: path.into(),
        size: data.len() as u64,
        mtime: 1_700_000_000,
    }
}

fn opts(mode: ConflictMode, new_peer: bool) -> ReceiverOptions {
    ReceiverOptions {
        mode,
        new_peer,
        os: PeerOs::Linux,
    }
}

/// 一对端点：发送方的文件、接收方的磁盘。
struct Pair {
    sender: FileSender,
    src: MemStore,
    receiver: FileReceiver,
    dst: MemStore,
}

fn pair(files: &[(&str, &[u8])], mode: ConflictMode, new_peer: bool) -> Pair {
    let mut src = MemStore::default();
    for (path, data) in files {
        src.sources.insert((*path).into(), data.to_vec());
    }
    let metas = files.iter().map(|(p, d)| meta(p, d)).collect();
    Pair {
        sender: FileSender::with_peer(metas, new_peer).unwrap(),
        src,
        receiver: FileReceiver::with_options(opts(mode, new_peer)),
        dst: MemStore::default(),
    }
}

impl Pair {
    /// 发出 Offer、收到答复；返回接收方发回的消息已经交给发送方之后是否停在“等用户选”。
    fn offer(&mut self) {
        let offer = self.sender.offer().unwrap();
        for reply in self.receiver.on_msg(offer, &mut self.dst).unwrap() {
            self.sender.on_msg(&reply, &mut self.src).unwrap();
        }
    }

    /// 发送方把选择交给接收方，接收方的最终答复交回发送方。
    fn sender_resolves(&mut self, choices: Vec<Choice>) {
        let resolve = self.sender.resolve(choices).unwrap();
        for reply in self.receiver.on_msg(resolve, &mut self.dst).unwrap() {
            self.sender.on_msg(&reply, &mut self.src).unwrap();
        }
    }

    fn run(&mut self) {
        while let Some(msg) = self.sender.poll(&mut self.src).unwrap() {
            for reply in self.receiver.on_msg(msg, &mut self.dst).unwrap() {
                self.sender.on_msg(&reply, &mut self.src).unwrap();
            }
        }
    }
}

fn existing(dst: &mut MemStore, path: &str, data: &[u8], mtime: u64) {
    dst.finished.insert(path.into(), (data.to_vec(), mtime));
}

#[test]
fn old_messages_keep_their_exact_bytes() {
    // 老版本互通：这些字节是改动前的编码，一个都不能变。
    let hash = [7u8; 32];
    let cases: Vec<(FileMsg, Vec<u8>)> = vec![
        (
            FileMsg::Offer {
                files: vec![FileMeta {
                    path: "a".into(),
                    size: 3,
                    mtime: 5,
                }],
            },
            [
                &[1u8, 0, 1, 0, 1, b'a'][..],
                &3u64.to_be_bytes(),
                &5u64.to_be_bytes(),
            ]
            .concat(),
        ),
        (
            FileMsg::Answer {
                decisions: vec![
                    Decision::Skip,
                    Decision::Accept {
                        offset: 9,
                        prefix_hash: hash,
                    },
                ],
            },
            [&[2u8, 0, 2, 0, 1][..], &9u64.to_be_bytes(), &hash].concat(),
        ),
        (
            FileMsg::Start {
                index: 2,
                offset: 4,
            },
            [&[3u8, 0, 0, 0, 2][..], &4u64.to_be_bytes()].concat(),
        ),
        (
            FileMsg::Data {
                index: 1,
                data: vec![9, 8],
            },
            vec![4, 0, 0, 0, 1, 9, 8],
        ),
        (
            FileMsg::End { index: 1, hash },
            [&[5u8, 0, 0, 0, 1][..], &hash].concat(),
        ),
        (
            FileMsg::Result { index: 3, ok: true },
            vec![6, 0, 0, 0, 3, 1],
        ),
        (
            FileMsg::Abort {
                reason: "满".into(),
            },
            vec![7, 3, 0xe6, 0xbb, 0xa1],
        ),
    ];
    for (msg, bytes) in cases {
        assert_eq!(msg.encode().unwrap(), bytes, "{}", msg.name());
        assert_eq!(FileMsg::decode(&bytes).unwrap(), msg, "{}", msg.name());
    }
    // 200 字节的原因仍用老格式（老版本能解）
    let max = FileMsg::Abort {
        reason: "x".repeat(MAX_REASON_LEN),
    };
    assert_eq!(max.encode().unwrap().first(), Some(&7));
}

#[test]
fn new_messages_roundtrip_and_unknown_codes_are_safe() {
    let msgs = [
        FileMsg::Answer {
            decisions: vec![
                Decision::Exists {
                    size: 10,
                    mtime: 20,
                },
                Decision::Refuse {
                    reason: RefuseReason::Symlink,
                },
            ],
        },
        FileMsg::Resolve {
            choices: vec![Choice::Replace, Choice::Skip, Choice::KeepBoth],
        },
        FileMsg::Cancel,
        FileMsg::Renamed {
            index: 4,
            path: "d/a (2).txt".into(),
        },
        FileMsg::Abort {
            reason: "原".repeat(300),
        },
    ];
    for msg in msgs {
        assert_eq!(FileMsg::decode(&msg.encode().unwrap()).unwrap(), msg);
    }
    assert_eq!(FileMsg::Cancel.encode().unwrap(), vec![9]);
    assert_eq!(
        FileMsg::Resolve {
            choices: vec![Choice::Replace, Choice::Skip, Choice::KeepBoth]
        }
        .encode()
        .unwrap(),
        vec![8, 0, 3, 0, 1, 2]
    );
    // 不认识的拒绝原因按 Other 处理（向前兼容）；不认识的选择是错误
    assert_eq!(
        FileMsg::decode(&[2, 0, 1, 3, 200]).unwrap(),
        FileMsg::Answer {
            decisions: vec![Decision::Refuse {
                reason: RefuseReason::Other
            }]
        }
    );
    assert!(matches!(
        FileMsg::decode(&[8, 0, 1, 9]),
        Err(Error::Inconsistent(_))
    ));
    for reason in [
        RefuseReason::BadName,
        RefuseReason::InTheWay,
        RefuseReason::Symlink,
        RefuseReason::NoPermission,
        RefuseReason::Other,
    ] {
        assert_eq!(RefuseReason::from_code(reason.code()), reason);
        assert!(!reason.describe("a/b.txt", PeerOs::Windows).is_empty());
    }
    // 老版本的 Abort 解码上限还是 200
    let mut over = vec![7, 201];
    over.extend(vec![b'x'; 201]);
    assert!(FileMsg::decode(&over).is_err());
}

#[test]
fn capability_bit_is_distinct() {
    let all = Caps::ALL;
    assert!(all.has(Caps::FILE_CONFLICT));
    for other in [
        Caps::H264,
        Caps::INPUT_STAMP,
        Caps::CLIPBOARD,
        Caps::FILE_BROWSE,
        Caps::PROBE_ID,
    ] {
        assert_eq!(Caps::FILE_CONFLICT.0 & other.0, 0);
    }
    // 第 24–26 位是系统位，不能和它重叠
    assert_eq!(
        Caps::FILE_CONFLICT.with_os(PeerOs::Linux).os(),
        PeerOs::Linux
    );
    assert!(Caps::FILE_CONFLICT
        .with_os(PeerOs::Mac)
        .has(Caps::FILE_CONFLICT));
}

#[test]
fn reasons_are_cut_on_char_boundaries() {
    assert_eq!(fit_reason("短", 200), "短");
    let long = "磁盘已满，".repeat(300);
    for limit in [MAX_REASON_LEN, MAX_REASON_LEN_LONG, 7, 4, 3, 2, 0] {
        let cut = fit_reason(&long, limit);
        assert!(cut.len() <= limit.max(3), "{limit}: {}", cut.len());
        assert!(cut.ends_with('…') || limit < 3);
    }
    // 编码也不会因为太长而失败
    let msg = FileMsg::Abort { reason: long };
    let FileMsg::Abort { reason } = FileMsg::decode(&msg.encode().unwrap()).unwrap() else {
        panic!()
    };
    assert!(reason.len() <= MAX_REASON_LEN_LONG && reason.ends_with('…'));
    // 能放下的原样保留（一千字节以内的中文）
    let fits = "字".repeat(300);
    let msg = FileMsg::Abort {
        reason: fits.clone(),
    };
    assert_eq!(
        FileMsg::decode(&msg.encode().unwrap()).unwrap(),
        FileMsg::Abort { reason: fits }
    );
}

#[test]
fn names_are_checked_per_target_system() {
    // 所有系统都不行
    for bad in ["", "/a", "../a", "a/./b", "a//b", "a\\b", "a\nb", "a/"] {
        assert!(check_path_safe(bad).is_err(), "{bad:?}");
    }
    // 冒号：Windows 不行，macOS、Linux 可以
    assert_eq!(
        check_name_for(PeerOs::Windows, "a:b.txt"),
        Err(NameProblem::Char(':'))
    );
    assert_eq!(check_name_for(PeerOs::Linux, "a:b.txt"), Ok(()));
    assert_eq!(check_name_for(PeerOs::Mac, "a:b.txt"), Ok(()));
    // Windows 另外不许的字符
    for (c, label) in [
        ('<', "小于号"),
        ('>', "大于号"),
        ('"', "双引号"),
        ('|', "竖线"),
        ('?', "问号"),
        ('*', "星号"),
    ] {
        let name = format!("x{c}y");
        let problem = check_name_for(PeerOs::Windows, &name).unwrap_err();
        let explanation = problem.describe(&name, PeerOs::Windows);
        assert!(
            explanation.contains(label)
                && explanation.contains(&name)
                && explanation.contains("改名"),
            "{explanation}"
        );
        assert_eq!(
            check_name_for(PeerOs::Windows, &name),
            Err(NameProblem::Char(c))
        );
        assert_eq!(check_name_for(PeerOs::Linux, &name), Ok(()));
        assert_eq!(check_name_for(PeerOs::Mac, &name), Ok(()));
        // 老规则（安全加冒号）不查这些，新旧版本都能传
        assert_eq!(check_path(&name), Ok(()));
    }
    assert_eq!(
        check_name_for(PeerOs::Windows, "d/end."),
        Err(NameProblem::Trailing('.'))
    );
    assert_eq!(
        check_name_for(PeerOs::Windows, "end "),
        Err(NameProblem::Trailing(' '))
    );
    assert_eq!(check_name_for(PeerOs::Linux, "end."), Ok(()));
    assert!(matches!(
        check_name_for(PeerOs::Windows, "sub/con.txt"),
        Err(NameProblem::Reserved(_))
    ));
    assert!(matches!(
        check_name_for(PeerOs::Windows, "LPT3"),
        Err(NameProblem::Reserved(_))
    ));
    assert_eq!(check_name_for(PeerOs::Linux, "con.txt"), Ok(()));
    assert_eq!(check_name_for(PeerOs::Windows, "COM0"), Ok(()));
    // 单段太长：Windows 按 255 个 UTF-16 单元，macOS 和 Linux 按 255 字节
    let long = "文".repeat(100); // 100 个字符、300 字节
    assert_eq!(check_name_for(PeerOs::Windows, &long), Ok(()));
    assert_eq!(
        check_name_for(PeerOs::Linux, &long),
        Err(NameProblem::TooLong)
    );
    assert_eq!(
        check_name_for(PeerOs::Mac, &long),
        Err(NameProblem::TooLong)
    );
    assert_eq!(
        check_name_for(PeerOs::Windows, &"a".repeat(256)),
        Err(NameProblem::TooLong)
    );
    // 系统不明按最严的查
    assert!(check_name_for(PeerOs::Unknown, "a:b").is_err());
    // 老规则：冒号被拒绝（和以前一样）
    assert!(check_path("a:b").is_err());
    assert!(check_path("end.").is_err());
    assert!(check_path("nul").is_err());
    // 说明里有原因和办法
    let text = NameProblem::Char(':').describe("a:b.txt", PeerOs::Windows);
    assert_eq!(
        text,
        "目标是 Windows，文件名不能有冒号：a:b.txt。改名后再传。"
    );
    for problem in [
        NameProblem::Char('?'),
        NameProblem::Char('\u{7f}'),
        NameProblem::Trailing(' '),
        NameProblem::Trailing('.'),
        NameProblem::Reserved("CON".into()),
        NameProblem::TooLong,
    ] {
        for os in [PeerOs::Windows, PeerOs::Mac, PeerOs::Linux, PeerOs::Unknown] {
            assert!(problem.describe("x", os).contains("后再传"), "{problem:?}");
        }
    }
    assert!(RefuseReason::BadName
        .describe("a:b.txt", PeerOs::Windows)
        .contains("冒号"));
    assert!(RefuseReason::BadName
        .describe("fine.txt", PeerOs::Linux)
        .contains("改名后再传"));
}

#[test]
fn keep_both_names_follow_windows_and_macos() {
    assert_eq!(keep_both_name("a.txt", 2), "a (2).txt");
    assert_eq!(keep_both_name("d/e/a.txt", 3), "d/e/a (3).txt");
    assert_eq!(keep_both_name("noext", 2), "noext (2)");
    assert_eq!(keep_both_name(".bashrc", 2), ".bashrc (2)");
    assert_eq!(keep_both_name("a.tar.gz", 2), "a.tar (2).gz");
    assert_eq!(keep_both_name("目录.x/文件.doc", 2), "目录.x/文件 (2).doc");
    assert_eq!(keep_both_name("a.", 2), "a (2).");
}

#[test]
fn each_choice_when_the_receiver_asks_the_sender() {
    let new: &[u8] = b"new content";
    for (choice, expect_outcome) in [
        (Choice::Replace, Outcome::Done),
        (Choice::Skip, Outcome::Skipped),
        (Choice::KeepBoth, Outcome::Done),
    ] {
        let mut p = pair(
            &[("a.txt", new), ("b.txt", b"b")],
            ConflictMode::AskPeer,
            true,
        );
        existing(&mut p.dst, "a.txt", b"old", 5);
        p.offer();
        // 停在“等用户选”，并且列出两边的大小和时间
        let conflicts = p.sender.conflicts().unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].index, 0);
        assert_eq!(conflicts[0].path, "a.txt");
        assert_eq!(
            conflicts[0].sender,
            FileStat {
                size: 11,
                mtime: 1_700_000_000
            }
        );
        assert_eq!(conflicts[0].receiver, FileStat { size: 3, mtime: 5 });
        assert_eq!(p.sender.poll(&mut p.src).unwrap(), None, "没选之前不发数据");
        p.sender_resolves(vec![choice]);
        assert!(p.sender.conflicts().is_none());
        p.run();
        assert_eq!(p.sender.outcomes()[0], Some(expect_outcome), "{choice:?}");
        assert_eq!(p.sender.outcomes()[1], Some(Outcome::Done));
        assert_eq!(p.receiver.outcomes(), p.sender.outcomes());
        match choice {
            Choice::Replace => {
                assert_eq!(p.dst.finished["a.txt"].0, new);
                assert_eq!(p.sender.saved_as()[0], None);
            }
            Choice::Skip => {
                assert_eq!(p.dst.finished["a.txt"].0, b"old");
                assert_eq!(p.dst.finished.len(), 2);
            }
            Choice::KeepBoth => {
                assert_eq!(p.dst.finished["a.txt"].0, b"old", "原文件不动");
                assert_eq!(p.dst.finished["a (2).txt"].0, new);
                assert_eq!(p.sender.saved_as()[0].as_deref(), Some("a (2).txt"));
                assert_eq!(p.receiver.targets()[0], "a (2).txt");
            }
        }
        assert!(p.sender.is_finished() && p.receiver.is_finished());
    }
}

#[test]
fn keep_both_never_collides() {
    // a.txt 和 a (2).txt 都已经有；这次传输自己还要传一个 a (3).txt；
    // a (4).txt 有一个没传完的 .part
    let mut p = pair(
        &[
            ("a.txt", b"one"),
            ("a (3).txt", b"three"),
            ("d/b.txt", b"b"),
        ],
        ConflictMode::AskPeer,
        true,
    );
    existing(&mut p.dst, "a.txt", b"old", 1);
    existing(&mut p.dst, "a (2).txt", b"old2", 1);
    existing(&mut p.dst, "d/b.txt", b"oldb", 1);
    p.dst.partials.insert("a (4).txt".into(), b"half".to_vec());
    p.offer();
    assert_eq!(p.sender.conflicts().unwrap().len(), 2);
    p.sender_resolves(vec![Choice::KeepBoth, Choice::KeepBoth]);
    p.run();
    assert_eq!(p.dst.finished["a.txt"].0, b"old");
    assert_eq!(p.dst.finished["a (2).txt"].0, b"old2");
    assert_eq!(p.dst.finished["a (3).txt"].0, b"three");
    assert_eq!(
        p.dst.finished["a (5).txt"].0, b"one",
        "(2) 有文件、(3) 是本次的、(4) 有 .part"
    );
    assert_eq!(p.dst.partials["a (4).txt"], b"half", ".part 不动");
    assert_eq!(p.dst.finished["d/b.txt"].0, b"oldb");
    assert_eq!(
        p.dst.finished["d/b (2).txt"].0, b"b",
        "只改文件名，目录不变"
    );
    assert_eq!(p.sender.saved_as()[0].as_deref(), Some("a (5).txt"));
    assert_eq!(p.sender.saved_as()[1], None);
    assert_eq!(p.sender.saved_as()[2].as_deref(), Some("d/b (2).txt"));

    // 同一次传输里两个同名文件各自冲突，也不会撞到一起
    let mut p = pair(
        &[("x.txt", b"1"), ("x (2).txt", b"2")],
        ConflictMode::AskPeer,
        true,
    );
    existing(&mut p.dst, "x.txt", b"o", 1);
    existing(&mut p.dst, "x (2).txt", b"o", 1);
    p.offer();
    p.sender_resolves(vec![Choice::KeepBoth, Choice::KeepBoth]);
    p.run();
    let mut names: Vec<_> = p.dst.finished.keys().cloned().collect();
    names.sort();
    assert_eq!(names, ["x (2) (2).txt", "x (2).txt", "x (3).txt", "x.txt"]);
    assert_eq!(p.dst.finished["x (3).txt"].0, b"1", "(2) 已有文件，不能用");
    assert_eq!(p.dst.finished["x (2) (2).txt"].0, b"2");
}

#[test]
fn resuming_does_not_silently_overwrite_either() {
    // 目标已有文件，同时有一个能续传的 .part：仍然要问，选“替换”才续传
    let data: Vec<u8> = (0..200u8).collect();
    let mut p = pair(&[("a.bin", &data)], ConflictMode::AskPeer, true);
    existing(&mut p.dst, "a.bin", b"old", 1);
    p.dst.partials.insert("a.bin".into(), data[..120].to_vec());
    p.offer();
    assert_eq!(p.sender.conflicts().unwrap().len(), 1);
    p.sender_resolves(vec![Choice::Replace]);
    p.run();
    assert_eq!(p.dst.finished["a.bin"].0, data);
    assert_eq!(p.sender.bytes_sent(), 80, "只补尾部");
}

#[test]
fn local_mode_asks_the_app_before_answering() {
    for choice in [Choice::Replace, Choice::Skip, Choice::KeepBoth] {
        let mut p = pair(&[("a.txt", b"new")], ConflictMode::Local, true);
        existing(&mut p.dst, "a.txt", b"older", 9);
        let offer = p.sender.offer().unwrap();
        let replies = p.receiver.on_msg(offer, &mut p.dst).unwrap();
        assert!(replies.is_empty(), "本地模式先不答复");
        let conflicts = p.receiver.conflicts().unwrap().to_vec();
        assert_eq!(conflicts[0].receiver, FileStat { size: 5, mtime: 9 });
        assert_eq!(conflicts[0].sender.size, 3);
        // 选之前发数据是错的
        assert!(p
            .receiver
            .on_msg(
                FileMsg::Start {
                    index: 0,
                    offset: 0
                },
                &mut p.dst
            )
            .is_err());
        // 选择数量不对不行
        assert!(p.receiver.resolve(&[], &mut p.dst).is_err());
        for reply in p.receiver.resolve(&[choice], &mut p.dst).unwrap() {
            p.sender.on_msg(&reply, &mut p.src).unwrap();
        }
        assert!(p.receiver.conflicts().is_none());
        p.run();
        match choice {
            Choice::Replace => assert_eq!(p.dst.finished["a.txt"].0, b"new"),
            Choice::Skip => {
                assert_eq!(p.dst.finished["a.txt"].0, b"older");
                assert_eq!(p.sender.outcomes(), &[Some(Outcome::Skipped)]);
            }
            Choice::KeepBoth => {
                assert_eq!(p.dst.finished["a.txt"].0, b"older");
                assert_eq!(p.dst.finished["a (2).txt"].0, b"new");
                assert_eq!(p.receiver.targets(), ["a (2).txt"]);
            }
        }
        assert!(p.receiver.is_finished());
        // 再选一次不行
        assert!(p.receiver.resolve(&[choice], &mut p.dst).is_err());
    }
}

#[test]
fn old_peer_never_gets_an_overwrite() {
    // 老发送方 → 新接收方：线上没有 Exists，接收方自己保留两个
    for mode in [ConflictMode::AskPeer, ConflictMode::Local] {
        let mut p = pair(&[("a.txt", b"new")], mode, false);
        existing(&mut p.dst, "a.txt", b"old", 1);
        let offer = p.sender.offer().unwrap();
        let replies = p.receiver.on_msg(offer, &mut p.dst).unwrap();
        if mode == ConflictMode::Local {
            // 本地模式：用户在本机，仍然问；对方是老版本，答复里只有 Accept
            assert!(replies.is_empty());
            let choices = vec![Choice::KeepBoth];
            for reply in p.receiver.resolve(&choices, &mut p.dst).unwrap() {
                assert!(
                    !matches!(reply, FileMsg::Renamed { .. }),
                    "老版本不认识 Renamed"
                );
                p.sender.on_msg(&reply, &mut p.src).unwrap();
            }
        } else {
            assert_eq!(replies.len(), 1, "只有 Answer，没有 Renamed");
            for reply in &replies {
                let FileMsg::Answer { decisions } = reply else {
                    panic!()
                };
                assert!(decisions
                    .iter()
                    .all(|d| matches!(d, Decision::Accept { .. } | Decision::Skip)));
                p.sender.on_msg(reply, &mut p.src).unwrap();
            }
        }
        assert!(p.sender.conflicts().is_none());
        p.run();
        assert_eq!(p.dst.finished["a.txt"].0, b"old");
        assert_eq!(p.dst.finished["a (2).txt"].0, b"new");
        assert_eq!(p.sender.outcomes(), &[Some(Outcome::Done)]);
    }
    // 新发送方不接受老接收方的 Exists（老版本发不出来，发来就是错的）
    let mut p = pair(&[("a", b"x")], ConflictMode::AskPeer, false);
    p.sender.offer().unwrap();
    let bad = FileMsg::Answer {
        decisions: vec![Decision::Exists { size: 1, mtime: 1 }],
    };
    assert!(p.sender.on_msg(&bad, &mut p.src).is_err());
}

#[test]
fn refusals_are_per_file() {
    let mut p = pair(
        &[
            ("ok.txt", b"1"),
            ("a:b.txt", b"2"),
            ("blocked/x", b"3"),
            ("dir", b"4"),
        ],
        ConflictMode::AskPeer,
        true,
    );
    p.receiver = FileReceiver::with_options(ReceiverOptions {
        mode: ConflictMode::AskPeer,
        new_peer: true,
        os: PeerOs::Windows,
    });
    p.dst
        .blocked
        .insert("blocked/x".into(), RefuseReason::Symlink);
    p.dst.blocked.insert("dir".into(), RefuseReason::InTheWay);
    p.offer();
    p.run();
    assert_eq!(
        p.sender.outcomes(),
        &[
            Some(Outcome::Done),
            Some(Outcome::Refused(RefuseReason::BadName)),
            Some(Outcome::Refused(RefuseReason::Symlink)),
            Some(Outcome::Refused(RefuseReason::InTheWay)),
        ]
    );
    assert_eq!(p.receiver.outcomes(), p.sender.outcomes());
    assert_eq!(p.dst.finished.len(), 1);

    // 同一批文件，接收方是 Linux：冒号的名字可以收
    let mut p = pair(&[("a:b.txt", b"2")], ConflictMode::AskPeer, true);
    p.offer();
    p.run();
    assert_eq!(p.sender.outcomes(), &[Some(Outcome::Done)]);
    assert_eq!(p.dst.finished["a:b.txt"].0, b"2");

    // 老发送方 → 新接收方：拒绝只能说“跳过”，但接收方自己的结果记着原因
    let mut p = pair(&[("a.txt", b"1")], ConflictMode::AskPeer, false);
    p.dst
        .blocked
        .insert("a.txt".into(), RefuseReason::NoPermission);
    p.offer();
    assert_eq!(p.sender.outcomes(), &[Some(Outcome::Skipped)]);
    assert_eq!(
        p.receiver.outcomes(),
        &[Some(Outcome::Refused(RefuseReason::NoPermission))]
    );

    // 新发送方：整个传输都被拒绝时也正常结束
    let mut p = pair(&[("x", b"1")], ConflictMode::AskPeer, true);
    p.dst.blocked.insert("x".into(), RefuseReason::Other);
    p.offer();
    assert!(p.sender.is_finished() && p.receiver.is_finished());
    assert_eq!(p.sender.poll(&mut p.src).unwrap(), None);

    // 不安全的路径仍然让整个传输中止（对方有问题）
    let mut r = FileReceiver::with_options(opts(ConflictMode::AskPeer, true));
    let offer = FileMsg::Offer {
        files: vec![meta("../x", b"")],
    };
    assert!(r.on_msg(offer, &mut MemStore::default()).is_err());
    // 新版本的发送方允许发 Windows 放不下的名字，由对方判断
    assert!(FileSender::with_peer(vec![meta("a:b", b"")], true).is_ok());
    assert!(FileSender::with_peer(vec![meta("a:b", b"")], false).is_err());
    assert!(FileSender::with_peer(vec![meta("../b", b"")], true).is_err());
}

#[test]
fn cancel_discards_only_the_file_in_progress() {
    let big: Vec<u8> = (0..=255u8).cycle().take(200_000).collect();
    let mut p = pair(
        &[("1.bin", b"small"), ("2.bin", &big), ("3.bin", b"never")],
        ConflictMode::AskPeer,
        true,
    );
    p.offer();
    // 传完第一个，第二个传到一半
    let mut sent_chunks = 0;
    while let Some(msg) = p.sender.poll(&mut p.src).unwrap() {
        if matches!(msg, FileMsg::Data { index: 1, .. }) {
            sent_chunks += 1;
        }
        for reply in p.receiver.on_msg(msg, &mut p.dst).unwrap() {
            p.sender.on_msg(&reply, &mut p.src).unwrap();
        }
        if sent_chunks == 2 {
            break;
        }
    }
    assert!(p.dst.partials.contains_key("2.bin"));

    // 发送方取消
    let cancel = p.sender.cancel();
    assert_eq!(cancel, FileMsg::Cancel);
    assert!(p.sender.is_cancelled());
    assert_eq!(p.sender.poll(&mut p.src).unwrap(), None);
    assert!(p.receiver.on_msg(cancel, &mut p.dst).unwrap().is_empty());
    assert!(p.receiver.is_cancelled());
    assert!(p.dst.partials.is_empty(), "正在写的 .part 删掉");
    assert_eq!(p.dst.finished["1.bin"].0, b"small", "传完的留着");
    assert_eq!(p.receiver.outcomes()[0], Some(Outcome::Done));
    assert_eq!(p.receiver.outcomes()[1], None);
    // 取消之后收到别的消息是错的
    assert!(p
        .receiver
        .on_msg(FileMsg::Result { index: 0, ok: true }, &mut p.dst)
        .is_err());

    // 接收方取消
    let mut p = pair(&[("2.bin", &big)], ConflictMode::AskPeer, true);
    p.offer();
    for _ in 0..3 {
        let msg = p.sender.poll(&mut p.src).unwrap().unwrap();
        p.receiver.on_msg(msg, &mut p.dst).unwrap();
    }
    assert!(!p.dst.partials.is_empty());
    let cancel = p.receiver.cancel(&mut p.dst).unwrap();
    assert!(p.dst.partials.is_empty());
    p.sender.on_msg(&cancel, &mut p.src).unwrap();
    assert!(p.sender.is_cancelled());
    assert!(!p.sender.is_aborted());
    assert_eq!(p.sender.poll(&mut p.src).unwrap(), None);

    // 等用户选择的时候也能取消
    let mut p = pair(&[("a", b"x")], ConflictMode::AskPeer, true);
    existing(&mut p.dst, "a", b"o", 1);
    p.offer();
    let cancel = p.sender.cancel();
    p.receiver.on_msg(cancel, &mut p.dst).unwrap();
    assert!(p.receiver.is_cancelled());
    assert_eq!(p.dst.finished["a"].0, b"o");

    // 出错中止：保留 .part 以便续传
    let mut p = pair(&[("2.bin", &big)], ConflictMode::AskPeer, true);
    p.offer();
    for _ in 0..3 {
        let msg = p.sender.poll(&mut p.src).unwrap().unwrap();
        p.receiver.on_msg(msg, &mut p.dst).unwrap();
    }
    p.receiver
        .on_msg(
            FileMsg::Abort {
                reason: "对方断网".into(),
            },
            &mut p.dst,
        )
        .unwrap();
    assert_eq!(p.receiver.aborted(), Some("对方断网"));
    assert!(!p.dst.partials.is_empty());
}

#[test]
fn state_machines_reject_misuse_of_the_new_messages() {
    // 发送方
    let mut p = pair(&[("a", b"x")], ConflictMode::AskPeer, true);
    assert!(p.sender.resolve(vec![]).is_err(), "没有冲突");
    assert!(p.sender.conflicts().is_none());
    existing(&mut p.dst, "a", b"o", 1);
    p.offer();
    assert!(p.sender.resolve(vec![]).is_err(), "数量不对");
    assert!(p.sender.offer().is_err());
    assert!(
        p.sender
            .on_msg(&FileMsg::Result { index: 0, ok: true }, &mut p.src)
            .is_err(),
        "还没选"
    );
    assert!(
        p.sender
            .on_msg(
                &FileMsg::Renamed {
                    index: 0,
                    path: "a (2)".into()
                },
                &mut p.src
            )
            .is_err(),
        "没开始传就改名"
    );
    p.sender.resolve(vec![Choice::Skip]).unwrap();
    // 最终的答复里不能再有 Exists
    let again = FileMsg::Answer {
        decisions: vec![Decision::Exists { size: 1, mtime: 1 }],
    };
    assert!(p.sender.on_msg(&again, &mut p.src).is_err());
    let fin = FileMsg::Answer {
        decisions: vec![Decision::Skip],
    };
    p.sender.on_msg(&fin, &mut p.src).unwrap();
    assert!(p
        .sender
        .on_msg(
            &FileMsg::Renamed {
                index: 9,
                path: "x".into()
            },
            &mut p.src
        )
        .is_err());
    assert!(p
        .sender
        .on_msg(
            &FileMsg::Renamed {
                index: 0,
                path: "../x".into()
            },
            &mut p.src
        )
        .is_err());
    assert!(p
        .sender
        .on_msg(&FileMsg::Resolve { choices: vec![] }, &mut p.src)
        .is_err());
    p.sender
        .on_msg(
            &FileMsg::Abort {
                reason: "为什么".into(),
            },
            &mut p.src,
        )
        .unwrap();
    assert_eq!(p.sender.abort_reason(), Some("为什么"));

    // 接收方
    let mut dst = MemStore::default();
    let mut r = FileReceiver::with_options(opts(ConflictMode::AskPeer, true));
    assert!(r
        .on_msg(FileMsg::Resolve { choices: vec![] }, &mut dst)
        .is_err());
    assert!(r.resolve(&[], &mut dst).is_err(), "AskPeer 模式不用应用选");
    assert!(r.conflicts().is_none());
    let mut r = FileReceiver::with_options(opts(ConflictMode::Local, true));
    existing(&mut dst, "a", b"o", 1);
    r.on_msg(
        FileMsg::Offer {
            files: vec![meta("a", b"x")],
        },
        &mut dst,
    )
    .unwrap();
    assert!(
        r.on_msg(
            FileMsg::Resolve {
                choices: vec![Choice::Skip]
            },
            &mut dst
        )
        .is_err(),
        "本地模式不接受对方替用户选"
    );
    assert!(r
        .on_msg(
            FileMsg::Renamed {
                index: 0,
                path: "x".into()
            },
            &mut dst
        )
        .is_err());
    assert!(r.cancel(&mut dst).is_ok());
}

#[test]
fn exhausted_names_are_refused_not_overwritten() {
    let mut p = pair(&[("a", b"new")], ConflictMode::AskPeer, true);
    existing(&mut p.dst, "a", b"old", 1);
    for n in 2..=1001 {
        existing(&mut p.dst, &keep_both_name("a", n), b"x", 1);
    }
    p.offer();
    p.sender_resolves(vec![Choice::KeepBoth]);
    assert_eq!(
        p.sender.outcomes(),
        &[Some(Outcome::Refused(RefuseReason::Other))]
    );
    assert_eq!(p.dst.finished["a"].0, b"old");
}

#[test]
fn mem_store_refuses_unauthorised_overwrite() {
    let mut s = MemStore::default();
    s.write("f", 0, b"a").unwrap();
    s.finish("f", 1, false).unwrap();
    s.write("f", 0, b"b").unwrap();
    assert!(matches!(s.finish("f", 2, false), Err(Error::Storage(_))));
    s.finish("f", 2, true).unwrap();
    assert_eq!(s.finished["f"], (b"b".to_vec(), 2));
    s.write("g", 0, b"x").unwrap();
    s.discard_partial("g").unwrap();
    s.discard_partial("g").unwrap();
    assert!(s.partials.is_empty());
}

#[test]
fn every_failure_explains_cause_and_fix() {
    let all = [
        Error::UnsafePath("../x".into()),
        Error::Storage("没有权限".into()),
        Error::Inconsistent("源文件在传输过程中被修改"),
        Error::Inconsistent("别的"),
        Error::TooManyItems {
            len: 5000,
            max: 4096,
        },
        Error::Truncated { need: 4, have: 1 },
        Error::TrailingBytes(1),
        Error::BadMagic(1),
        Error::UnsupportedVersion(1),
        Error::LegacyRelayGrant,
        Error::UnknownChannel(1),
        Error::UnknownMessage(1),
        Error::UnknownSuite(1),
        Error::UnknownReason(1),
        Error::PayloadTooLarge { len: 2, max: 1 },
        Error::StringTooLong { len: 2, max: 1 },
        Error::BadUtf8,
        Error::InvalidFragment { index: 1, count: 1 },
        Error::InvalidArgument("x"),
        Error::KeyLength { need: 1, have: 2 },
        Error::SealFailed,
        Error::OpenFailed,
        Error::NoCommonSuite,
        Error::EmptyPolicy,
        Error::UnknownSuiteName("x".into()),
        Error::UnexpectedMessage {
            state: "a",
            msg: "b",
        },
        Error::Config("x".into()),
    ];
    for e in all {
        let text = explain(&e);
        assert!(
            text.contains("重")
                || text.contains("改")
                || text.contains("分成")
                || text.contains("升级")
                || text.contains("检查")
                || text.contains("等"),
            "{e:?} 没有办法：{text}"
        );
    }
    assert!(explain(&Error::UnsafePath("../x".into())).contains("../x"));
}

fn windows_or(os: PeerOs) -> ReceiverOptions {
    ReceiverOptions {
        mode: ConflictMode::AskPeer,
        new_peer: true,
        os,
    }
}

#[test]
fn case_only_collisions_are_renamed_where_the_file_system_ignores_case() {
    for (os, folds) in [
        (PeerOs::Windows, true),
        (PeerOs::Mac, true),
        (PeerOs::Linux, false),
    ] {
        let mut p = pair(
            &[
                ("A.txt", b"upper"),
                ("sub/B.txt", b"b"),
                ("a.txt", b"lower"),
                ("SUB/b.TXT", b"c"),
            ],
            ConflictMode::AskPeer,
            true,
        );
        p.receiver = FileReceiver::with_options(windows_or(os));
        p.offer();
        // 不问用户：没有冲突要选
        assert!(p.sender.conflicts().is_none(), "{os:?}");
        p.run();
        assert_eq!(p.sender.outcomes(), &[Some(Outcome::Done); 4], "{os:?}");
        assert_eq!(p.dst.finished["A.txt"].0, b"upper");
        assert_eq!(p.dst.finished["sub/B.txt"].0, b"b");
        if folds {
            assert_eq!(p.dst.finished["a (2).txt"].0, b"lower", "{os:?}");
            assert_eq!(p.dst.finished["SUB/b (2).TXT"].0, b"c", "{os:?}");
            assert_eq!(p.sender.saved_as()[2].as_deref(), Some("a (2).txt"));
            assert_eq!(
                p.receiver.folded(),
                &[
                    None,
                    None,
                    Some("A.txt".to_owned()),
                    Some("sub/B.txt".to_owned())
                ]
            );
        } else {
            assert_eq!(p.dst.finished["a.txt"].0, b"lower", "Linux 区分大小写");
            assert!(p.receiver.folded().iter().all(Option::is_none));
        }
    }
    // 改名后的名字也不能和别的文件只差大小写：A (2).txt 已经在这批里
    let mut p = pair(
        &[("a.txt", b"1"), ("A.txt", b"2"), ("A (2).TXT", b"3")],
        ConflictMode::AskPeer,
        true,
    );
    p.receiver = FileReceiver::with_options(windows_or(PeerOs::Windows));
    p.offer();
    p.run();
    let mut names: Vec<_> = p.dst.finished.keys().cloned().collect();
    names.sort();
    assert_eq!(names, ["A (2).TXT", "A (3).txt", "a.txt"]);
    // 老版本发送方：不发 Renamed，照样不丢文件
    let mut p = pair(
        &[("a.txt", b"1"), ("A.txt", b"2")],
        ConflictMode::AskPeer,
        false,
    );
    p.receiver = FileReceiver::with_options(ReceiverOptions {
        mode: ConflictMode::AskPeer,
        new_peer: false,
        os: PeerOs::Mac,
    });
    p.offer();
    p.run();
    assert_eq!(p.dst.finished["A (2).txt"].0, b"2");
}

#[test]
fn skipped_report_comes_before_the_offer() {
    let msg = FileMsg::Skipped {
        items: vec![("d/bad\u{fffd}".into(), 1), ("d/link".into(), 4)],
    };
    assert_eq!(FileMsg::decode(&msg.encode().unwrap()).unwrap(), msg);
    assert_eq!(msg.name(), "Skipped");
    let mut r = FileReceiver::with_options(opts(ConflictMode::Local, true));
    let mut dst = MemStore::default();
    assert!(r.on_msg(msg.clone(), &mut dst).unwrap().is_empty());
    assert_eq!(r.peer_skipped().len(), 2);
    assert!(r.on_msg(msg.clone(), &mut dst).is_err(), "只能发一次");
    // 在 Offer 之后发是错的
    let mut r = FileReceiver::with_options(opts(ConflictMode::Local, true));
    r.on_msg(
        FileMsg::Offer {
            files: vec![meta("a", b"")],
        },
        &mut dst,
    )
    .unwrap();
    assert!(r.on_msg(msg.clone(), &mut dst).is_err());
    // 发送方不该收到
    let mut s = FileSender::with_peer(vec![meta("a", b"")], true).unwrap();
    assert!(s.on_msg(&msg, &mut dst).is_err());
}

#[test]
fn cancel_waits_only_for_results_of_files_that_were_fully_sent() {
    // 取消时：已发完的 1.bin 的结果还没回来 -> 要等；正在发的 2.bin 不算；结果到了就不用等了
    let big: Vec<u8> = (0..=255u8).cycle().take(200_000).collect();
    let mut p = pair(
        &[("1.bin", b"small"), ("2.bin", &big)],
        ConflictMode::AskPeer,
        true,
    );
    p.offer();
    assert!(!p.sender.results_pending(), "没取消不用等");
    let mut held = Vec::new();
    let mut chunks = 0;
    while let Some(msg) = p.sender.poll(&mut p.src).unwrap() {
        if matches!(msg, FileMsg::Data { index: 1, .. }) {
            chunks += 1;
        }
        held.extend(p.receiver.on_msg(msg, &mut p.dst).unwrap());
        if chunks == 2 {
            break;
        }
    }
    assert!(!p.sender.results_pending());
    p.sender.cancel();
    assert!(p.sender.results_pending(), "1.bin 已发完、结果在路上");
    for reply in &held {
        p.sender.on_msg(reply, &mut p.src).unwrap();
    }
    assert_eq!(p.sender.outcomes()[0], Some(Outcome::Done));
    assert!(!p.sender.results_pending(), "2.bin 没发完，不等它");

    // 一个文件都没发完就取消：没有要等的
    let mut p = pair(&[("2.bin", &big)], ConflictMode::AskPeer, true);
    p.offer();
    let msg = p.sender.poll(&mut p.src).unwrap().unwrap();
    p.receiver.on_msg(msg, &mut p.dst).unwrap();
    p.sender.cancel();
    assert!(!p.sender.results_pending());
}

#[test]
fn provisional_conflicts_preserve_bad_names_and_case_folded_refusals() {
    let mut p = pair(
        &[
            ("same", b"replace"),
            ("A.txt", b"new"),
            ("a.txt", b"folded"),
            ("bad?.txt", b"x"),
        ],
        ConflictMode::AskPeer,
        true,
    );
    p.receiver = FileReceiver::with_options(windows_or(PeerOs::Windows));
    existing(&mut p.dst, "same", b"keep", 1);
    for n in 2..=1001 {
        existing(&mut p.dst, &keep_both_name("a.txt", n), b"occupied", 1);
    }
    p.offer();
    let conflicts = p.sender.conflicts().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].path, "same");
    p.sender_resolves(vec![Choice::Skip]);
    p.run();
    assert_eq!(
        p.sender.outcomes(),
        &[
            Some(Outcome::Skipped),
            Some(Outcome::Done),
            Some(Outcome::Refused(RefuseReason::Other)),
            Some(Outcome::Refused(RefuseReason::BadName)),
        ]
    );
    assert_eq!(p.dst.finished["same"].0, b"keep");
    assert_eq!(p.dst.finished["A.txt"].0, b"new");
    assert_eq!(p.dst.finished["a (2).txt"].0, b"occupied");
    assert!(!p.dst.finished.contains_key("a.txt"));
}

#[test]
fn late_cancellation_cannot_restart_a_cancelled_legacy_receiver() {
    let mut receiver = FileReceiver::default();
    let mut dst = MemStore::default();
    let cancel = receiver.cancel(&mut dst).unwrap();
    assert_eq!(
        receiver.on_msg(cancel, &mut dst),
        Err(Error::UnexpectedMessage {
            state: "已中止",
            msg: "Cancel"
        })
    );
    assert!(receiver.is_cancelled());
    assert!(dst.finished.is_empty() && dst.partials.is_empty());
}
