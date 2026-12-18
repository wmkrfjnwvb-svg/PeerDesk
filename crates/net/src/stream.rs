//! 可靠流上的消息收发。每条流的第一个字节说明用途。

use peerdesk_core::file::{Deframer, FileMsg};
use peerdesk_core::proto::Control;
use peerdesk_core::signal::SignalMsg;
use quinn::{RecvStream, SendStream};

use crate::NetError;

/// 等待对端完成应用层握手的时间上限（被控端和控制端共用）。
pub(crate) const HELLO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// 一帧在接收端从首个分片到收齐允许的时间，也是发送端判定丢失的基准（微秒）。和仿真共用 core 里的同一个值。
pub const FRAME_DEADLINE_US: u64 = peerdesk_core::media::FRAME_DEADLINE_US;

/// 在后台读控制流，读到的消息放进通道；流断了就结束。
pub(crate) fn control_reader(mut recv: RecvStream) -> tokio::sync::mpsc::Receiver<Control> {
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        while let Ok(msg) = read_control(&mut recv).await {
            if tx.send(msg).await.is_err() {
                break;
            }
        }
    });
    rx
}

/// 流的用途。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamKind {
    /// 控制消息。
    Control,
    /// 文件传输。
    File,
    /// 信令（设备与服务器之间）。
    Signal,
    /// 剪贴板同步（双方协商出剪贴板能力才有）。
    Clipboard,
    /// 声音：控制端打开声音时开，开着被控端就发声音（双方协商出声音能力才有）。
    Audio,
    /// 客户端 → 服务器：崩溃报告（见 [`peerdesk_core::crash`]）。
    Crash,
    /// 文件管理：浏览对方的目录、指定目录的上传下载（见 [`peerdesk_core::browse`]）。
    Browse,
    /// 控制端显示画面的区域有多大：每次变化写 4 字节（宽、高，各 u16 大端；0×0 表示不限）。
    View,
    /// 远程终端：一条流一个标签页，协议见 `peerdesk_term::proto`。
    Terminal,
    /// 远程重启、关机：控制端发一条电源请求，被控端回答（双方协商出 `Caps::POWER` 才有，见 [`crate::power`]）。
    Power,
    /// 客户端 → 服务器：应用内更新，查询有没有新版本、下载安装包（见 [`peerdesk_core::update`]）。
    Update,
    /// 客户端 → 服务器：会话结束后上传日志（见 [`peerdesk_core::sessionlog`]）。老服务器不认识这个类型，会直接关连接。
    SessionLog,
    /// 客户端 → 服务器：匿名质量日志。
    QualityLog,
}

impl StreamKind {
    const fn id(self) -> u8 {
        match self {
            StreamKind::Control => 1,
            StreamKind::File => 2,
            StreamKind::Signal => 3,
            StreamKind::Clipboard => 4,
            StreamKind::Audio => 5,
            StreamKind::Crash => 6,
            StreamKind::Browse => 7,
            StreamKind::View => 8,
            StreamKind::Terminal => 9,
            StreamKind::Power => 10,
            StreamKind::Update => 12,
            StreamKind::SessionLog => 11,
            StreamKind::QualityLog => 13,
        }
    }

    const fn from_id(id: u8) -> Option<Self> {
        match id {
            1 => Some(StreamKind::Control),
            2 => Some(StreamKind::File),
            3 => Some(StreamKind::Signal),
            4 => Some(StreamKind::Clipboard),
            5 => Some(StreamKind::Audio),
            6 => Some(StreamKind::Crash),
            7 => Some(StreamKind::Browse),
            8 => Some(StreamKind::View),
            9 => Some(StreamKind::Terminal),
            10 => Some(StreamKind::Power),
            12 => Some(StreamKind::Update),
            11 => Some(StreamKind::SessionLog),
            13 => Some(StreamKind::QualityLog),
            _ => None,
        }
    }
}

/// 控制消息的最大长度。
const MAX_CONTROL_LEN: usize = 4096;
/// 信令消息的最大长度：订阅 256 台设备的 `Watch` 和对应的 `Presence` 约 8.4 KB。
const MAX_SIGNAL_LEN: usize = 16 * 1024;

