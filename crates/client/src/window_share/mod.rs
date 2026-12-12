//! 仅在本地授权后启动的单窗口直连。没有平台屏幕、输入、音频或文件执行器。
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::Frame;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::{Caps, Purpose};
use peerdesk_core::screen::Screen;
use peerdesk_net::host::{self, Admission, HostOptions, InputSink, Permissions, ScreenSource};
use peerdesk_net::identity::{parse_hex, to_hex};
use peerdesk_net::{Fingerprint, Identity, Link, NetError, Node};
use tokio::sync::{oneshot, watch};

use crate::{remote, usage_error, EXIT_FAILED, EXIT_OK};

const WIDTH: u16 = 1280;
const HEIGHT: u16 = 720;

struct Window(watch::Receiver<Option<Frame>>);

impl ScreenSource for Window {
    fn frame(&mut self) -> Option<Frame> {
        self.0.has_changed().ok()?;
        self.0.borrow_and_update().clone()
    }
}

struct Discard;
impl InputSink for Discard {
    fn inject(&mut self, _: &InputEvent) {}
}

struct Capture(Child);

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn read_frame(reader: &mut impl Read, width: u16, height: u16) -> Option<Frame> {
    let mut buf = vec![0; usize::from(width) * usize::from(height) * 4];
    reader.read_exact(&mut buf).ok()?;
    // 透明元素的背面不传。像素必须完全不透明才保留颜色。
    let pixels = buf
        .chunks_exact(4)
        .map(|rgba| match rgba {
            [r, g, b, 255] => u32::from_be_bytes([0, *r, *g, *b]),
            _ => 0,
        })
        .collect();
    Screen::from_pixels(width, height, pixels)
        .ok()
        .map(Frame::rgb)
}

fn start(
    tx: watch::Sender<Option<Frame>>,
    stopped: oneshot::Sender<()>,
    viewer: Fingerprint,
    portal: &'static str,
) -> Result<(Capture, ChildStdin), NetError> {
    let mut child = Capture(
        Command::new("/usr/bin/python3")
            .args(["-I", "-c", portal, &WIDTH.to_string(), &HEIGHT.to_string()])
            .env_remove("PEERDESK_PASSWORD")
            .env("GDK_BACKEND", "wayland")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| NetError::Io(format!("无法启动窗口采集：{e}")))?,
    );
    // 仅通过私有管道把本次唯一观看设备指纹交给本机确认框。
    let mut status = child
        .0
        .stdin
        .take()
        .ok_or_else(|| NetError::Io("无法显示共享状态".into()))?;
    writeln!(status, "{}", to_hex(&viewer)).map_err(|e| NetError::Io(e.to_string()))?;
    let mut reader = child
        .0
        .stdout
        .take()
        .ok_or_else(|| NetError::Io("没有采集管道".into()))?;
    std::thread::Builder::new()
        .name("window".into())
        .spawn(move || {
            while let Some(frame) = read_frame(&mut reader, WIDTH, HEIGHT) {
                if tx.send(Some(frame)).is_err() {
                    break;
                }
            }
            drop(tx);
            let _ = stopped.send(());
        })
        .map_err(|e| NetError::Io(e.to_string()))?;
    Ok((child, status))
}

fn options(identity: &Identity, policy: &Policy) -> HostOptions {
    // 先强制比对 QUIC 客户端证书，之后无需再交换密码。
    let mut config = remote::session(identity, policy, Auth::Open);
    config.caps = Caps::H264
        .with(Caps::TRANSPORT_CC)
        .with(Caps::FEC_RS)
        .with(Caps::VIEW_SIZE);
    let mut opts = HostOptions::new(config, 30, Default::default());
    opts.view_only = true;
    opts.permissions = Permissions {
        input: false,
        files: false,
        clipboard: false,
        audio: false,
        terminal: false,
    };
    opts
}

async fn accept_viewer(node: &Node, viewer: Fingerprint) -> Result<Link, NetError> {
    let link = tokio::time::timeout(Duration::from_secs(120), node.accept())
        .await
        .map_err(|_| NetError::Timeout("等待指定的观看设备"))?
        .ok_or_else(|| NetError::Closed("监听已关闭".into()))??;
    if link.peer_fingerprint() != &viewer {
        link.close("unauthorized");
        return Err(NetError::Connect("观看设备指纹不符，已停止共享".into()));
    }
    Ok(link)
}

async fn admit_window(
    link: Link,
    opts: HostOptions,
    source: Window,
) -> Result<Admission<Window>, NetError> {
    // admit 已经校验原始 Hello 并改成被控端决定的用途，拒绝未受限的画面。
    host::admit(link, opts, |purpose| async move {
        if purpose == Purpose::VIEW_ONLY {
            Ok(source)
        } else {
            Err("只允许观看窗口".into())
        }
    })
    .await
}

