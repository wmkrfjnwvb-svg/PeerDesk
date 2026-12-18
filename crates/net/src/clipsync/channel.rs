//! 画面上只有绑定和单字节唤醒。剪贴板数据流和每次文件传输的 Browse 流
//! 复用同一个已认证的 FILES 会话。关闭画面即撤回绑定，文件管理可继续工作。
use super::{blocking, negotiated, ClipNote, Side, SystemClipboard, POLL};
use crate::side::{SideGate, VideoShare};
use crate::stream::{write_kind, StreamKind};
use crate::{Link, NetError};
use peerdesk_core::clipboard::Limits;
use peerdesk_core::proto::Caps;
use quinn::{RecvStream, SendStream};
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;

const MAGIC: &[u8; 4] = b"PDC2";
const WAIT: Duration = Duration::from_secs(30);
type Ticket = [u8; 32];
type Peer = [u8; 32];

fn closed(e: impl std::fmt::Display) -> NetError {
    NetError::Closed(e.to_string())
}

struct Request {
    peer: Peer,
    picture: [u8; 16],
    reply: Mutex<Option<oneshot::Sender<Arc<Link>>>>,
}

/// 会话级文件连接请求。没有文件名或进度，不能作为显示传输窗口的依据。
#[derive(Clone)]
pub struct ClipboardChannel(Arc<Request>);

impl std::fmt::Debug for ClipboardChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardChannel")
            .field("waiting", &self.waiting())
            .finish()
    }
}
impl PartialEq for ClipboardChannel {
    fn eq(&self, rhs: &Self) -> bool {
        Arc::ptr_eq(&self.0, &rhs.0)
    }
}
impl Eq for ClipboardChannel {}

impl ClipboardChannel {
    fn new(picture: &Link) -> Result<(Self, oneshot::Receiver<Arc<Link>>), NetError> {
        let (tx, rx) = oneshot::channel();
        Ok((
            Self(Arc::new(Request {
                peer: *picture.peer_fingerprint(),
                picture: picture.session_id()?,
                reply: Mutex::new(Some(tx)),
            })),
            rx,
        ))
    }
    /// 取消、过期或已经绑定的请求不能复用。
    #[must_use]
    pub fn waiting(&self) -> bool {
        self.0
            .reply
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|tx| !tx.is_closed())
    }
    /// 名称仅用于界面查找。连接必须同一设备、不同于画面、仍然可用。
    pub fn attach(&self, files: Arc<Link>) -> bool {
        if files.peer_fingerprint() != &self.0.peer
            || !files.session_id().is_ok_and(|id| id != self.0.picture)
            || files.is_closed()
        {
            return false;
        }
        self.0
            .reply
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .is_some_and(|tx| tx.send(files).is_ok())
    }
    /// 用户切换到仅观看或退出时取消尚未拿到的连接。
    pub fn cancel(&self) {
        let _ = self
            .0
            .reply
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

struct Data {
    link: Arc<Link>,
    send: SendStream,
    recv: RecvStream,
    files: bool,
}

type Registry = BTreeMap<(Peer, Ticket), oneshot::Sender<Data>>;
static PENDING: Mutex<Registry> = Mutex::new(BTreeMap::new());

// 只在画面已认证且允许剪贴板时签发。凭证不写日志，每轮只允许一个同身份文件流领取。
struct Pending(Peer, Ticket);
impl Pending {
    fn register(peer: Peer) -> Result<(Self, oneshot::Receiver<Data>), NetError> {
        let mut ticket = [0; 32];
        SystemRandom::new()
            .fill(&mut ticket)
            .map_err(|_| NetError::Io("无法生成剪贴板绑定".into()))?;
        let (tx, rx) = oneshot::channel();
        PENDING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((peer, ticket), tx);
        Ok((Self(peer, ticket), rx))
    }

    fn claim(peer: Peer, ticket: Ticket) -> Result<oneshot::Sender<Data>, NetError> {
        PENDING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(peer, ticket))
            .ok_or(NetError::Protocol("剪贴板绑定无效或已经过期"))
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        let _ = PENDING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(self.0, self.1));
    }
}