fn closed(e: impl std::fmt::Display) -> NetError {
    NetError::Closed(e.to_string())
}

/// 在新打开的流上写入用途标记。
pub async fn write_kind(send: &mut SendStream, kind: StreamKind) -> Result<(), NetError> {
    send.write_all(&[kind.id()]).await.map_err(closed)
}

/// 读取对端打开的流的用途标记。
pub async fn read_kind(recv: &mut RecvStream) -> Result<StreamKind, NetError> {
    let mut byte = [0u8; 1];
    recv.read_exact(&mut byte).await.map_err(closed)?;
    StreamKind::from_id(byte[0]).ok_or(NetError::Protocol("未知的流类型"))
}

/// 写一条控制消息（2 字节长度前缀）。
pub async fn write_control(send: &mut SendStream, msg: &Control) -> Result<(), NetError> {
    let body = msg.encode()?;
    let len = u16::try_from(body.len()).map_err(|_| NetError::Protocol("控制消息过长"))?;
    let mut framed = Vec::with_capacity(body.len().saturating_add(2));
    framed.extend_from_slice(&len.to_be_bytes());
    framed.extend_from_slice(&body);
    send.write_all(&framed).await.map_err(closed)
}

/// 读一条控制消息。
pub async fn read_control(recv: &mut RecvStream) -> Result<Control, NetError> {
    let mut len = [0u8; 2];
    recv.read_exact(&mut len).await.map_err(closed)?;
    let len = usize::from(u16::from_be_bytes(len));
    if len > MAX_CONTROL_LEN {
        return Err(NetError::Protocol("控制消息过长"));
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await.map_err(closed)?;
    Ok(Control::decode(&body)?)
}

/// 写一条信令消息（2 字节长度前缀）。
pub async fn write_signal(send: &mut SendStream, msg: &SignalMsg) -> Result<(), NetError> {
    let body = msg.encode();
    let len = u16::try_from(body.len()).map_err(|_| NetError::Protocol("信令消息过长"))?;
    let mut framed = Vec::with_capacity(body.len().saturating_add(2));
    framed.extend_from_slice(&len.to_be_bytes());
    framed.extend_from_slice(&body);
    send.write_all(&framed).await.map_err(closed)
}

/// 读一条信令消息。
pub async fn read_signal(recv: &mut RecvStream) -> Result<SignalMsg, NetError> {
    let mut len = [0u8; 2];
    recv.read_exact(&mut len).await.map_err(closed)?;
    let len = usize::from(u16::from_be_bytes(len));
    if len > MAX_SIGNAL_LEN {
        return Err(NetError::Protocol("信令消息过长"));
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await.map_err(closed)?;
    Ok(SignalMsg::decode(&body)?)
}

/// 写一条文件传输消息。
pub async fn write_file_msg(send: &mut SendStream, msg: &FileMsg) -> Result<(), NetError> {
    send.write_all(&msg.frame()?).await.map_err(closed)
}

/// 从流里读文件传输消息，直到至少读到一条或流结束（返回空列表）。
pub async fn read_file_msgs(
    recv: &mut RecvStream,
    deframer: &mut Deframer,
) -> Result<Vec<FileMsg>, NetError> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match recv.read(&mut buf).await.map_err(closed)? {
            None => return Ok(Vec::new()),
            Some(n) => {
                let msgs = deframer.push(buf.get(..n).unwrap_or_default())?;
                if !msgs.is_empty() {
                    return Ok(msgs);
                }
            }
        }
    }
}

/// 发一份崩溃报告，等服务器确认已保存（回一个字节）。
pub async fn write_crash(
    send: &mut SendStream,
    recv: &mut RecvStream,
    report: &peerdesk_core::crash::Report,
) -> Result<(), NetError> {
    let bytes = report.encode().map_err(NetError::Core)?;
    send.write_all(&bytes).await.map_err(closed)?;
    send.finish().map_err(closed)?;
    let mut ack = [0u8; 1];
    recv.read_exact(&mut ack).await.map_err(closed)?;
    Ok(())
}