async fn watch_once(
    node: &Node,
    viewer: Fingerprint,
    opts: HostOptions,
    source: Window,
    status: &mut impl Write,
) -> Result<u32, NetError> {
    let link = accept_viewer(node, viewer).await?;
    let admission = admit_window(link, opts, source).await?;
    match admission {
        Admission::Refused(reason) => Err(NetError::Connect(reason)),
        Admission::Accepted(session, source) => {
            status
                .write_all(b"+")
                .map_err(|_| NetError::Io("本机共享状态窗口已关闭".into()))?;
            let report = session
                .serve_picture(Box::new(source), Box::new(Discard))
                .await?;
            Ok(report.frames_sent)
        }
    }
}

async fn supervise(
    node: &Node,
    stopped: oneshot::Receiver<()>,
    session: impl std::future::Future<Output = Result<u32, NetError>>,
) -> Result<u32, NetError> {
    let result = tokio::select! {
        biased;
        _ = stopped => Err(NetError::Io("窗口共享已停止，连接已关闭".into())),
        result = session => result,
    };
    // 即使在等待 Hello 或画面静止时停止，也要通知对端；取消 Future 不保证关闭仍被任务持有的连接。
    node.close();
    let _ = tokio::time::timeout(Duration::from_millis(500), node.wait_idle()).await;
    result
}

async fn serve(
    addr: SocketAddr,
    viewer: Fingerprint,
    source: Window,
    out: &mut dyn Write,
    stopped: oneshot::Receiver<()>,
    status: &mut impl Write,
) -> Result<(), NetError> {
    let identity = Identity::generate()?;
    let policy = Policy::recommended();
    let node = Node::bind(addr, &identity, &policy)?;
    let _ = writeln!(
        out,
        "单窗口只读监听 {}，两分钟内连接。临时指纹 {}",
        node.local_addr()?,
        to_hex(&identity.fingerprint())
    );
    let _ = out.flush();
    let session = watch_once(&node, viewer, options(&identity, &policy), source, status);
    let frames = supervise(&node, stopped, session).await?;
    let _ = writeln!(out, "共享结束，已发送 {frames} 帧");
    Ok(())
}

async fn share(
    addr: SocketAddr,
    viewer: Fingerprint,
    out: &mut dyn Write,
    portal: &'static str,
) -> Result<(), NetError> {
    let _ = writeln!(
        out,
        "请在系统中选择一个窗口，再确认允许 {} 观看。点击停止共享或按 Ctrl+C 结束。",
        to_hex(&viewer)
    );
    let _ = out.flush();
    let (tx, mut rx) = watch::channel(None);
    let (done, stopped) = oneshot::channel();
    let (_capture, mut status) = start(tx, done, viewer, portal)?;
    tokio::time::timeout(Duration::from_secs(120), rx.changed())
        .await
        .map_err(|_| NetError::Timeout("等待窗口授权和首帧"))?
        .map_err(|_| NetError::Io("没有取得单窗口画面，请检查门户授权和 GStreamer 依赖".into()))?;
    serve(addr, viewer, Window(rx), out, stopped, &mut status).await
}

pub(crate) fn run(args: &[String], out: &mut dyn Write) -> u8 {
    run_with(args, out, crate::data_dir, include_str!("portal.py"))
}

