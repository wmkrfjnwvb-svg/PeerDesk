//! 独立进程只用临时身份、随机测试密码和回环演示桌面。避免并发修改全局环境。
use super::*;
use serde_json::{json, Value};

pub(in crate::remote) fn isolated(name: &str, test: impl FnOnce(&Path)) {
    isolated_with(name, true, b"", test);
}

pub(in crate::remote) fn isolated_with(
    name: &str,
    password: bool,
    stdin: &[u8],
    test: impl FnOnce(&Path),
) {
    use std::process::{Command, Stdio};
    const CHILD: &str = "PEERDESK_TEST_TOOL_CHILD";
    if std::env::var(CHILD).as_deref() == Ok(name) {
        let dir = default_data_dir();
        assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
        assert!(dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("peerdesk-tools-"));
        assert!(dir.read_dir().unwrap().next().is_none());
        test(&dir);
        return;
    }
    let id = Identity::generate().unwrap();
    let dir = std::env::temp_dir().join(format!("peerdesk-tools-{}", to_hex(&id.fingerprint())));
    std::fs::create_dir(&dir).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, name)
        .env("PEERDESK_DATA_DIR", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if password {
        command.env(
            "PEERDESK_PASSWORD",
            to_hex(&Identity::generate().unwrap().fingerprint()),
        );
    } else {
        command.env_remove("PEERDESK_PASSWORD");
    }
    let mut process = command.spawn().unwrap();
    process.stdin.take().unwrap().write_all(stdin).unwrap();
    let child = process.wait_with_output();
    std::fs::remove_dir_all(dir).unwrap();
    let output = child.unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{name} 执行失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn screenshot_and_mcp_use_only_the_authorized_demo_target() {
    isolated(
        "remote::tests::tools::screenshot_and_mcp_use_only_the_authorized_demo_target",
        |dir| {
            let (host_out, host, addr, pin) =
                start_host(&["--no-input", "--no-files"], &dir.join("demo"));
            let path = dir.join("snapshot.bmp");
            let capture = |fp: &str| {
                run(&[
                    "connect",
                    &addr,
                    "--json",
                    "--seconds",
                    "4",
                    "--pin",
                    fp,
                    "--snapshot",
                    path.to_str().unwrap(),
                    "--region",
                    "15,20,8,3",
                ])
            };

            // 启动仅授予一次许可。stdin 已关闭，应直接退出，不触发连接。
            assert_eq!(
                run(&["mcp", "--allow-screenshot", &addr, "--pin", &pin]),
                (EXIT_OK, String::new())
            );
            assert_eq!(
                run(&["mcp", "--allow-screenshot", "--password", "private"]),
                (crate::EXIT_USAGE, String::new())
            );
            assert!(!host_out.text().contains("已连接"));

            // 单步动作也必须在建立应用层会话前停止，不能把指纹错误混同为普通断线。
            let (code, error) = run(&[
                "action",
                "--allow-scroll",
                "down",
                "--connect",
                &addr,
                "--pin",
                &"00".repeat(32),
                "--screen",
                "1280x720",
                "--region",
                "1,2,32,8",
            ]);
            assert_eq!(code, EXIT_FAILED);
            assert_eq!(
                serde_json::from_str::<Value>(&error).unwrap(),
                json!({"version":1,"ok":false,"error":"pin_mismatch"})
            );
            let (code, error) = capture(&"00".repeat(32));
            assert_eq!(code, EXIT_FAILED);
            assert_eq!(
                serde_json::from_str::<Value>(&error).unwrap(),
                json!({"version":1,"ok":false,"error":"pin_mismatch"})
            );
            let mut denied = screenshot_args(
                &strings(&["--allow-screenshot", &addr, "--pin", &pin]),
                ScreenshotOutput::Mcp,
            )
            .unwrap();
            denied.auth = Auth::Password("invalid-password".into());
            assert!(matches!(
                runtime().unwrap().block_on(capture_snapshot(denied)),
                Err(Failure::Session)
            ));
            assert!(!path.exists());

            let (code, text) = capture(&pin);
            assert_eq!(code, EXIT_OK, "{text}");
            assert_eq!(host.join().unwrap(), EXIT_OK);
            let bmp = std::fs::read(path).unwrap();
            assert_eq!(bmp.len(), 54 + 8 * 3 * 3);
            assert_eq!(&bmp[..2], b"BM");
            assert_eq!(&bmp[18..26], &[8, 0, 0, 0, 3, 0, 0, 0]);
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap(),
                json!({
                    "version":1,"ok":true,"source":"remote","display":null,
                    "frame_width":1280,"frame_height":720,"x":15,"y":20,"width":8,"height":3,
                    "format":"bmp","bytes":bmp.len(),"all_black":false
                })
            );
        },
    );
}

