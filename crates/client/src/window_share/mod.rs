//! 仅在本地授权后启动的单窗口直连。没有平台屏幕、输入、音频或文件执行器。
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::process::{Child, Command, Stdio};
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
) -> Result<Capture, NetError> {
    let mut child = Capture(
        Command::new("/usr/bin/python3")
            .args([
                "-I",
                "-c",
                include_str!("portal.py"),
                &WIDTH.to_string(),
                &HEIGHT.to_string(),
            ])
            .env_remove("PEERDESK_PASSWORD")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| NetError::Io(format!("无法启动窗口采集：{e}")))?,
    );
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
    Ok(child)
}

fn options(identity: &Identity, policy: &Policy) -> HostOptions {
    // 先强制比对 QUIC 客户端证书，之后无需再交换密码。
    let mut config = remote::session(identity, policy, Auth::Open);
    config.caps = Caps::H264
        .with(Caps::TRANSPORT_CC)
        .with(Caps::FEC_RS)
        .with(Caps::VIEW_SIZE);
    let mut opts = HostOptions::new(config, 30, Default::default());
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

async fn serve(
    addr: SocketAddr,
    viewer: Fingerprint,
    source: Window,
    out: &mut dyn Write,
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
    let link = accept_viewer(&node, viewer).await?;
    let admission = host::admit(link, options(&identity, &policy), |purpose| async move {
        if purpose == Purpose::PICTURE {
            Ok(source)
        } else {
            Err("只允许观看窗口".into())
        }
    })
    .await?;
    match admission {
        Admission::Refused(reason) => Err(NetError::Connect(reason)),
        Admission::Accepted(session, source) => {
            let report = session
                .serve_picture(Box::new(source), Box::new(Discard))
                .await?;
            let _ = writeln!(out, "共享结束，已发送 {} 帧", report.frames_sent);
            Ok(())
        }
    }
}

async fn share(addr: SocketAddr, viewer: Fingerprint, out: &mut dyn Write) -> Result<(), NetError> {
    let _ = writeln!(
        out,
        "请选择一个窗口，仅供 {} 观看。窗口内的所有内容均可被录制。按 Ctrl+C 停止。",
        to_hex(&viewer)
    );
    let _ = out.flush();
    let (tx, mut rx) = watch::channel(None);
    let (done, stopped) = oneshot::channel();
    let _capture = start(tx, done)?;
    tokio::time::timeout(Duration::from_secs(120), rx.changed())
        .await
        .map_err(|_| NetError::Timeout("等待窗口授权和首帧"))?
        .map_err(|_| NetError::Io("没有取得单窗口画面，请检查门户授权和 GStreamer 依赖".into()))?;
    tokio::select! {
        biased;
        _ = stopped => Err(NetError::Io("窗口采集已结束，停止共享".into())),
        result = serve(addr, viewer, Window(rx), out) => result,
    }
}

pub(crate) fn run(args: &[String], out: &mut dyn Write) -> u8 {
    if args == ["--viewer-id"] {
        return match Identity::load_or_create(&crate::data_dir()) {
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
    match remote::runtime().and_then(|rt| rt.block_on(share(addr, viewer, out))) {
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

    #[test]
    fn no_desktop_services() {
        let opts = options(&Identity::generate().unwrap(), &Policy::recommended());
        let p = opts.permissions;
        assert!(!(p.input || p.files || p.terminal || p.clipboard || p.audio));
        assert!(!opts.session.caps.has(Caps::FILE_BROWSE));
        assert!(opts.power.is_none() && opts.clipboard.is_none() && opts.audio.is_none());
        assert!(opts.record.is_none() && opts.name.is_empty());
    }
}
