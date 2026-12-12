//! 仅在双端协商后，在认证完成和普通控制消息之间交换一次屏幕列表及选择。
//! 被控端发送数量和至多 16 条固定长度记录，控制端回答本次快照里的序号。
use crate::NetError;
use tokio::io::{AsyncRead, AsyncReadExt};
#[cfg(feature = "soft")]
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// 可远程选择的显示器数上限。
pub const MAX_MONITORS: usize = 16;

/// 屏幕位置沿用系统桌面坐标，尺寸为采集像素。设备名称不离开本机。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    /// 桌面横坐标。
    pub x: i32,
    /// 桌面纵坐标。
    pub y: i32,
    /// 像素宽。
    pub width: u32,
    /// 像素高。
    pub height: u32,
    identity: [u8; 32],
}

impl Monitor {
    /// 使用本机输出名和缩放的摘要，防止同一位置、相同尺寸的另一输出被误选。
    #[must_use]
    pub fn new(name: &str, x: i32, y: i32, width: u32, height: u32, scale: f64) -> Self {
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        hash.update(name.as_bytes());
        hash.update(&scale.to_be_bytes());
        let mut identity = [0; 32];
        identity.copy_from_slice(hash.finish().as_ref());
        Self {
            x,
            y,
            width,
            height,
            identity,
        }
    }
}

/// 默认显示主屏。明确选择的目标在重连时必须唯一匹配；旧端没有列表，不能替换成主屏。
pub fn choose(list: &[Monitor], requested: Option<Monitor>) -> Result<u8, NetError> {
    let Some(wanted) = requested else {
        return Ok(0);
    };
    let mut found = list.iter().enumerate().filter(|(_, m)| **m == wanted);
    let Some((index, _)) = found.next() else {
        return Err(NetError::Connect(
            "对方显示器已变化或不支持选屏，请关闭窗口后重新连接".into(),
        ));
    };
    if found.next().is_some() {
        return Err(NetError::Connect(
            "无法区分对方的显示器，请检查显示器布局".into(),
        ));
    }
    u8::try_from(index).map_err(|_| NetError::Protocol("显示器序号越界"))
}

fn closed(e: std::io::Error) -> NetError {
    NetError::Closed(e.to_string())
}

#[cfg(feature = "soft")]
pub(crate) async fn offer(
    send: &mut (impl AsyncWrite + Unpin),
    recv: &mut (impl AsyncRead + Unpin),
    list: &[Monitor],
) -> Result<usize, NetError> {
    if !(2..=MAX_MONITORS).contains(&list.len()) {
        return Err(NetError::Protocol("显示器数量越界"));
    }
    let mut bytes = Vec::with_capacity(1 + 48 * list.len());
    bytes.push(u8::try_from(list.len()).map_err(|_| NetError::Protocol("显示器数量越界"))?);
    for m in list {
        bytes.extend_from_slice(&m.x.to_be_bytes());
        bytes.extend_from_slice(&m.y.to_be_bytes());
        bytes.extend_from_slice(&m.width.to_be_bytes());
        bytes.extend_from_slice(&m.height.to_be_bytes());
        bytes.extend_from_slice(&m.identity);
    }
    send.write_all(&bytes).await.map_err(closed)?;
    let index = usize::from(recv.read_u8().await.map_err(closed)?);
    if index >= list.len() {
        return Err(NetError::Protocol("显示器序号越界"));
    }
    Ok(index)
}

pub(crate) async fn read_list(
    recv: &mut (impl AsyncRead + Unpin),
) -> Result<Vec<Monitor>, NetError> {
    let count = usize::from(recv.read_u8().await.map_err(closed)?);
    if !(2..=MAX_MONITORS).contains(&count) {
        return Err(NetError::Protocol("显示器数量越界"));
    }
    let mut list = Vec::with_capacity(count);
    for _ in 0..count {
        let mut m = Monitor {
            x: recv.read_i32().await.map_err(closed)?,
            y: recv.read_i32().await.map_err(closed)?,
            width: recv.read_u32().await.map_err(closed)?,
            height: recv.read_u32().await.map_err(closed)?,
            identity: [0; 32],
        };
        recv.read_exact(&mut m.identity).await.map_err(closed)?;
        if m.width == 0 || m.height == 0 || list.contains(&m) {
            return Err(NetError::Protocol("显示器尺寸无效或记录重复"));
        }
        list.push(m);
    }
    Ok(list)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> [Monitor; 2] {
        [
            Monitor::new("main", 0, 0, 2560, 1440, 1.0),
            Monitor::new("left", -1920, -400, 1920, 1080, 2.0),
        ]
    }

    #[test]
    fn a_previous_target_must_match_even_after_reconnection() {
        let [primary, left] = pair();
        assert_eq!(choose(&[], None).unwrap(), 0);
        assert_eq!(choose(&pair(), None).unwrap(), 0);
        assert_eq!(choose(&pair(), Some(left)).unwrap(), 1);
        assert!(choose(&[], Some(left)).is_err());
        assert!(choose(&[primary], Some(left)).is_err());
        assert!(choose(
            &[primary, Monitor::new("other", -1920, -400, 1920, 1080, 2.0)],
            Some(left)
        )
        .is_err());
        assert!(choose(
            &[primary, Monitor::new("left", -1920, -400, 1920, 1080, 1.0)],
            Some(left)
        )
        .is_err());
        assert!(choose(&[left, left], Some(left)).is_err());
    }

    #[cfg(feature = "soft")]
    #[tokio::test]
    async fn exchange_preserves_negative_coordinates_and_checks_the_answer() {
        use tokio::io::AsyncWriteExt;
        for index in [1, 2, 255] {
            let (mut a, mut b) = tokio::io::duplex(512);
            let (mut ar, mut aw) = tokio::io::split(&mut a);
            let screens = pair();
            let (host, ()) = tokio::join!(offer(&mut aw, &mut ar, &screens), async {
                assert_eq!(read_list(&mut b).await.unwrap(), screens);
                b.write_u8(index).await.unwrap();
            });
            if index == 1 {
                assert_eq!(host.unwrap(), 1);
            } else {
                assert!(host.is_err());
            }
        }
    }

    #[cfg(feature = "soft")]
    #[tokio::test]
    async fn only_send_a_choice_when_there_are_two_to_sixteen_screens() {
        let [screen, _] = pair();
        for count in [0, 1, MAX_MONITORS + 1] {
            let mut sent = Vec::new();
            let list = vec![screen; count];
            assert_eq!(
                offer(&mut sent, &mut &[0][..], &list).await,
                Err(NetError::Protocol("显示器数量越界"))
            );
            assert!(sent.is_empty());
        }
    }

    #[cfg(feature = "soft")]
    #[tokio::test]
    async fn a_complete_but_ambiguous_or_empty_screen_is_never_selectable() {
        let [primary, left] = pair();
        for other in [
            primary,
            Monitor { width: 0, ..left },
            Monitor { height: 0, ..left },
        ] {
            let mut sent = Vec::new();
            offer(&mut sent, &mut &[0][..], &[primary, other])
                .await
                .unwrap();
            assert_eq!(
                read_list(&mut sent.as_slice()).await,
                Err(NetError::Protocol("显示器尺寸无效或记录重复"))
            );
        }
    }

    #[tokio::test]
    async fn bad_lists_are_rejected_before_selection() {
        for data in [vec![0], vec![1], vec![255], vec![2, 0], vec![2; 8]] {
            assert!(read_list(&mut data.as_slice()).await.is_err());
        }
    }
}