#[cfg(target_os = "linux")]
#[test]
fn transfer_checks_pin_and_never_replaces() {
    isolated(
        "remote::tests::tools::transfer_checks_pin_and_never_replaces",
        |dir| {
            let dir = dir.canonicalize().unwrap();
            let source = dir.join("source");
            let target = dir.join("target");
            std::fs::write(&source, b"data").unwrap();
            for (marker, tool) in [
                ("--allow-upload", "upload_file"),
                ("--allow-download", "download_file"),
            ] {
                let (out, host, addr, pin) = start_host(&["--no-input"], &dir.join("demo"));
                let invoke = |cmd: &str, fingerprint: &str| {
                    run(&[
                        cmd,
                        marker,
                        &addr,
                        "--pin",
                        fingerprint,
                        "--source",
                        source.to_str().unwrap(),
                        "--destination",
                        target.to_str().unwrap(),
                        "--max-bytes",
                        "4",
                    ])
                };
                assert_eq!(invoke("mcp", &pin), (EXIT_OK, String::new()));
                assert!(!out.text().contains("已连接"));
                let (code, text) = invoke("transfer", &"00".repeat(32));
                assert_eq!(code, EXIT_FAILED);
                assert_eq!(
                    serde_json::from_str::<Value>(&text).unwrap(),
                    json!({"version":1,"ok":false,"error":"pin_mismatch"})
                );
                assert!(!target.exists());

                let (code, text) = invoke("transfer", &pin);
                assert_eq!(code, EXIT_OK, "{text}");
                assert_eq!(host.join().unwrap(), EXIT_OK);
                assert_eq!(
                    serde_json::from_str::<Value>(&text).unwrap(),
                    json!({"version":1,"ok":true,"tool":tool,"bytes":4})
                );
                assert_eq!(std::fs::read(&target).unwrap(), b"data");
                assert!(out.text().contains("发出 0 帧"));
                std::fs::remove_file(&target).unwrap();
            }
            // 数据已落盘但结果管道不可写。命令必须报错，随后重试也不能覆盖刚保存的文件。
            let (_, host, addr, pin) = start_host(&["--no-input"], &dir.join("demo"));
            let args = strings(&[
                "transfer",
                "--allow-upload",
                &addr,
                "--pin",
                &pin,
                "--source",
                source.to_str().unwrap(),
                "--destination",
                target.to_str().unwrap(),
                "--max-bytes",
                "4",
            ]);
            assert_eq!(crate::run(&args, &mut &mut [][..]), EXIT_FAILED);
            assert_eq!(host.join().unwrap(), EXIT_OK);
            assert_eq!(std::fs::read(&target).unwrap(), b"data");
            std::fs::write(&source, b"next").unwrap();
            let (_, host, addr, pin) = start_host(&["--no-input"], &dir.join("demo"));
            let (code, text) = run(&[
                "transfer",
                "--allow-upload",
                &addr,
                "--pin",
                &pin,
                "--source",
                source.to_str().unwrap(),
                "--destination",
                target.to_str().unwrap(),
                "--max-bytes",
                "4",
            ]);
            assert_eq!(code, EXIT_FAILED);
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap(),
                json!({"version":1,"ok":false,"error":"session_failed"})
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"data");
            assert_eq!(host.join().unwrap(), EXIT_OK);
        },
    );
}

#[test]
fn mcp_broken_stdout_drops_the_unused_capture_grant() {
    isolated_with(
        "remote::tests::tools::mcp_broken_stdout_drops_the_unused_capture_grant",
        true,
        b"{incomplete}\n",
        |dir| {
            let args = strings(&[
                "mcp",
                "--allow-screenshot",
                "127.0.0.1:1",
                "--pin",
                &"11".repeat(32),
            ]);
            assert_eq!(crate::run(&args, &mut &mut [][..]), EXIT_FAILED);
            assert!(dir.read_dir().unwrap().next().is_none());
        },
    );
}