/// 读一份崩溃报告（不可信输入，限长）。
pub async fn read_crash(recv: &mut RecvStream) -> Result<peerdesk_core::crash::Report, NetError> {
    let bytes = recv
        .read_to_end(peerdesk_core::crash::MAX_REPORT)
        .await
        .map_err(closed)?;
    peerdesk_core::crash::Report::decode(&bytes).map_err(NetError::Core)
}

/// 读服务器回的状态字节（会话日志上传、更新请求的第一步）。
pub async fn read_status(recv: &mut RecvStream) -> Result<u8, NetError> {
    let mut byte = [0u8; 1];
    recv.read_exact(&mut byte).await.map_err(closed)?;
    Ok(byte[0])
}

/// 写状态字节。
pub async fn write_status(send: &mut SendStream, status: u8) -> Result<(), NetError> {
    send.write_all(&[status]).await.map_err(closed)
}

/// 写“已保存”确认：1 字节 + 存下的编号。
pub async fn write_log_ack(send: &mut SendStream, id: &str) -> Result<(), NetError> {
    let mut w = peerdesk_core::wire::Writer::new();
    w.u8(1);
    w.string16(id, 256).map_err(NetError::Core)?;
    send.write_all(&w.into_vec()).await.map_err(closed)
}

/// 读“已保存”确认，返回存下的编号。
pub async fn read_log_ack(recv: &mut RecvStream) -> Result<String, NetError> {
    let bytes = recv.read_to_end(512).await.map_err(closed)?;
    let mut r = peerdesk_core::wire::Reader::new(&bytes);
    if r.u8().map_err(NetError::Core)? != 1 {
        return Err(NetError::Protocol("服务器没有确认保存日志"));
    }
    r.string16(256).map_err(NetError::Core)
}

/// 读一份会话日志上传（不可信输入，限长）。
pub async fn read_session_log(
    recv: &mut RecvStream,
) -> Result<peerdesk_core::sessionlog::Upload, NetError> {
    let bytes = recv
        .read_to_end(peerdesk_core::sessionlog::MAX_MESSAGE)
        .await
        .map_err(closed)?;
    peerdesk_core::sessionlog::Upload::decode(&bytes).map_err(NetError::Core)
}

/// Read and validate the intentionally tiny, anonymous quality report.
pub async fn read_quality_log(
    recv: &mut RecvStream,
) -> Result<peerdesk_core::sessionlog::Upload, NetError> {
    let bytes = recv.read_to_end(4096).await.map_err(closed)?;
    let upload = peerdesk_core::sessionlog::Upload::decode(&bytes).map_err(NetError::Core)?;
    if !upload.id.starts_with("blur-") && !upload.id.starts_with("lag-") {
        return Err(NetError::Protocol("质量日志编号无效"));
    }
    if !matches!(upload.parts.as_slice(), [p] if p.kind == peerdesk_core::sessionlog::PartKind::Log)
    {
        return Err(NetError::Protocol("质量日志只能包含单个日志"));
    }
    Ok(upload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_kind_ids() {
        for kind in [
            StreamKind::Control,
            StreamKind::File,
            StreamKind::Signal,
            StreamKind::Clipboard,
            StreamKind::Audio,
            StreamKind::Crash,
            StreamKind::Browse,
            StreamKind::View,
            StreamKind::Terminal,
            StreamKind::Power,
            StreamKind::Update,
            StreamKind::SessionLog,
            StreamKind::QualityLog,
        ] {
            assert_eq!(StreamKind::from_id(kind.id()), Some(kind));
        }
        assert_eq!(StreamKind::from_id(0), None);
        assert_eq!(StreamKind::from_id(11), Some(StreamKind::SessionLog));
        assert_eq!(StreamKind::Update.id(), 12);
        assert_eq!(StreamKind::from_id(13), Some(StreamKind::QualityLog));
        assert_eq!(StreamKind::from_id(14), None);
    }
}
