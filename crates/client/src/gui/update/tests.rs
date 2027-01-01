use std::sync::{Arc, Mutex};

use peerdesk_core::update::{Hasher, MANIFEST_SUFFIX};

use super::super::i18n::{EN, ZH};
use super::*;

fn ours() -> Ours {
    Ours {
        platform: "windows-x64".into(),
        version: "0.0.9".into(),
        commit: "old0000".into(),
        commit_time: 1_000,
    }
}

fn manifest(commit: &str, time: u64) -> Manifest {
    Manifest {
        platform: "windows-x64".into(),
        version: "0.1.0".into(),
        commit: commit.into(),
        commit_time: time,
        file: format!("peerdesk-{commit}-windows-x64-setup.exe"),
        size: 200,
        sha256: "00".repeat(32),
    }
}

fn repaint() -> Repaint {
    Arc::new(|| {})
}

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-upd-gui-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn version_caption_has_version_and_commit() {
    assert_eq!(caption("0.1.0", "a0607b6"), "v0.1.0 · a0607b6");
    let c = version_caption();
    assert!(c.starts_with('v') && c.contains(env!("PEERDESK_COMMIT")));
    assert_eq!(offer_caption(&manifest("abc1234", 5)), "v0.1.0 · abc1234");
}

#[test]
fn website_opens_the_official_homepage() {
    assert_eq!(WEBSITE, "https://peerdesk.cn");
}