// 生产入口固定使用内嵌门户，不接受命令行或环境变量指定脚本。
fn run_with(
    args: &[String],
    out: &mut dyn Write,
    data_dir: impl FnOnce() -> std::path::PathBuf,
    portal: &'static str,
) -> u8 {
    if args == ["--viewer-id"] {
        return match Identity::load_or_create(&data_dir()) {
            Ok(identity) => {
                let _ = writeln!(out, "{}", to_hex(&identity.fingerprint()));
                EXIT_OK
            }
            Err(error) => {
                let _ = writeln!(out, "无法读取观看设备身份：{error}");
                EXIT_FAILED
            }
        };
    }
    let [listen, trust] = args else {
        return usage_error(
            out,
            "share-window 需要监听地址:端口和唯一观看设备的证书指纹",
        );
    };
    let (Ok(addr), Ok(viewer)) = (listen.parse(), parse_hex(trust)) else {
        return usage_error(out, "请提供有效的监听地址和 64 位十六进制观看设备指纹");
    };
    match remote::runtime().and_then(|rt| rt.block_on(share(addr, viewer, out, portal))) {
        Ok(()) => EXIT_OK,
        Err(e) => {
            let _ = writeln!(out, "无法共享窗口：{e}");
            EXIT_FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_send_transparent_or_partial_pixels() {
        let mut data: &[u8] = &[1, 2, 3, 255, 4, 5, 6, 0, 7, 8, 9, 254, 10];
        let frame = read_frame(&mut data, 3, 1).unwrap();
        assert_eq!(frame.to_screen().unwrap().pixels(), &[0x010203, 0, 0]);
        assert!(read_frame(&mut data, 1, 1).is_none());
        let (tx, rx) = watch::channel(Some(frame));
        let mut window = Window(rx);
        assert!(window.frame().is_some());
        drop(tx);
        assert!(window.frame().is_none());
    }

    #[test]
    fn refuse_open_or_ambiguous_viewers_before_capture() {
        for args in [
            vec![],
            vec!["--open"],
            vec!["127.0.0.1:0", "--open"],
            vec!["127.0.0.1:0", "a", "b"],
        ] {
            let args = args.into_iter().map(String::from).collect::<Vec<_>>();
            assert_eq!(run(&args, &mut Vec::new()), crate::EXIT_USAGE);
        }
    }

    #[tokio::test]
    async fn only_the_pinned_client_certificate_is_accepted() {
        let local = SocketAddr::from(([127, 0, 0, 1], 0));
        let policy = Policy::recommended();
        let host = Identity::generate().unwrap();
        let viewer = Identity::generate().unwrap();
        let server = Node::bind(local, &host, &policy).unwrap();
        let client = Node::bind(local, &viewer, &policy).unwrap();
        let pin = host.fingerprint();
        for expected in [
            Identity::generate().unwrap().fingerprint(),
            viewer.fingerprint(),
        ] {
            let (attempt, accepted) = tokio::join!(
                client.connect(server.local_addr().unwrap(), Some(&pin)),
                accept_viewer(&server, expected)
            );
            if expected == viewer.fingerprint() {
                assert!(attempt.is_ok() && accepted.is_ok());
            } else {
                assert!(matches!(accepted, Err(NetError::Connect(_))));
            }
        }
    }

    #[tokio::test]
    async fn pinned_viewer_gets_only_view_and_disconnects_on_stop_while_static() {
        use peerdesk_core::crypto::Suite;
        use peerdesk_core::proto::{Channel, Control, VERSION};
        use peerdesk_net::stream::{read_control, write_control, write_kind, StreamKind};

        let local = SocketAddr::from(([127, 0, 0, 1], 0));
        let policy = Policy::recommended();
        let host = Identity::generate().unwrap();
        let viewer = Identity::generate().unwrap();
        let server = Node::bind(local, &host, &policy).unwrap();
        let client = Node::bind(local, &viewer, &policy).unwrap();
        let (_held, rx) = watch::channel(Some(Frame::rgb(Screen::new(320, 180, 0x123456))));
        let (stop, stopped) = oneshot::channel();
        let mut status = Vec::new();
        let session = watch_once(
            &server,
            viewer.fingerprint(),
            options(&host, &policy),
            Window(rx),
            &mut status,
        );
        let receive = async {
            let link = client
                .connect(server.local_addr().unwrap(), Some(&host.fingerprint()))
                .await
                .unwrap();
            let (mut send, mut recv) = link.open_stream().await.unwrap();
            write_kind(&mut send, StreamKind::Control).await.unwrap();
            let hello = Control::Hello {
                version: VERSION,
                device_id: viewer.device_id(),
                caps: Caps::TRANSPORT_CC.with(Caps::FILE_BROWSE),
                region: String::new(),
                suites: vec![Suite::Aes256Gcm],
                purpose: Purpose::PICTURE,
            };
            write_control(&mut send, &hello).await.unwrap();
            assert!(matches!(read_control(&mut recv).await.unwrap(),
                Control::Accept { purpose: Purpose::VIEW_ONLY, caps, .. } if !caps.has(Caps::FILE_BROWSE)));
            while link.recv().await.unwrap().0.channel != Channel::Video {}
            stop.send(()).unwrap();
            let _ = link.closed().await;
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(supervise(&server, stopped, session), receive)
        })
        .await
        .unwrap();
        assert!(matches!(result, Err(NetError::Io(_))));
        assert_eq!(status, b"+");
    }

    #[test]
    fn no_desktop_services() {
        let opts = options(&Identity::generate().unwrap(), &Policy::recommended());
        assert!(opts.view_only, "必须协商仅观看协议");
        let p = opts.permissions;
        assert!(!(p.input || p.files || p.terminal || p.clipboard || p.audio));
        assert!(!opts.session.caps.has(Caps::FILE_BROWSE));
        assert!(opts.power.is_none() && opts.clipboard.is_none() && opts.audio.is_none());
        assert!(opts.record.is_none() && opts.name.is_empty());
    }
}

#[cfg(test)]
mod offline;
