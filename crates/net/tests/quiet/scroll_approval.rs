//! 授权只针对指定用途及一条 View 流。这里的操作回调永远不接触平台。
use super::*;
use peerdesk_core::changes::Rect;
use peerdesk_net::scroll::{self, Approval, Direction, Step};
use peerdesk_net::stream::write_kind;

fn step() -> Step {
    Step::new((1280, 720), Rect::new(10, 20, 32, 32), Direction::Down).unwrap()
}

fn secured(id: &Identity) -> SessionConfig {
    let mut cfg = config(id);
    cfg.auth = Auth::Password("authorized".into());
    cfg
}

#[tokio::test]
async fn a_scroll_grant_does_not_authorize_a_picture_or_another_stream() {
    for requested in [Purpose::PICTURE, Purpose::SCROLL] {
        let rig = rig().await;
        let opts = HostOptions::new(secured(&rig.host_id), 30, PathBuf::new());
        let grant = Approval::new(step(), [7; 32], || panic!("用途或流类型不符，不可执行"));
        assert_eq!(format!("{grant:?}"), "Approval { .. }");
        let host = scroll::serve(rig.host_link, opts, rig.ctrl_id.fingerprint(), grant);
        let client = async {
            let link = rig.ctrl_link;
            let mut cfg = secured(&rig.ctrl_id);
            cfg.binding = link.channel_binding().unwrap();
            let mut session = Session::controller(cfg, TraceId(1));
            session.set_purpose(requested);
            let mut trace = Tracer::new(32);
            let (mut tx, mut rx) = link.open_stream().await.unwrap();
            write_kind(&mut tx, StreamKind::Control).await.unwrap();
            let hello = session.hello(link.now(), &mut trace).unwrap();
            write_control(&mut tx, &hello).await.unwrap();
            if requested == Purpose::PICTURE {
                assert!(read_control(&mut rx).await.is_err());
                return;
            }
            while !matches!(session.state(), State::Established { .. }) {
                let incoming = read_control(&mut rx).await.unwrap();
                for reply in session
                    .on_control(link.now(), &incoming, &mut trace)
                    .unwrap()
                {
                    write_control(&mut tx, &reply).await.unwrap();
                }
            }
            assert_eq!(session.peer_purpose(), Purpose::SCROLL);
            let (mut wrong, mut answer) = link.open_stream().await.unwrap();
            write_kind(&mut wrong, StreamKind::File).await.unwrap();
            assert!(answer.read_exact(&mut [0]).await.is_err());
        };
        let (result, ()) = tokio::join!(host, client);
        assert!(matches!(result, Err(NetError::Protocol(_))));
    }
}

#[tokio::test]
async fn scroll_request_requires_the_pinned_host_and_a_security_password() {
    for wrong_pin in [true, false] {
        let rig = rig().await;
        let mut cfg = secured(&rig.ctrl_id);
        let pin = if wrong_pin {
            rig.ctrl_id.fingerprint()
        } else {
            cfg.auth = Auth::Password("short".into());
            rig.host_id.fingerprint()
        };
        let request = scroll::request(rig.ctrl_link, cfg, pin, step(), None);
        let result = tokio::time::timeout(Duration::from_secs(2), request)
            .await
            .unwrap();
        assert!(matches!(result, Err(NetError::Protocol(_))));
    }
}