/// 在认证后的 FILES 会话接收流。单独打开文件管理不会创建或访问系统剪贴板。
pub(crate) async fn accept_data(
    link: Arc<Link>,
    send: SendStream,
    mut recv: RecvStream,
    files: bool,
) -> Result<(), NetError> {
    let mut ticket = [0; 32];
    tokio::time::timeout(crate::stream::HELLO_TIMEOUT, recv.read_exact(&mut ticket))
        .await
        .map_err(|_| NetError::Timeout("剪贴板绑定"))?
        .map_err(closed)?;
    Pending::claim(*link.peer_fingerprint(), ticket)?
        .send(Data {
            link,
            send,
            recv,
            files,
        })
        .map_err(|_| NetError::Closed("画面已关闭".into()))
}

fn file_caps(caps: Caps) -> bool {
    caps.has(Caps::CLIPBOARD_FILES) && caps.has(Caps::CLIPBOARD_PULL) && caps.has(Caps::FILE_BROWSE)
}

async fn changed(board: &Arc<dyn SystemClipboard>, baseline: u64) -> Result<(), NetError> {
    loop {
        tokio::time::sleep(POLL).await;
        if blocking(board, |c| c.change_count()).await? != baseline {
            return Ok(());
        }
    }
}

pub(crate) async fn host(
    mut send: SendStream,
    mut recv: RecvStream,
    board: Arc<dyn SystemClipboard>,
    picture: Arc<Link>,
    caps: Caps,
    permission: bool,
    video: Arc<VideoShare>,
) -> Result<(), NetError> {
    let mut hello = [0; 4];
    tokio::time::timeout(crate::stream::HELLO_TIMEOUT, recv.read_exact(&mut hello))
        .await
        .map_err(|_| NetError::Timeout("剪贴板握手"))?
        .map_err(closed)?;
    if &hello != MAGIC {
        return Err(NetError::Protocol("剪贴板版本不匹配"));
    }
    let baseline = blocking(&board, |c| c.change_count()).await?;
    let (pending, mut incoming) = Pending::register(*picture.peer_fingerprint())?;
    send.write_all(&pending.1).await.map_err(closed)?;
    let mut stop = [0];
    let session = async {
        let mut data = tokio::select! {
            result = &mut incoming => result,
            ready = changed(&board,baseline) => {
                ready?;
                send.write_all(&[1]).await.map_err(closed)?;
                incoming.await
            }
        }
        .map_err(closed)?;
        let files = permission && file_caps(caps) && data.files;
        data.send
            .write_all(&[u8::from(files)])
            .await
            .map_err(closed)?;
        let gate = SideGate::new(data.link, Some(video));
        negotiated(
            data.send,
            data.recv,
            board,
            Limits::DEFAULT,
            gate,
            files.then_some(Side::Host { files }),
            baseline,
        )
        .await
    };
    tokio::select! {
        res = session => res,
        _ = recv.read(&mut stop) => Ok(()),
        _ = picture.closed() => Ok(()),
    }
}

// 只在控制端请求已有文件会话，必要时复用文件管理的创建流程。
// 同时复制也只会有一个请求。文件会话断线后失效所有旧提供器，下一次复制重新唤醒。
pub(crate) async fn controller(
    picture: Arc<Link>,
    board: Arc<dyn SystemClipboard>,
    caps: Caps,
) -> Result<(), NetError> {
    loop {
        let Some(epoch) = board.access_epoch() else {
            tokio::select! {
                _ = picture.closed() => return Ok(()),
                _ = tokio::time::sleep(POLL) => continue,
            }
        };
        let revoked = async {
            while board.access_epoch() == Some(epoch) {
                tokio::time::sleep(POLL).await;
            }
        };
        // 任一阶段的权限变更同时结束绑定、文件流与未完成的粘贴。恢复后双端重新取基线。
        tokio::select! {
            biased;
            _ = picture.closed() => return Ok(()),
            () = revoked => continue,
            result = cycle(&picture,board.clone(),caps) => result?,
        }
    }
}

