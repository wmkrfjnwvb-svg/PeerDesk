#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use std::sync::Arc;

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-sesslog-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 版本说明由调用方给。
const BUILD: &str = "PeerDesk 9.8.7 (abc1234) test arch";
/// 2026-12-07 08:30:00 UTC
const T0: u64 = 1_796_632_200;

fn at(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn window() -> Window {
    Window {
        start: at(T0),
        end: at(T0 + 120),
    }
}

fn log_line(secs: u64, text: &str) -> String {
    let (h, m, s) = ((secs % 86_400) / 3600, secs / 60 % 60, secs % 60);
    format!("2026-12-07 {h:02}:{m:02}:{s:02}.250Z INFO 控制: {text}\n")
}

fn write_logs(data: &Path) {
    let logs = data.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join(crate::logfile::OLD_FILE),
        log_line(T0 - 3000, "很久以前"),
    )
    .unwrap();
    let mut now = String::new();
    now.push_str(&log_line(T0 - 40, "太早"));
    now.push_str(&log_line(T0 - 20, "候选 1.2.3.4:22670 和 192.168.1.5:1"));
    now.push_str(&log_line(T0 + 60, "已连上 203.0.113.9:51234"));
    now.push_str("    续行 1.2.3.4\n");
    now.push_str(&log_line(T0 + 123, "结束后 3 秒"));
    now.push_str(&log_line(T0 + 130, "太晚"));
    std::fs::write(logs.join(crate::logfile::FILE), now).unwrap();
}

