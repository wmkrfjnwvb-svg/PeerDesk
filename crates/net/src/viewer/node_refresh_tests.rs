//! 信令服务器故意压住节点列表，观察已经直连的两端何时能开始画面会话。
#![allow(clippy::unwrap_used)]
use super::*;
use crate::stream::{read_control, read_kind, read_signal, write_signal, StreamKind};
use peerdesk_core::proto::Control;
use peerdesk_core::signal::{Nat, PunchInfo, SignalMsg};

struct Env {
    dir: std::path::PathBuf,
    connected: AtomicBool,
}

struct Sink;

impl ScreenSink for Sink {
    fn present(&mut self, _: &peerdesk_core::frame::Picture) {}
}

impl ViewEnv for Env {
    fn event(&self, event: ViewEvent) {
        if matches!(event, ViewEvent::Connected { .. }) {
            self.connected.store(true, Ordering::Relaxed);
        }
    }

    fn sink(&self) -> Box<dyn ScreenSink> {
        Box::new(Sink)
    }
    fn session(&self, id: &Identity, policy: &Policy, auth: Auth) -> SessionConfig {
        SessionConfig {
            device_id: id.device_id(),
            region: "test".into(),
            caps: Caps(0),
            policy: policy.clone(),
            auth,
            binding: Vec::new(),
        }
    }
    fn clipboard(&self) -> Option<ClipboardHandle> {
        None
    }
    fn audio(&self) -> Option<AudioOut> {
        None
    }
    fn view(&self) -> Option<watch::Receiver<(u16, u16)>> {
        None
    }
    fn on_link(&self) -> Option<LinkHook> {
        None
    }
    fn record(&self) -> Option<RecordSetup> {
        None
    }
    fn data_dir(&self) -> &Path {
        &self.dir
    }
}

async fn request(server: &Node) -> (crate::Link, quinn::SendStream, SignalMsg) {
    let link = server.accept().await.unwrap().unwrap();
    let (send, mut recv) = link.accept_stream().await.unwrap();
    assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Signal);
    let msg = read_signal(&mut recv).await.unwrap();
    (link, send, msg)
}

#[derive(Debug, Clone, Copy)]
enum Reply {
    Update,
    Empty,
    Wrong,
    Silent,
}

#[tokio::test]
async fn node_refresh_is_independent_of_the_picture_handshake() {
    for reply in [Reply::Update, Reply::Empty, Reply::Wrong, Reply::Silent] {
        tokio::time::timeout(Duration::from_secs(4), run(reply))
            .await
            .unwrap();
    }
}

async fn run(reply: Reply) {
    let any = ([127, 0, 0, 1], 0).into();
    let policy = Policy::recommended();
    let id = Identity::generate().unwrap();
    let ctrl = Node::bind(any, &id, &policy).unwrap();
    let host = Node::bind(any, &Identity::generate().unwrap(), &policy).unwrap();
    let signal = Node::bind(any, &Identity::generate().unwrap(), &policy).unwrap();
    let server = Server {
        addr: signal.local_addr().unwrap().into(),
        pin: Some(*signal.fingerprint()),
    };
    let target = ViewTarget::Device {
        server,
        device: Lookup::Device(*host.fingerprint()),
        policy: PathPolicy::DirectOnly,
        account: String::new(),
    };
    let nonce = [23; 16];
    let _sub = host.subscribe(nonce);
    let dir = std::env::temp_dir().join(format!("peerdesk-node-{}-{reply:?}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = Server {
        addr: any.into(),
        pin: Some([8; 32]),
    };
    save_nodes(&dir, &[old]).unwrap();
    let env = Arc::new(Env {
        dir,
        connected: AtomicBool::new(false),
    });
    let (_tx, input) = mpsc::channel(1);
    let session = drive(&ctrl, &id, &policy, target, Auth::Open, env.clone(), input);
    tokio::pin!(session);
    let simulated = async {
        let (_lookup, mut send, intro) = request(&signal).await;
        assert!(matches!(intro, SignalMsg::Connect { .. }));
        write_signal(
            &mut send,
            &SignalMsg::Peer {
                device: *host.fingerprint(),
                addr: host.local_addr().unwrap(),
                locals: vec![],
                you: ctrl.local_addr().unwrap(),
                punch: PunchInfo {
                    nonce,
                    me: Nat::Easy,
                    peer: Nat::Easy,
                },
                relay: None,
                note: String::new(),
            },
        )
        .await
        .unwrap();
        let peer = host.accept().await.unwrap().unwrap();
        let accepted = Instant::now();
        let hello = async {
            let (send, mut recv) = peer.accept_stream().await.unwrap();
            assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Control);
            assert!(matches!(
                read_control(&mut recv).await.unwrap(),
                Control::Hello { .. }
            ));
            (accepted.elapsed(), send, recv)
        };
        let delayed = async {
            let (refresh, mut reply_tx, query) = request(&signal).await;
            assert_eq!(query, SignalMsg::Nodes);
            tokio::time::sleep(Duration::from_millis(350)).await;
            let connected = env.connected.load(Ordering::Relaxed);
            let released = accepted.elapsed();
            let nodes = match reply {
                Reply::Update => {
                    vec![(server.addr.socket().unwrap(), *signal.fingerprint(), false)]
                }
                Reply::Empty | Reply::Wrong => vec![],
                Reply::Silent => return (refresh, connected, released),
            };
            let msg = if matches!(reply, Reply::Wrong) {
                SignalMsg::NotFound
            } else {
                SignalMsg::NodeList { nodes, features: 0 }
            };
            write_signal(&mut reply_tx, &msg).await.unwrap();
            refresh.closed().await;
            (refresh, connected, released)
        };
        let ((elapsed, _send, _recv), (refresh, connected, released)) =
            tokio::join!(hello, delayed);
        assert!(
            connected && elapsed < released,
            "{reply:?}，读取 Hello {elapsed:?}，放行节点列表 {released:?}，此前已通知连接 {connected}"
        );
        peer.close("test complete");
        refresh
    };
    let refresh = tokio::select! {
        refresh = simulated => Some(refresh),
        _ = &mut session => None,
    }
    .unwrap();
    assert!(session.await.is_err(), "测试对端提前关闭握手");
    // 服务端一直不回时，结束会话也应关闭在途查询。
    tokio::time::timeout(Duration::from_secs(1), refresh.closed())
        .await
        .unwrap();
    // 无论响应是否有效，都只查询一次。
    assert!(
        tokio::time::timeout(Duration::from_millis(50), signal.accept())
            .await
            .is_err()
    );
    let expected = if matches!(reply, Reply::Update) {
        server
    } else {
        old
    };
    assert_eq!(load_nodes(&env.dir), vec![expected]);
    std::fs::remove_file(env.dir.join(NODES_FILE)).unwrap();
    std::fs::remove_dir(&env.dir).unwrap();
}