async fn cycle(
    picture: &Link,
    board: Arc<dyn SystemClipboard>,
    caps: Caps,
) -> Result<(), NetError> {
    let baseline = blocking(&board, |c| c.change_count()).await?;
    let (mut send, mut recv) = picture.open_stream().await?;
    write_kind(&mut send, StreamKind::Clipboard).await?;
    send.write_all(MAGIC).await.map_err(closed)?;
    let mut ticket = [0; 32];
    tokio::time::timeout(crate::stream::HELLO_TIMEOUT, recv.read_exact(&mut ticket))
        .await
        .map_err(|_| NetError::Timeout("剪贴板握手"))?
        .map_err(closed)?;
    let mut wake = [0];
    tokio::select! {
        result = changed(&board,baseline) => result?,
        result = recv.read_exact(&mut wake) => {
            result.map_err(closed)?;
            if wake != [1] {return Err(NetError::Protocol("剪贴板唤醒无效"));}
        }
    }
    let (request, receiver) = ClipboardChannel::new(picture)?;
    board.note(ClipNote::Channel(request));
    let connect = async {
        let files = receiver.await.map_err(closed)?;
        let (mut tx, mut rx) = files.open_stream().await?;
        write_kind(&mut tx, StreamKind::Clipboard).await?;
        tx.write_all(&ticket).await.map_err(closed)?;
        let mut allowed = [0];
        rx.read_exact(&mut allowed).await.map_err(closed)?;
        let side = (allowed == [1] && file_caps(caps)).then(|| Side::Controller(files.clone()));
        Ok::<_, NetError>((files, tx, rx, side))
    };
    let result = tokio::select! {
        _ = picture.closed() => return Ok(()),
        r = tokio::time::timeout(WAIT,connect) => r
    };
    if let Ok(Ok((files, tx, rx, side))) = result {
        let gate = SideGate::new(files, None);
        tokio::select! {
            _ = picture.closed() => return Ok(()),
            res = negotiated(tx,rx,board.clone(),Limits::DEFAULT,gate,side,baseline) => {
                if let Err(why) = res {crate::note!(warn,"剪贴板数据流结束：{why}");}
            }
        }
    } else {
        board.note(ClipNote::ChannelFailed);
        crate::note!(warn, "剪贴板文件连接未就绪，下一次复制重试");
    }
    let _ = send.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_original_peer_can_claim_once_and_closing_the_picture_revokes_it() {
        let peer = [11; 32];
        let (pending, _rx) = Pending::register(peer).unwrap();
        assert!(Pending::claim([1; 32], pending.1).is_err());
        assert!(Pending::claim(peer, pending.1).is_ok());
        assert!(Pending::claim(peer, pending.1).is_err());
        let (second, _rx) = Pending::register(peer).unwrap();
        let key = second.1;
        drop(second);
        assert!(Pending::claim(peer, key).is_err());
    }

    #[tokio::test]
    async fn a_picture_link_and_a_different_identity_are_never_accepted() {
        let (picture, wrong, _a, _b) = crate::files::tests::loopback().await;
        let (req, rx) = ClipboardChannel::new(&picture).unwrap();
        // Two requests for the same picture are distinct UI events. A cancelled event must
        // not cancel its successor, and diagnostics must not print the peer or ticket.
        let (next, next_rx) = ClipboardChannel::new(&picture).unwrap();
        assert_eq!(req, req.clone());
        assert_ne!(req, next);
        assert_eq!(format!("{req:?}"), "ClipboardChannel { waiting: true }");
        assert!(!req.attach(Arc::new(wrong)));
        assert!(!req.attach(Arc::new(picture)));
        assert!(req.waiting());
        req.cancel();
        assert!(rx.await.is_err());
        assert!(!req.waiting());
        assert_eq!(format!("{req:?}"), "ClipboardChannel { waiting: false }");
        assert!(next.waiting());
        drop(next_rx);
        assert!(!next.waiting());
    }
}
