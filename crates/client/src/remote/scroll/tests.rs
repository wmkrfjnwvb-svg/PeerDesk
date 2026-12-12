//! 只有模拟文档的计数回调。测试绝不调用系统的窗口检查或输入接口。
use super::*;
use crate::remote::tests::tools::{isolated, isolated_with};
use serde_json::{json, Value};
use std::cell::Cell;
use std::rc::Rc;

fn host_args(pin: &str, direction: &str, pid: &str) -> Vec<String> {
    [
        "--listen",
        "127.0.0.1:1",
        "--allow-scroll",
        direction,
        "--screen",
        "1280x720",
        "--region",
        "1,2,32,8",
        "--pin",
        pin,
        "--window-pid",
        pid,
    ]
    .map(str::to_owned)
    .into()
}

#[test]
fn scroll_host_requires_a_direction_pid_and_supported_desktop() {
    let pin = "ab".repeat(32);
    let mut out = Vec::new();
    for (direction, pid) in [("left", "42"), ("down", "0")] {
        assert_eq!(
            crate::remote::host(&host_args(&pin, direction, pid), &mut out),
            EXIT_USAGE
        );
    }
    assert_eq!(
        crate::remote::host(&host_args(&pin, "down", "42"), &mut out),
        EXIT_FAILED
    );
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Windows"));
    assert!(!text.contains(&pin));
}

#[test]
fn scroll_host_never_binds_before_both_local_checks_succeed() {
    isolated(
        "remote::scroll::tests::scroll_host_never_binds_before_both_local_checks_succeed",
        |_| {
            let pin = "ab".repeat(32);
            for (answer, expected) in [("scroll\n", "交互确认"), ("SCROLL\n", "指定文档")] {
                let grant = Options::parse(&host_args(&pin, "up", "42"), Role::Host).unwrap();
                let parsed = parse_host(&[]).unwrap();
                let mut out = Vec::new();
                let status = host_once(
                    parsed,
                    grant,
                    &mut out,
                    |args, pid, out| consent(args, pid, out, answer.as_bytes()),
                    |_, pid| {
                        assert_eq!(answer, "SCROLL\n");
                        assert_eq!(pid, 42);
                        None
                    },
                    |_, _, _| panic!("本机未批准，不可开始监听"),
                );
                assert_eq!(status, EXIT_FAILED);
                let text = String::from_utf8(out).unwrap();
                assert!(text.contains("进程 42") && text.contains("向上") && text.contains(&pin));
                assert!(text.contains(expected) && text.contains("未开始监听"));
            }
        },
    );
}

