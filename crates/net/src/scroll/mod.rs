//! 仅允许双方各自明确批准的单步滚动。复用画面握手，专用用途下只处理一次 View 流。
//! 不启动普通键鼠、音视频、剪贴板或其他业务循环。平台端原图和窗口标识始终留在本机。
mod permit;
pub use permit::{Approval, Direction, Step, LIFETIME};

use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::auth::Auth;
use peerdesk_core::proto::{Caps, Purpose};
use peerdesk_core::screen::Screen;
use peerdesk_core::session::{Session, SessionConfig};
use peerdesk_core::trace::{TraceId, Tracer};
use ring::digest::{Context, SHA256};
use tokio::time::timeout;

use crate::host::{self, Admission, HostOptions};
use crate::stream::{read_kind, write_kind, StreamKind};
use crate::{controller, Fingerprint, Link, NetError};

const WAIT: Duration = Duration::from_secs(12);

fn denied() -> NetError {
    NetError::Protocol("单步滚动未获确认，请检查授权、活动窗口和画面")
}

/// 物理屏幕尺寸大端 u16，逐行像素 00RRGGBB 大端，计算 SHA-256。拒绝无法分辨内容的纯色画面。
#[must_use]
pub fn screen_digest(screen: &Screen) -> Option<[u8; 32]> {
    let first = screen.pixels().first()?;
    if screen.pixels().iter().all(|pixel| pixel == first) {
        return None;
    }
    let mut hash = Context::new(&SHA256);
    hash.update(&screen.width().to_be_bytes());
    hash.update(&screen.height().to_be_bytes());
    let mut row = Vec::with_capacity(usize::from(screen.width()) * 4);
    for y in 0..screen.height() {
        row.clear();
        for pixel in screen.row(0, y, screen.width()) {
            row.extend_from_slice(&pixel.to_be_bytes());
        }
        hash.update(&row);
    }
    hash.finish().as_ref().try_into().ok()
}

/// 被控端只受理已固定指纹的一个控制端。调用方须在本机确认窗口、方向和区域。
pub async fn serve(
    link: Link,
    opts: HostOptions,
    controller_pin: Fingerprint,
    approval: Approval<impl FnOnce() -> bool>,
) -> Result<(), NetError> {
    let link = Arc::new(link);
    let work = async {
        if link.peer_fingerprint() != &controller_pin
            || !opts.permissions.input
            || !opts.trusted.is_empty()
            || !matches!(&opts.session.auth,Auth::Password(p) if p.len()>=8)
            || !opts.monitors.is_empty()
        {
            return Err(denied());
        }
        let Admission::Accepted(_guard, ()) = host::admit_scroll(Arc::clone(&link), opts).await?
        else {
            return Err(denied());
        };
        let (mut tx, mut rx) = link.accept_stream().await?;
        if read_kind(&mut rx).await? != StreamKind::View {
            return Err(denied());
        }
        tx.write_all(approval.digest())
            .await
            .map_err(|_| denied())?;
        let data = rx
            .read_to_end(permit::REQUEST_SIZE)
            .await
            .map_err(|_| denied())?;
        let request = data.as_slice().try_into().map_err(|_| denied())?;
        tokio::task::yield_now().await;
        if !approval.execute(request, Instant::now()) {
            return Err(denied());
        }
        tx.write_all(&[1]).await.map_err(|_| denied())?;
        tx.finish().map_err(|_| denied())?;
        let _ = timeout(Duration::from_secs(2), link.closed()).await;
        Ok(())
    };
    let result = timeout(WAIT, work).await;
    link.close("scroll ended");
    result.map_err(|_| denied())?
}

/// 控制端核对用途回显和可选的图像摘要。只发送一次，不自动重试。
pub async fn request(
    link: Link,
    mut config: SessionConfig,
    host_pin: Fingerprint,
    step: Step,
    expected: Option<[u8; 32]>,
) -> Result<(), NetError> {
    let link = Arc::new(link);
    let work = async {
        if link.peer_fingerprint() != &host_pin
            || !matches!(&config.auth,Auth::Password(p) if p.len()>=8)
        {
            return Err(denied());
        }
        config.caps = Caps::H264.with(Caps::TRANSPORT_CC);
        config.binding = link.channel_binding()?;
        let trace = TraceId(config.device_id);
        let mut session = Session::controller(config, trace);
        session.set_purpose(Purpose::SCROLL);
        let mut tracer = Tracer::new(32);
        let (_tx, _rx, _, caps) = controller::handshake(&link, &mut session, &mut tracer).await?;
        if session.peer_purpose() != Purpose::SCROLL || !caps.has(Caps::TRANSPORT_CC) {
            return Err(denied());
        }
        let (mut tx, mut rx) = link.open_stream().await?;
        write_kind(&mut tx, StreamKind::View).await?;
        let mut digest = [0; 32];
        rx.read_exact(&mut digest).await.map_err(|_| denied())?;
        let data = step.request(digest, expected).ok_or_else(denied)?;
        tokio::task::yield_now().await;
        tx.write_all(&data).await.map_err(|_| denied())?;
        tx.finish().map_err(|_| denied())?;
        if rx.read_to_end(1).await.map_err(|_| denied())? != [1] {
            return Err(denied());
        }
        Ok(())
    };
    let result = timeout(WAIT, work).await;
    link.close("scroll ended");
    result.map_err(|_| denied())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scroll_one_digest_rejects_blank_and_changes_with_a_single_pixel() {
        let mut screen = Screen::new(4, 4, 0);
        assert_eq!(screen_digest(&screen), None);
        screen.fill(0, 0, 1, 1, 1);
        let digest = screen_digest(&screen).unwrap();
        screen.fill(3, 3, 1, 1, 1);
        assert_ne!(screen_digest(&screen), Some(digest));
    }
}