#[test]
fn platform_names_match_the_packaging_targets() {
    assert_eq!(platform_for("windows", "x86_64"), "windows-x64");
    assert_eq!(platform_for("macos", "aarch64"), "macos-universal");
    assert_eq!(platform_for("macos", "x86_64"), "macos-universal");
    assert_eq!(platform_for("linux", "x86_64"), "linux-x86_64");
    let now = Ours::current();
    assert_eq!(now.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(now.commit, env!("PEERDESK_COMMIT"));
    assert!(!now.platform.is_empty());
}

#[test]
fn the_right_program_opens_the_installer() {
    assert_eq!(opener_for("windows"), "explorer");
    assert_eq!(opener_for("macos"), "open");
    assert_eq!(opener_for("linux"), "xdg-open");
}

#[test]
fn downloads_go_to_the_downloads_folder_or_temp() {
    let tmp = Tmp::new("dir");
    let temp = tmp.0.join("temp");
    assert_eq!(download_dir(Some(&tmp.0), &temp), temp, "没有 Downloads");
    std::fs::create_dir_all(tmp.0.join("Downloads")).unwrap();
    assert_eq!(download_dir(Some(&tmp.0), &temp), tmp.0.join("Downloads"));
    assert_eq!(download_dir(None, &temp), temp);
}

#[test]
fn percent_never_overflows() {
    assert_eq!(percent(0, 0), 0);
    assert_eq!(percent(50, 200), 25);
    assert_eq!(percent(300, 200), 100);
    assert_eq!(percent(u64::MAX, 1), 100);
}

#[test]
fn every_state_has_a_label_and_a_click() {
    let m = manifest("abc1234", 5);
    let cases = [
        (State::Idle, "检查更新", Click::Check),
        (State::Checking, "正在检查…", Click::Nothing),
        (
            State::UpToDate("0.1.0".into()),
            "已是最新版本 0.1.0",
            Click::Check,
        ),
        (State::NoUpdates, "这台服务器不支持更新", Click::Check),
        (
            State::Available(m.clone()),
            "有新版本 v0.1.0 · abc1234 · 下载并安装",
            Click::Install,
        ),
        (
            State::Downloading {
                manifest: m.clone(),
                done: 50,
            },
            "正在下载新版本 25%",
            Click::Nothing,
        ),
        (
            State::DownloadFailed {
                manifest: m.clone(),
                why: "断线".into(),
            },
            "新版本没有下载成功：断线",
            Click::Install,
        ),
        (
            State::Opened(m),
            "已打开安装程序，按提示完成安装",
            Click::Install,
        ),
        (
            State::Failed("超时".into()),
            "连不上更新服务器：超时",
            Click::Check,
        ),
    ];
    for (state, label, click) in cases {
        assert_eq!(state.label(&ZH), label);
        assert_eq!(state.click(), click, "{state:?}");
        assert!(!state.label(&EN).is_empty() && !state.label(&EN).contains('{'));
    }
    assert_eq!(State::default(), State::Idle);
    let en = State::Available(manifest("abc1234", 5)).label(&EN);
    assert_eq!(en, "New version v0.1.0 · abc1234 · Download and install");
}

#[test]
fn the_notice_texts_are_in_both_languages() {
    for s in [&ZH, &EN] {
        for text in [
            s.update_notice,
            s.update_install,
            s.update_retry,
            s.update_downloading,
            s.update_download_failed,
            s.update_open_failed,
            s.update_err_size,
            s.update_err_hash,
            s.update_err_missing,
            s.update_err_busy,
            s.update_none,
            s.update_opened,
        ] {
            assert!(!text.is_empty());
        }
        assert!(s.update_notice.contains("{version}"));
    }
    assert_eq!(ZH.update_install, "下载并安装");
    assert_eq!(EN.update_install, "Download and install");
    assert_eq!(ZH.update_retry, "重试下载");
    assert_eq!(EN.update_retry, "Retry download");
}

#[test]
fn deciding_what_a_reply_means() {
    let newer = manifest("new1111", 2_000);
    let same_commit = manifest("old0000", 2_000);
    let older = manifest("zzz", 500);
    let available = Some(State::Available(newer.clone()));
    for user in [true, false] {
        assert_eq!(
            decide(Ok(Found::Newest(newer.clone())), user, &ours()),
            available
        );
        // 服务器说有，但按我们的规则并不新（同一个提交、时间更早）：当作最新
        for m in [&same_commit, &older] {
            assert_eq!(
                decide(Ok(Found::Newest(m.clone())), user, &ours()),
                Some(State::UpToDate("0.0.9".into()))
            );
        }
        assert_eq!(
            decide(Ok(Found::Nothing), user, &ours()),
            Some(State::UpToDate("0.0.9".into()))
        );
    }
    // 旧版服务器和失败：只有用户点的检查才显示，自动检查不打扰
    assert_eq!(
        decide(Ok(Found::Unsupported), true, &ours()),
        Some(State::NoUpdates)
    );
    assert_eq!(decide(Ok(Found::Unsupported), false, &ours()), None);
    assert_eq!(
        decide(Err("超时".into()), true, &ours()),
        Some(State::Failed("超时".into()))
    );
    assert_eq!(decide(Err("超时".into()), false, &ours()), None);
    // 不知道自己的提交时间：不提示
    let unknown = Ours {
        commit_time: 0,
        ..ours()
    };
    assert_eq!(
        decide(Ok(Found::Newest(newer)), true, &unknown),
        Some(State::UpToDate("0.0.9".into()))
    );
}

#[test]
fn download_errors_are_explained_in_the_ui_language() {
    let io = DownloadError::Io("磁盘满了".into());
    let net = DownloadError::Net(NetError::Protocol("断线"));
    let cases: [(DownloadError, &str); 6] = [
        (DownloadError::Missing, ZH.update_err_missing),
        (DownloadError::Busy, ZH.update_err_busy),
        (
            DownloadError::SizeMismatch {
                expected: 1,
                got: 2,
            },
            ZH.update_err_size,
        ),
        (DownloadError::HashMismatch, ZH.update_err_hash),
        (io, "磁盘满了"),
        (net, "对端违反协议：断线"),
    ];
    for (e, want) in &cases {
        let got = explain_download(e, &ZH);
        assert!(got.contains(want) || *want == got, "{e:?} -> {got}");
    }
    assert_eq!(
        explain_download(&DownloadError::HashMismatch, &EN),
        EN.update_err_hash
    );
}

#[test]
fn automatic_checks_wait_for_registration_and_the_schedule() {
    let t0 = Instant::now();
    let mut up = Updater::new(t0, ours());
    // 还没登记、也没过宽限期：不查；登记了就查
    assert!(!up.auto_due(t0, false, false));
    assert!(up.auto_due(t0, true, false));
    assert!(
        up.auto_due(t0 + REGISTER_GRACE, false, false),
        "宽限期过了，没登记也查"
    );
    // 会话中不查
    assert!(!up.auto_due(t0, true, true));
    // 查过以后 6 小时内不再查
    up.next_auto = Some(t0 + RECHECK);
    assert!(!up.auto_due(t0 + RECHECK - Duration::from_secs(1), true, false));
    assert!(up.auto_due(t0 + RECHECK, true, false));
    // 正在忙时不查
    let (_tx, rx) = channel::<Msg>();
    up.rx = Some(rx);
    assert!(up.busy());
    assert!(!up.auto_due(t0 + RECHECK, true, false));
}

#[test]
fn a_vanished_worker_ends_in_a_clear_state() {
    let t0 = Instant::now();
    // 检查线程没交结果就没了
    let mut up = Updater::new(t0, ours());
    let (tx, rx) = channel::<Msg>();
    up.rx = Some(rx);
    drop(tx);
    assert!(up.poll(t0, &ZH));
    assert_eq!(up.state, State::Failed(ZH.update_aborted.into()));
    assert!(!up.busy());
    // 下载线程没交结果就没了：可以重试
    let m = manifest("new1111", 2_000);
    let (tx, rx) = channel::<Msg>();
    up.rx = Some(rx);
    up.target = Some(m.clone());
    drop(tx);
    assert!(up.poll(t0, &ZH));
    assert_eq!(
        up.state,
        State::DownloadFailed {
            manifest: m,
            why: ZH.update_aborted.into()
        }
    );
    // 没有在忙时轮询什么都不变
    assert!(!up.poll(t0, &ZH));
}

#[test]
fn stray_messages_do_not_corrupt_the_state() {
    let t0 = Instant::now();
    let mut up = Updater::new(t0, ours());
    let (tx, rx) = channel::<Msg>();
    up.rx = Some(rx);
    // 不在下载时来的进度：忽略
    tx.send(Msg::Progress(5)).unwrap();
    assert!(!up.poll(t0, &ZH));
    assert_eq!(up.state, State::Idle);
    // 没有目标的下载结果
    tx.send(Msg::Downloaded(Ok(PathBuf::from("x")))).unwrap();
    assert!(up.poll(t0, &ZH));
    assert_eq!(up.state, State::Idle);
    let (tx, rx) = channel::<Msg>();
    up.rx = Some(rx);
    tx.send(Msg::Downloaded(Err("坏了".into()))).unwrap();
    assert!(up.poll(t0, &ZH));
    assert_eq!(up.state, State::Failed("坏了".into()));
    // 只能在有新版本、下载失败、已打开时开始下载
    let before = up.state.clone();
    let dummy = Job {
        data_dir: std::env::temp_dir(),
        server: Server {
            addr: std::net::SocketAddr::from(([127, 0, 0, 1], 9)).into(),
            pin: None,
        },
    };
    up.start_install(dummy.clone(), &ZH, repaint());
    assert_eq!(up.state, before);
    assert!(!up.busy());
    // 有新版本但后台正在做别的（自动检查还没回来）：不另起线程
    up.state = State::Available(manifest("new1111", 2_000));
    let (_tx, rx) = channel::<Msg>();
    up.rx = Some(rx);
    up.start_install(dummy, &ZH, repaint());
    assert!(matches!(up.state, State::Available(_)));
}

#[test]
fn an_unusable_data_directory_fails_cleanly() {
    // 数据目录是个文件：拿不到本机身份，查询和下载都直接失败，不 panic
    let tmp = Tmp::new("baddata");
    let file = tmp.0.join("file");
    std::fs::write(&file, b"x").unwrap();
    let job = Job {
        data_dir: file,
        server: Server {
            addr: std::net::SocketAddr::from(([127, 0, 0, 1], 9)).into(),
            pin: None,
        },
    };
    assert!(run_check(&job, &ours()).is_err());
    let r = run_download(&job, &manifest("abc", 5), &tmp.0.join("x"), &mut |_| {});
    assert!(matches!(r, Err(DownloadError::Net(_))), "{r:?}");
}

// ---- 真的连一个服务器 ----

static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn record_open(path: &Path) -> Result<(), String> {
    OPENED.lock().unwrap().push(path.to_path_buf());
    Ok(())
}

fn refuse_open(_: &Path) -> Result<(), String> {
    Err("没有程序能打开".into())
}

fn put(dir: &Path, commit: &str, time: u64, body: &[u8]) -> Manifest {
    std::fs::create_dir_all(dir).unwrap();
    let mut h = Hasher::new();
    h.update(body);
    let m = Manifest {
        sha256: h.finish_hex(),
        size: body.len() as u64,
        ..manifest(commit, time)
    };
    std::fs::write(dir.join(&m.file), body).unwrap();
    std::fs::write(
        dir.join(format!("{}{MANIFEST_SUFFIX}", m.file)),
        m.to_toml(),
    )
    .unwrap();
    m
}

fn start_server(
    updates: Option<&Path>,
) -> (
    Server,
    peerdesk_net::service::SignalService,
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
        let signal = peerdesk_net::service::SignalService::start(node, None);
        if let Some(dir) = updates {
            signal.serve_updates(dir.to_path_buf());
        }
        (server, signal)
    });
    (server, signal, rt)
}