#[test]
fn scroll_cli_requires_the_current_image_for_one_step() {
    isolated(
        "remote::scroll::tests::scroll_cli_requires_the_current_image_for_one_step",
        |dir| {
            let mut public = Vec::new();
            let fingerprint = ["--fingerprint".into()];
            assert_eq!(run(&fingerprint, &mut public), EXIT_OK);
            let client_pin = to_hex(&Identity::load_or_create(dir).unwrap().fingerprint());
            assert_eq!(public, format!("{client_pin}\n").as_bytes());
            assert_eq!(run(&fingerprint, &mut &mut [][..]), EXIT_FAILED);

            for fresh in [false, true] {
                let grant =
                    Options::parse(&host_args(&client_pin, "down", "42"), Role::Host).unwrap();
                let mut parsed = parse_host(&["--listen".into(), "127.0.0.1:0".into()]).unwrap();
                parsed.data_dir = dir.join("host");
                let (ready, started) = std::sync::mpsc::channel();
                let host = std::thread::spawn(move || {
                    let mut out = Vec::new();
                    let calls = Rc::new(Cell::new(0));
                    let count = calls.clone();
                    let status = host_once(
                        parsed,
                        grant,
                        &mut out,
                        |args, pid, out| consent(args, pid, out, &b"SCROLL\n"[..]),
                        |step, pid| {
                            assert_eq!(pid, 42);
                            Some(scroll::Approval::new(
                                step,
                                [9; 32],
                                Box::new(move || {
                                    count.set(count.get() + 1);
                                    true
                                }),
                            ))
                        },
                        |address, identity, policy| {
                            let node = Node::bind(address, identity, policy)?;
                            ready
                                .send((
                                    node.local_addr()?.to_string(),
                                    to_hex(&identity.fingerprint()),
                                ))
                                .unwrap();
                            Ok(node)
                        },
                    );
                    assert_eq!(calls.get(), i32::from(fresh));
                    let text = String::from_utf8(out).unwrap();
                    assert!(text.contains("向下") && text.contains(&to_hex(&[9; 32])));
                    assert!(text.contains(if fresh {
                        "已向原文档"
                    } else {
                        "勿自动重试"
                    }));
                    status
                });
                let (address, pin) = started.recv_timeout(Duration::from_secs(10)).unwrap();
                let digest = to_hex(&[if fresh { 9 } else { 8 }; 32]);
                let invoke = |cmd: &str| {
                    let args = [
                        cmd,
                        "--allow-scroll",
                        "down",
                        "--connect",
                        &address,
                        "--pin",
                        &pin,
                        "--screen",
                        "1280x720",
                        "--region",
                        "1,2,32,8",
                        "--digest",
                        &digest,
                    ]
                    .map(str::to_owned);
                    let mut out = Vec::new();
                    let code = crate::run(&args, &mut out);
                    (code, out)
                };
                assert_eq!(invoke("mcp"), (EXIT_OK, Vec::new()));
                let (code, reply) = invoke("action");
                let (expected, result) = if fresh {
                    (
                        EXIT_OK,
                        json!({"version":1,"ok":true,"tool":"scroll_once","sent":true}),
                    )
                } else {
                    (
                        EXIT_FAILED,
                        json!({"version":1,"ok":false,"error":"session_failed"}),
                    )
                };
                assert_eq!(code, expected);
                assert_eq!(serde_json::from_slice::<Value>(&reply).unwrap(), result);
                assert_eq!(host.join().unwrap(), expected);
            }
        },
    );
}

#[test]
fn scroll_one_cli_never_echoes_unknown_options_or_credentials() {
    let mut out = Vec::new();
    let args = ["--allow-scroll", "down", "--password", "private"].map(str::to_owned);
    assert_eq!(run(&args, &mut out), EXIT_USAGE);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "{\"version\":1,\"ok\":false,\"error\":\"invalid_arguments\"}\n"
    );
    assert!(prepare(&["--fingerprint".to_owned()]).is_err());
}

#[test]
fn scroll_requires_a_password_before_identity() {
    isolated_with(
        "remote::scroll::tests::scroll_requires_a_password_before_identity",
        false,
        b"SCROLL\n",
        |dir| {
            let pin = "ab".repeat(32);
            let grant = Options::parse(&host_args(&pin, "down", "42"), Role::Host).unwrap();
            let mut out = Vec::new();
            assert_eq!(
                interactive_host(grant, &mut out, |_, _| panic!("缺少密码时不允许授权")),
                EXIT_USAGE
            );
            assert!(String::from_utf8(out)
                .unwrap()
                .contains("PEERDESK_PASSWORD"));
            let mut reply = Vec::new();
            let args = [
                "action",
                "--allow-scroll",
                "down",
                "--connect",
                "127.0.0.1:1",
                "--pin",
                &pin,
                "--screen",
                "1280x720",
                "--region",
                "1,2,32,8",
            ]
            .map(str::to_owned);
            assert_eq!(crate::run(&args, &mut reply), EXIT_FAILED);
            assert_eq!(
                serde_json::from_slice::<Value>(&reply).unwrap(),
                json!({"version":1,"ok":false,"error":"password_required"})
            );
            assert!(dir.read_dir().unwrap().next().is_none());
        },
    );
}

#[test]
fn scroll_pipe_is_not_a_local_confirmation() {
    isolated_with(
        "remote::scroll::tests::scroll_pipe_is_not_a_local_confirmation",
        true,
        b"SCROLL\n",
        |dir| {
            let pin = "ab".repeat(32);
            let grant = Options::parse(&host_args(&pin, "up", "42"), Role::Host).unwrap();
            let mut out = Vec::new();
            assert_eq!(
                interactive_host(grant, &mut out, |_, _| panic!("管道输入不应授权窗口")),
                EXIT_FAILED
            );
            let text = String::from_utf8(out).unwrap();
            assert!(text.contains("没有收到本机交互确认") && !text.contains(&pin));
            assert!(dir.read_dir().unwrap().next().is_none());
        },
    );
}