#[test]
fn the_switch_defaults_to_on() {
    let dir = temp("switch");
    assert!(enabled(&dir));
    set_enabled(&dir, false).unwrap();
    assert!(!enabled(&dir));
    set_enabled(&dir, true).unwrap();
    assert!(enabled(&dir));
    set_enabled(&dir, true).unwrap();
    set_enabled(&dir.join("fresh"), false).unwrap();
    assert!(!enabled(&dir.join("fresh")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// iOS 上默认不传：没有用户的选择就不传，打开才传，关掉以后又不传。
#[test]
fn a_platform_without_the_disclosure_uploads_only_after_opting_in() {
    assert_eq!(DEFAULT_ON, !cfg!(target_os = "ios"));
    let dir = temp("opt-in").join("fresh");
    assert!(!enabled_with(&dir, false) && enabled_with(&dir, true));
    set_enabled_with(&dir, true, false).unwrap();
    assert!(enabled_with(&dir, false));
    set_enabled_with(&dir, false, false).unwrap();
    assert!(!enabled_with(&dir, false) && !enabled_with(&dir, true));
    set_enabled_with(&dir, true, false).unwrap();
    assert!(enabled_with(&dir, false));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn window_id_and_range() {
    assert_eq!(window().id(Role::Host), "20261207T083000Z-host");
    assert_eq!(window().id(Role::Controller), "20261207T083000Z-controller");
    let (from, to) = window().log_range_ms();
    assert_eq!(from, (T0 - 30) * 1000);
    assert_eq!(to, (T0 + 125) * 1000);
}

#[test]
fn only_lines_in_the_window_are_taken() {
    let dir = temp("lines");
    write_logs(&dir);
    let got = read_log(&dir.join("logs"), &window());
    assert!(got.contains("候选") && got.contains("已连上") && got.contains("结束后 3 秒"));
    assert!(got.contains("续行"), "没有时间戳的续行跟着上一行走");
    assert!(!got.contains("太早") && !got.contains("太晚") && !got.contains("很久以前"));
    assert_eq!(read_log(&dir.join("none"), &window()), "");
    // 续行出现在窗口外的行后面：一起丢掉
    assert_eq!(
        lines_in_window("2026-12-07 08:30:00.000Z x\n续\n", 0, 1),
        ""
    );
    assert_eq!(lines_in_window("乱七八糟\n", 0, u64::MAX), "");
    assert_eq!(
        line_time_ms("2026-12-07 08:30:00.250Z INFO"),
        Some(T0 * 1000 + 250)
    );
    for bad in [
        "",
        "short",
        "2026-12-07 08:30:00.250 no z",
        "2026-13-07 08:30:00.250Z",
        "2026-12-07 aa:30:00.250Z",
    ] {
        assert_eq!(line_time_ms(bad), None, "{bad}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn records_are_picked_by_their_start_time() {
    let dir = temp("records");
    let records = dir.join(RECORDS_DIR);
    std::fs::create_dir_all(&records).unwrap();
    for name in [
        "20261207T082950Z-0a0b0c0d-host.pdsr",       // 开始前 10 秒：要
        "20261207T083100Z-00000000-controller.pdsr", // 会话中：要
        "20261207T083100Z-11111111-host.pdsr.part",  // 没写完：不要
        "20261207T075000Z-0a0b0c0d-host.pdsr",       // 太早
        "20261207T090000Z-0a0b0c0d-host.pdsr",       // 太晚
        "notes.txt",
        "20261207X083100Z-0a0b0c0d-host.pdsr",
    ] {
        std::fs::write(records.join(name), b"x").unwrap();
    }
    let names: Vec<String> = records_in_window(&records, &window())
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        [
            "20261207T082950Z-0a0b0c0d-host.pdsr",
            "20261207T083100Z-00000000-controller.pdsr"
        ]
    );
    assert!(records_in_window(&dir.join("none"), &window()).is_empty());
    assert_eq!(
        record_start_secs("20261207T083000Z-00000000-host.pdsr"),
        Some(T0)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn gunzip(data: &[u8]) -> String {
    use std::io::Read;
    let mut out = String::new();
    flate2::read::GzDecoder::new(data)
        .read_to_string(&mut out)
        .unwrap();
    out
}

#[test]
fn latency_trial_survives_export_with_identifiers_redacted() {
    let dir = temp("ab");
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let tag = "ab_id=0a1234bc ab_group=B host_ack=1";
    let detail = format!("response_frame_us=2/75000,3/210000 omitted=0 {tag}");
    let end = format!("latency_ab_summary v=1 {tag} stamped=true responses=2 p50_ceil_ms=75 p95_ceil_ms=210 le75=1 gt200=1 unanswered=0");
    let mut text = log_line(T0, "203.0.113.9:51234");
    text.push_str(&log_line(T0 + 119, &detail));
    text.push_str(&log_line(T0 + 120, &end));
    std::fs::write(logs.join(crate::logfile::FILE), text).unwrap();
    let prepared = prepare(&dir, BUILD, Role::Controller, &window()).unwrap();
    let log = gunzip(&prepared.upload.parts[0].data);
    assert!(log.contains(&detail) && log.contains(&end));
    assert!(!log.contains("203.0.113.9"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 实机问题（2027-01-02）：重新登记、采集恢复都发生在两次会话之间，原来的窗口里一行都没有。
#[test]
fn connection_lines_before_the_window_are_uploaded_too() {
    let dir = temp("earlier");
    let mark = crate::connlog::MARK;
    let text = log_line(T0 - 3600, &format!("{mark}register ok=0 why=断网"))
        + &log_line(T0 - 3500, "无关的一行")
        + &log_line(T0 + 1, "窗口里的一行");
    std::fs::write(dir.join(crate::logfile::FILE), text).unwrap();
    let log = read_log(&dir, &window());
    assert!(
        log.contains("断网") && log.contains("窗口里的一行"),
        "{log}"
    );
    assert!(!log.contains("无关"), "{log}");
}

/// 日志太大要掐中间时，连接状态行仍然留着。
#[test]
fn connection_lines_survive_trimming() {
    let mark = crate::connlog::MARK;
    let mut text = String::new();
    for i in 0..4000u64 {
        // 压不动的内容
        text += &log_line(T0, &format!("{:x}", i.wrapping_mul(0x9e37_79b9_7f4a_7c15)));
        if i == 2000 {
            text += &log_line(T0, &format!("{mark}auth side=host ok=0"));
        }
    }
    let log = gunzip(&fit_log("头\n", &text, 8 * 1024));
    assert!(log.contains("omitted_lines="), "{log}");
    assert!(log.contains("auth side=host ok=0"), "{log}");
}

#[test]
fn prepare_redacts_compresses_and_attaches_records() {
    let dir = temp("prepare");
    write_logs(&dir);
    let records = dir.join(RECORDS_DIR);
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(
        records.join("20261207T083100Z-0a0b0c0d-host.pdsr"),
        b"RECORD",
    )
    .unwrap();
    let prepared = prepare(&dir, BUILD, Role::Host, &window()).unwrap();
    assert_eq!(prepared.skipped_records, 0);
    let up = &prepared.upload;
    assert_eq!(up.id, "20261207T083000Z-host");
    assert_eq!(up.parts.len(), 2);
    let log = gunzip(&up.parts[0].data);
    assert!(
        log.contains("<公网1>:22670") && log.contains("<私网1>:1") && log.contains("<公网2>:51234")
    );
    assert!(log.contains("续行 <公网1>"));
    assert!(!log.contains("1.2.3.4") && !log.contains("203.0.113.9"));
    assert_eq!(up.parts[1].kind, PartKind::Record);
    assert_eq!(gunzip(&up.parts[1].data), "RECORD");
    // 窗口里什么都没有：不传
    let empty = Window {
        start: at(T0 + 10_000),
        end: at(T0 + 10_010),
    };
    assert!(prepare(&dir, BUILD, Role::Host, &empty).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

fn noise(len: usize, mut x: u32) -> Vec<u8> {
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            x.to_be_bytes()[0]
        })
        .collect()
}

#[test]
fn oversized_material_is_trimmed_or_skipped() {
    // 日志装不下：保留首尾，并标出中间缺行
    let text: String = (0..64)
        .map(|i| {
            let line: String = noise(200, 7 + i)
                .iter()
                .map(|b| char::from(b'a' + b % 26))
                .collect();
            format!("{i:04} {line}\n")
        })
        .collect();
    let small = fit_log("header\n", &text, 1500);
    assert!(small.len() <= 1500);
    let text_back = gunzip(&small);
    assert!(
        text_back.contains("0063 ")
            && text_back.starts_with("header\n0000 ")
            && text_back.contains("omitted_lines=")
    );
    assert!(fit_log("", "abc\n", 1).is_empty());
    // 中间缺掉的行里，日志约定的行留着
    let marked = text.replacen("0030 ", "0030 host_10s_send v=1 ", 1);
    let text_back = gunzip(&fit_log("header\n", &marked, 1500));
    assert!(
        text_back.contains("host_10s_send v=1 ") && !text_back.contains("0031 "),
        "{text_back}"
    );
    // 约定的行也装不下：连接状态行最后才丢
    let crowded: String = text
        .lines()
        .enumerate()
        .map(|(i, l)| {
            let mark = if i == 30 {
                "conn v=1 ev=end "
            } else {
                "host_large v=1 "
            };
            format!("{} {mark}{}\n", &l[..4], &l[5..])
        })
        .collect();
    let text_back = gunzip(&fit_log("header\n", &crowded, 1500));
    assert!(
        text_back.contains("0030 conn v=1 ev=end ") && !text_back.contains("0031 "),
        "{text_back}"
    );
    assert!(fit_log("", "", 1000).len() > 1, "空文本也是合法的 gzip");

    // 会话记录太大：跳过（随机数据压不下去）
    let dir = temp("big");
    write_logs(&dir);
    let records = dir.join(RECORDS_DIR);
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(
        records.join("20261207T083100Z-0a0b0c0d-host.pdsr"),
        noise(MAX_UPLOAD + 1024, 99),
    )
    .unwrap();
    let prepared = prepare(&dir, BUILD, Role::Controller, &window()).unwrap();
    assert_eq!(prepared.skipped_records, 1);
    assert_eq!(prepared.upload.parts.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_and_malformed_records_are_ignored() {
    let dir = temp("badrec");
    write_logs(&dir);
    let records = dir.join(RECORDS_DIR);
    std::fs::create_dir_all(&records).unwrap();
    // 月份不存在：不是记录
    std::fs::write(records.join("20261399T083100Z-aa-host.pdsr"), b"x").unwrap();
    // 名字对但读不了（是个目录）：跳过，不影响日志
    std::fs::create_dir_all(records.join("20261207T083100Z-0a0b0c0d-host.pdsr")).unwrap();
    let prepared = prepare(&dir, BUILD, Role::Controller, &window()).unwrap();
    assert_eq!(prepared.upload.parts.len(), 1);
    assert_eq!(prepared.skipped_records, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn report_texts() {
    let (level, text) = report_line(&Outcome::Uploaded(2048, "d/x".into()), "id1").unwrap();
    assert_eq!(level, log::Level::Info);
    assert!(text.starts_with("会话日志已上传：2 KB，编号 id1"), "{text}");
    assert!(report_line(&Outcome::Off, "i").is_none());
    assert!(report_line(&Outcome::Unsupported, "i")
        .unwrap()
        .1
        .contains("需要更新服务器"));
    assert_eq!(
        report_line(&Outcome::Failed("超时".into()), "i").unwrap().0,
        log::Level::Warn
    );
    assert!(skipped_text(2).contains("2 份"));
}

#[test]
fn too_big_records_are_left_out_but_the_log_still_goes() {
    let dir = temp("bigrun");
    let client = dir.join("client");
    write_logs(&client);
    let records = client.join(RECORDS_DIR);
    std::fs::create_dir_all(&records).unwrap();
    std::fs::write(
        records.join("20261207T083100Z-0a0b0c0d-host.pdsr"),
        noise(MAX_UPLOAD + 1024, 5),
    )
    .unwrap();
    let (server, _signal, _rt) = start_server(&dir.join("server"));
    assert!(matches!(
        run(&client, &server, BUILD, Role::Host, &window()),
        Outcome::Uploaded(..)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn size_texts() {
    assert_eq!(size_text(0), "1 KB");
    assert_eq!(size_text(2048), "2 KB");
    assert_eq!(size_text(1024 * 1024 * 3 / 2), "1.5 MB");
}

#[test]
fn report_lines_do_not_panic() {
    for o in [
        Outcome::Off,
        Outcome::Nothing,
        Outcome::SkippedUnsupported,
        Outcome::Uploaded(2048, "d/x".into()),
        Outcome::Unsupported,
        Outcome::Refused("太频繁"),
        Outcome::Failed("超时".into()),
    ] {
        report(&o, "id");
    }
}

fn start_server(
    data: &Path,
) -> (
    Server,
    crate::service::SignalService,
    tokio::runtime::Runtime,
) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (server, signal) = rt.block_on(async {
        let id = Identity::generate().unwrap();
        let node =
            Arc::new(Node::bind(([127, 0, 0, 1], 0).into(), &id, &Policy::recommended()).unwrap());
        let server = Server {
            addr: node.local_addr().unwrap().into(),
            pin: Some(id.fingerprint()),
        };
        let signal = crate::service::SignalService::start_with_codes(
            node,
            None,
            Some(data.join("device-codes.txt")),
        );
        (server, signal)
    });
    (server, signal, rt)
}

#[test]
fn uploads_to_a_real_server_and_obeys_the_switch() {
    let dir = temp("e2e");
    let client = dir.join("client");
    write_logs(&client);
    let (server, _signal, rt) = start_server(&dir.join("server"));

    // 关着：不传
    set_enabled(&client, false).unwrap();
    assert_eq!(
        run(&client, &server, BUILD, Role::Host, &window()),
        Outcome::Off
    );
    upload_in_background(
        &client,
        Some(server),
        BUILD.into(),
        Role::Host,
        at(T0),
        |_| panic!("关着就不该起线程"),
    );
    set_enabled(&client, true).unwrap();
    // 没有服务器：不传
    upload_in_background(&client, None, BUILD.into(), Role::Host, at(T0), |_| {
        panic!("没有服务器就不该起线程")
    });

    // 没有可传的东西
    let empty = Window {
        start: at(T0 + 10_000),
        end: at(T0 + 10_010),
    };
    assert_eq!(
        run(&client, &server, BUILD, Role::Host, &empty),
        Outcome::Nothing
    );

    // 传上去：服务器的 logs/<日期>/ 里有这次的日志，内容是脱敏过的
    let Outcome::Uploaded(size, id) = run(&client, &server, BUILD, Role::Host, &window()) else {
        panic!("应该传上去");
    };
    assert!(size > 0 && id.contains("20261207T083000Z-host"), "{id}");
    let (day, stem) = id.split_once('/').unwrap();
    let stored = dir
        .join("server")
        .join("logs")
        .join(day)
        .join(format!("{stem}.log.gz"));
    let text = gunzip(&std::fs::read(stored).unwrap());
    assert!(text.contains("<公网1>") && !text.contains("203.0.113.9"));

    // 马上再传：服务器限频，说明原因
    assert!(
        matches!(run(&client, &server, BUILD, Role::Host, &window()), Outcome::Refused(why) if why.contains("太频繁"))
    );
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn background_upload_runs_and_old_servers_are_remembered() {
    let dir = temp("bg");
    let client = dir.join("client");
    write_logs(&client);
    let (server, _signal, rt) = start_server(&dir.join("server"));
    // 后台线程用“现在”做结束时间，这里只验证它能跑完不出事；内容由上面的测试验证
    upload_in_background(
        &client,
        Some(server),
        BUILD.into(),
        Role::Controller,
        SystemTime::now(),
        |_| true,
    );

    // 老服务器：接受连接、读到流类型就关掉
    let old = rt.block_on(async {
        let id = Identity::generate().unwrap();
        let node =
            Arc::new(Node::bind(([127, 0, 0, 1], 0).into(), &id, &Policy::recommended()).unwrap());
        let accept = Arc::clone(&node);
        drop(tokio::spawn(async move {
            while let Some(Ok(link)) = accept.accept().await {
                drop(tokio::spawn(async move {
                    if let Ok((_s, mut r)) = link.accept_stream().await {
                        let _ = crate::stream::read_kind(&mut r).await;
                    }
                    link.close("unknown");
                }));
            }
        }));
        (
            Server {
                addr: node.local_addr().unwrap().into(),
                pin: Some(id.fingerprint()),
            },
            node,
        )
    });
    assert_eq!(
        run(&client, &old.0, BUILD, Role::Host, &window()),
        Outcome::Unsupported
    );
    // 第二次不再连：直接跳过，没有重试风暴
    assert_eq!(
        run(&client, &old.0, BUILD, Role::Host, &window()),
        Outcome::SkippedUnsupported
    );
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wrong_server_identity_fails_with_a_reason() {
    let dir = temp("pin");
    write_logs(&dir);
    let (mut server, _signal, rt) = start_server(&dir.join("server"));
    // 指纹对不上：连接就被拒绝，不会把日志交给冒充的服务器
    server.pin = Some(Identity::generate().unwrap().fingerprint());
    let outcome = run(&dir, &server, BUILD, Role::Host, &window());
    assert!(
        matches!(&outcome, Outcome::Failed(why) if !why.is_empty()),
        "{outcome:?}"
    );
    drop(rt);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn server_bundle_identifies_build_and_prioritizes_this_visit() {
    let dir = temp("manifest");
    write_logs(&dir);
    let records = dir.join(RECORDS_DIR);
    std::fs::create_dir_all(&records).unwrap();
    for i in 0..MAX_PARTS {
        std::fs::write(
            records.join(format!("20261207T082950Z-{i:08x}-host.pdsr")),
            b"previous",
        )
        .unwrap();
    }
    std::fs::write(
        records.join("20261207T083100Z-0a0b0c0d-host.pdsr"),
        b"current",
    )
    .unwrap();
    std::fs::write(
        records.join("20261207T083101Z-af00abcd-host.pdsr.part"),
        b"unfinished",
    )
    .unwrap();
    let p = prepare(&dir, BUILD, Role::Host, &window()).unwrap();
    assert_eq!(gunzip(&p.upload.parts[1].data), "current");
    let text = gunzip(&p.upload.parts[0].data);
    assert!(text.contains(BUILD));
    assert!(text.contains("role=host"));
    assert!(text.contains("start_ms=1796632200000 end_ms=1796632320000"));
    assert!(text.contains("attached=7 skipped=2 unreadable=0 pending=1"));
    assert!(text.contains("records=host/0a0b0c0d"));
    assert!(!text.contains("af00abcd") && !text.contains("203.0.113.9"));
    assert!(p.upload.payload_len() <= MAX_UPLOAD);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn both_server_archives_include_the_same_session_after_async_finalize() {
    let dir = temp("paired");
    let root = dir.join("server");
    let (server, _signal, _rt) = start_server(&root);
    for role in [Role::Host, Role::Controller] {
        let client = dir.join(role.name());
        write_logs(&client);
        let records = client.join(RECORDS_DIR);
        std::fs::create_dir_all(&records).unwrap();
        let name = format!("20261207T083100Z-a1b2c3d4-{}.pdsr", role.name());
        let part = records.join(format!("{name}.part"));
        std::fs::write(&part, b"session").unwrap();
        let mut waits = 0;
        wait_for_records(&client, &window(), |_| {
            waits += 1;
            std::fs::rename(&part, records.join(&name)).unwrap();
        });
        assert_eq!(waits, 1);
        let Outcome::Uploaded(_, id) = run(&client, &server, BUILD, role, &window()) else {
            panic!("server did not store session")
        };
        let stem = root.join("logs").join(id);
        let text = gunzip(&std::fs::read(stem.with_extension("log.gz")).unwrap());
        assert!(text.contains(&format!("records={}/a1b2c3d4", role.name())));
        assert!(text.contains("pending=0") && text.contains("attached=1"));
        assert!(!text.contains("203.0.113.9"));
        assert_eq!(
            gunzip(&std::fs::read(stem.with_extension("pdsr.gz")).unwrap()),
            "session"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_explicit_rate_limits_are_retried_and_retries_are_bounded() {
    let limited = Outcome::Refused(peerdesk_core::sessionlog::status_text(
        peerdesk_core::sessionlog::STATUS_TOO_OFTEN,
    ));
    let mut sent = 0;
    let mut waits = Vec::new();
    let result = retry_limited(
        || {
            sent += 1;
            limited.clone()
        },
        |d| waits.push(d),
    );
    assert_eq!(result, limited);
    assert_eq!(sent, 3);
    assert_eq!(waits, vec![Duration::from_secs(31); 2]);
    let mut sequence = [limited, Outcome::Off].into_iter();
    assert_eq!(
        retry_limited(|| sequence.next().unwrap(), |_| {}),
        Outcome::Off
    );
    for outcome in [
        Outcome::Refused("full"),
        Outcome::Failed("timeout".into()),
        Outcome::Unsupported,
        Outcome::Uploaded(13, "ok".into()),
    ] {
        assert_eq!(
            retry_limited(|| outcome.clone(), |_| panic!("unexpected retry")),
            outcome
        );
    }
}