fn wait(up: &mut Updater, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while up.busy() {
        up.poll(Instant::now(), &ZH);
        assert!(
            Instant::now() < deadline,
            "等待超时：{what}，状态 {:?}",
            up.state
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn updater_in(tmp: &Tmp) -> (Updater, Job) {
    let home = tmp.0.join("home");
    std::fs::create_dir_all(home.join("Downloads")).unwrap();
    let mut up = Updater::new(Instant::now(), ours());
    up.home = Some(home);
    up.opener = record_open;
    let job = Job {
        data_dir: tmp.0.join("data"),
        server: Server {
            addr: std::net::SocketAddr::from(([127, 0, 0, 1], 9)).into(),
            pin: None,
        },
    };
    (up, job)
}

#[test]
fn check_download_verify_and_open_against_a_real_server() {
    let tmp = Tmp::new("flow");
    let body: Vec<u8> = (0..300_000_u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let newest = put(
        &tmp.0.join("updates").join("2026-12-07"),
        "new1111",
        2_000,
        &body,
    );
    put(&tmp.0.join("updates"), "mid2222", 1_500, b"older package");
    let (server, _signal, _rt) = start_server(Some(&tmp.0.join("updates")));
    let (mut up, mut job) = updater_in(&tmp);
    job.server = server;

    // 用户点检查：先是“正在检查”，然后是“有新版本”
    up.start_check(Instant::now(), job.clone(), true, repaint());
    assert_eq!(up.state, State::Checking);
    wait(&mut up, "检查");
    assert_eq!(up.state, State::Available(newest.clone()));
    assert_eq!(up.state.click(), Click::Install);

    // 下载、核对、改名、打开
    up.start_install(job.clone(), &ZH, repaint());
    assert!(matches!(up.state, State::Downloading { .. }));
    // 下载时再点检查、再点安装都不起新线程
    up.start_check(Instant::now(), job.clone(), true, repaint());
    up.start_install(job.clone(), &ZH, repaint());
    wait(&mut up, "下载");
    assert_eq!(up.state, State::Opened(newest.clone()));
    let saved = tmp.0.join("home").join("Downloads").join(&newest.file);
    assert_eq!(std::fs::read(&saved).unwrap(), body);
    assert!(!saved
        .with_file_name(format!("{}.part", newest.file))
        .exists());
    assert!(OPENED.lock().unwrap().contains(&saved));

    // 再检查一次：自己就是最新的了（装好的程序提交号和时间等于服务器上的）
    let mut installed = ours();
    installed.commit = "new1111".into();
    installed.commit_time = 2_000;
    let mut up2 = Updater::new(Instant::now(), installed);
    up2.start_check(Instant::now(), job.clone(), true, repaint());
    wait(&mut up2, "再检查");
    assert_eq!(up2.state, State::UpToDate("0.0.9".into()));
}

#[test]
fn a_failed_download_is_explained_and_can_be_retried() {
    let tmp = Tmp::new("retry");
    let body = b"installer bytes for retry".to_vec();
    let good = put(&tmp.0.join("updates"), "new1111", 2_000, &body);
    let (server, _signal, _rt) = start_server(Some(&tmp.0.join("updates")));
    let (mut up, mut job) = updater_in(&tmp);
    job.server = server;
    let downloads = tmp.0.join("home").join("Downloads");

    // 清单里的 sha256 不对（比如服务器上的包被换了、传输出错）：失败，文件删掉，给出原因
    let lying = Manifest {
        sha256: "11".repeat(32),
        ..good.clone()
    };
    up.state = State::Available(lying.clone());
    up.start_install(job.clone(), &ZH, repaint());
    wait(&mut up, "下载（校验不符）");
    assert_eq!(
        up.state,
        State::DownloadFailed {
            manifest: lying.clone(),
            why: ZH.update_err_hash.into()
        }
    );
    assert_eq!(
        std::fs::read_dir(&downloads).unwrap().count(),
        0,
        "半成品和成品都不留"
    );
    assert_eq!(up.state.click(), Click::Install, "有重试");

    // 服务器上已经没有这个提交
    let gone = Manifest {
        commit: "gone000".into(),
        ..good.clone()
    };
    up.state = State::DownloadFailed {
        manifest: gone.clone(),
        why: String::new(),
    };
    up.start_install(job.clone(), &ZH, repaint());
    wait(&mut up, "下载（没有这个包）");
    assert_eq!(
        up.state,
        State::DownloadFailed {
            manifest: gone,
            why: ZH.update_err_missing.into()
        }
    );

    // 重试用对的清单：成功
    up.state = State::DownloadFailed {
        manifest: good.clone(),
        why: "x".into(),
    };
    up.start_install(job.clone(), &ZH, repaint());
    wait(&mut up, "重试");
    assert_eq!(up.state, State::Opened(good.clone()));
    // 再装一次（已经有同名文件）：覆盖
    up.start_install(job.clone(), &ZH, repaint());
    wait(&mut up, "再装一次");
    assert_eq!(up.state, State::Opened(good.clone()));

    // 下好了但打不开：说清楚文件在哪、为什么，可以重试
    up.opener = refuse_open;
    up.start_install(job.clone(), &ZH, repaint());
    wait(&mut up, "打不开");
    let State::DownloadFailed { why, .. } = &up.state else {
        panic!("{:?}", up.state);
    };
    assert!(
        why.contains(&good.file) && why.contains("没有程序能打开"),
        "{why}"
    );

    // 改名失败（要放的位置已经有一个同名的文件夹）：说明位置和原因，半成品不留
    let downloads_now = tmp.0.join("home").join("Downloads");
    std::fs::remove_file(downloads_now.join(&good.file)).unwrap();
    std::fs::create_dir_all(downloads_now.join(&good.file).join("sub")).unwrap();
    up.opener = record_open;
    up.state = State::Available(good.clone());
    up.start_install(job.clone(), &ZH, repaint());
    wait(&mut up, "改名失败");
    let State::DownloadFailed { why, .. } = &up.state else {
        panic!("{:?}", up.state);
    };
    assert!(why.contains(&good.file), "{why}");
    assert!(!downloads_now.join(format!("{}.part", good.file)).exists());
    std::fs::remove_dir_all(downloads_now.join(&good.file)).unwrap();

    // 没地方存（“下载”文件夹被换成了一个文件）
    up.opener = record_open;
    let blocked = tmp.0.join("blocked-home");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("Downloads"), b"file").unwrap();
    up.home = Some(blocked);
    up.state = State::Available(good);
    up.start_install(job, &ZH, repaint());
    wait(&mut up, "没地方存");
    // 退回临时目录，照样能下
    assert!(matches!(up.state, State::Opened(_)), "{:?}", up.state);
}

#[test]
fn automatic_checks_stay_quiet_but_clicks_report_problems() {
    let tmp = Tmp::new("quiet");
    // 连不上的服务器
    let socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let dead = Server {
        addr: socket.local_addr().unwrap().into(),
        pin: None,
    };
    drop(socket);
    let (mut up, mut job) = updater_in(&tmp);
    job.server = dead;
    let t0 = Instant::now();
    up.start_check(t0, job.clone(), false, repaint());
    assert_eq!(up.state, State::Idle, "自动检查不改界面");
    wait(&mut up, "自动检查（连不上）");
    assert_eq!(up.state, State::Idle);
    let at = up.next_auto.unwrap();
    assert!(at < t0 + RECHECK, "失败后几分钟就再试，不等 6 小时");
    // 用户自己点的检查失败：原因写在菜单里（连不上要等 8 秒才失败，这里直接送一条失败结果）
    let (tx, rx) = channel::<Msg>();
    up.rx = Some(rx);
    up.user_check = true;
    tx.send(Msg::Checked(Err("连不上".into()))).unwrap();
    assert!(up.poll(Instant::now(), &ZH));
    assert_eq!(up.state, State::Failed("连不上".into()));

    // 旧版服务器不认识更新请求：自动检查静默，手动检查说“不支持更新”
    let old = {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(async {
            let id = Identity::generate().unwrap();
            let node = Arc::new(
                Node::bind(([127, 0, 0, 1], 0).into(), &id, &Policy::recommended()).unwrap(),
            );
            let server = Server {
                addr: node.local_addr().unwrap().into(),
                pin: Some(id.fingerprint()),
            };
            tokio::spawn(async move {
                while let Some(Ok(link)) = node.accept().await {
                    tokio::spawn(async move {
                        if let Ok((_send, mut recv)) = link.accept_stream().await {
                            let mut kind = [0_u8; 1];
                            let _ = recv.read_exact(&mut kind).await;
                        }
                        drop(link);
                    });
                }
            });
            server
        });
        (server, rt)
    };
    job.server = old.0;
    let mut quiet = Updater::new(Instant::now(), ours());
    quiet.start_check(Instant::now(), job.clone(), false, repaint());
    wait(&mut quiet, "自动检查（旧服务器）");
    assert_eq!(quiet.state, State::Idle);
    quiet.start_check(Instant::now(), job, true, repaint());
    wait(&mut quiet, "手动检查（旧服务器）");
    assert_eq!(quiet.state, State::NoUpdates);
}

#[test]
fn a_server_without_updates_says_up_to_date() {
    let tmp = Tmp::new("empty");
    let (server, _signal, _rt) = start_server(None);
    let (mut up, mut job) = updater_in(&tmp);
    job.server = server;
    up.start_check(Instant::now(), job, false, repaint());
    wait(&mut up, "空服务器");
    assert_eq!(up.state, State::UpToDate("0.0.9".into()));
}

#[test]
fn popup_waits_for_idle_and_stays_dismissed_for_the_same_package() {
    let mut updater = Updater::new(Instant::now(), ours());
    assert!(updater.prompt(false).is_none());
    let package = manifest("aaa1234", 2000);
    updater.state = State::Available(package.clone());
    assert!(updater.prompt(true).is_none());
    assert_eq!(updater.prompt(false), Some(&package));
    updater.dismiss_prompt();
    assert!(updater.prompt(false).is_none());
    assert_eq!(updater.state.click(), Click::Install);
    updater.state = State::Checking;
    updater.dismiss_prompt();
    updater.state = State::Available(package);
    assert!(updater.prompt(false).is_none());
    let mut next = manifest("bbb1234", 3000);
    next.sha256 = "01".repeat(32);
    updater.state = State::Available(next.clone());
    assert_eq!(updater.prompt(false), Some(&next));
}
