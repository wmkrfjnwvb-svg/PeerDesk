//! 一次授权只传一个普通文件。沿用认证、会话用途、文件权限和 Browse 可靠流；
//! 不进入会遍历目录、询问覆盖或复用残片的普通文件管理协议。

#[cfg(target_os = "linux")]
mod disk;
#[cfg(not(target_os = "linux"))]
mod disk {
    use std::io;
    pub(super) fn read(_: &str, _: u32) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub(super) fn publish(_: &str, _: &[u8]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
mod wire;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::proto::{Caps, Purpose};
use peerdesk_core::session::{Session, SessionConfig};
use peerdesk_core::trace::{TraceId, Tracer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

use crate::stream::{read_kind, write_kind, StreamKind};
use crate::{controller, Fingerprint, Link, NetError};
pub use wire::Direction;

const TIMEOUT: Duration = Duration::from_secs(90);
const READY: u8 = 0xa1;
const SAVED: u8 = 0xa2;

/// 启动时指定的两个绝对路径和上限。无 Clone，不允许更改或重复执行。
pub struct Transfer {
    direction: Direction,
    source: String,
    destination: String,
    limit: u32,
}

impl std::fmt::Debug for Transfer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transfer")
            .field("direction", &self.direction)
            .finish_non_exhaustive()
    }
}

fn failed(_: io::Error) -> NetError {
    NetError::Protocol("单文件传输失败，请检查文件权限、大小和目标是否已存在")
}

fn negotiated(purpose: Purpose, caps: Caps) -> bool {
    purpose == Purpose::SINGLE_FILE && caps.has(Caps::FILE_BROWSE)
}

impl Transfer {
    /// 绑定本次授权。上限单位是字节，必须在 1 到 16 MiB 之间。
    pub fn new(
        direction: Direction,
        source: String,
        destination: String,
        limit: u32,
    ) -> Result<Self, NetError> {
        if !cfg!(target_os = "linux")
            || !wire::valid(&source, limit)
            || !wire::valid(&destination, limit)
        {
            return Err(NetError::Protocol(
                "需要 Linux、两个明确的绝对文件名和有效大小上限",
            ));
        }
        Ok(Self {
            direction,
            source,
            destination,
            limit,
        })
    }

    /// 使用已固定指纹的连接，完成应用层认证，成功返回实际字节数。
    pub async fn run(
        self,
        link: Link,
        expected: Fingerprint,
        config: SessionConfig,
    ) -> Result<u32, NetError> {
        let link = Arc::new(link);
        let result = timeout(TIMEOUT, self.execute(&link, expected, config)).await;
        link.close("single file ended");
        result.map_err(|_| NetError::Timeout("单文件传输"))?
    }

    async fn execute(
        self,
        link: &Arc<Link>,
        expected: Fingerprint,
        mut config: SessionConfig,
    ) -> Result<u32, NetError> {
        if link.peer_fingerprint() != &expected
            || !matches!(&config.auth,Auth::Password(p) if !p.is_empty())
        {
            return Err(NetError::Protocol("缺少设备校验或密码"));
        }
        config.binding = link.channel_binding()?;
        let id = TraceId(config.device_id);
        let mut session = Session::controller(config, id);
        session.set_purpose(Purpose::SINGLE_FILE);
        let mut trace = Tracer::new(32);
        let (_tx, _rx, _, caps) = controller::handshake(link, &mut session, &mut trace).await?;
        if !negotiated(session.peer_purpose(), caps) {
            return Err(NetError::Protocol("对端未协商单文件用途"));
        }
        let (mut tx, mut rx) = link.open_stream().await?;
        write_kind(&mut tx, StreamKind::Browse).await?;
        let path = match self.direction {
            Direction::Upload => &self.destination,
            Direction::Download => &self.source,
        };
        wire::request(&mut tx, self.direction, path, self.limit)
            .await
            .map_err(failed)?;
        if rx.read_u8().await.map_err(failed)? != READY {
            return Err(NetError::Protocol("对端不允许单文件传输"));
        }
        let bytes = match self.direction {
            Direction::Upload => {
                let data = disk::read(&self.source, self.limit).map_err(failed)?;
                wire::send(&mut tx, &data).await.map_err(failed)?;
                if rx.read_u8().await.map_err(failed)? != SAVED {
                    return Err(NetError::Protocol("未确认对方保存成功"));
                }
                wire::end(&mut rx).await.map_err(failed)?;
                data.len()
            }
            Direction::Download => {
                tx.shutdown().await.map_err(failed)?;
                let data = wire::receive(&mut rx, self.limit).await.map_err(failed)?;
                tokio::task::yield_now().await;
                disk::publish(&self.destination, &data).map_err(failed)?;
                data.len()
            }
        };
        u32::try_from(bytes).map_err(|_| NetError::Protocol("单文件过大"))
    }
}

/// 由无画面会话驱动。文件权限关闭时不接收路径，不开本地文件。
pub(crate) async fn serve(link: &Link, allowed: bool, caps: Caps) -> Result<(), NetError> {
    if !allowed || !caps.has(Caps::FILE_BROWSE) {
        return Err(NetError::Protocol("未允许文件管理"));
    }
    timeout(TIMEOUT, async {
        let (mut tx, mut rx) = link.accept_stream().await?;
        if read_kind(&mut rx).await? != StreamKind::Browse {
            return Err(NetError::Protocol("单文件会话不允许其他业务"));
        }
        let (direction, path, limit) = wire::parse(&mut rx).await.map_err(failed)?;
        tx.write_u8(READY).await.map_err(failed)?;
        match direction {
            Direction::Upload => {
                let data = wire::receive(&mut rx, limit).await.map_err(failed)?;
                tokio::task::yield_now().await;
                disk::publish(&path, &data).map_err(failed)?;
                tx.write_u8(SAVED).await.map_err(failed)?;
                tx.shutdown().await.map_err(failed)?;
            }
            Direction::Download => {
                wire::end(&mut rx).await.map_err(failed)?;
                let data = disk::read(&path, limit).map_err(failed)?;
                wire::send(&mut tx, &data).await.map_err(failed)?;
            }
        }
        // 让控制端先读完末尾的确认或数据，不能在 QUIC 数据交付前抢先关连接。
        let _ = link.closed().await;
        Ok(())
    })
    .await
    .map_err(|_| NetError::Timeout("单文件传输"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_file_needs_both_purpose_and_browse() {
        for purpose in [
            Purpose::FILES,
            Purpose::PICTURE,
            Purpose::TERMINAL,
            Purpose::FILES.union(Purpose::TERMINAL),
        ] {
            assert!(!negotiated(purpose, Caps::ALL));
        }
        assert!(!negotiated(Purpose::SINGLE_FILE, Caps::H264));
        assert!(negotiated(Purpose::SINGLE_FILE, Caps::FILE_BROWSE));
    }
}
