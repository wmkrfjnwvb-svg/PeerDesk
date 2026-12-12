//! 只在协商为单文件的 Browse 流上使用。数值大端，长度先检查再分配。
use ring::digest::{digest, SHA256};
use std::io::{self, ErrorKind};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

// 普通 Browse 的前四字节是长度，首字节必为 0。两种请求不会被交叉解析。
const VERSION: u8 = 0xf1;
const MAX_PATH: usize = 4096;
pub(super) const LIMIT: u32 = 16 * 1024 * 1024;

/// 方向由本机启动参数给出。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// 本机发到对端。
    Upload,
    /// 从对端取到本机。
    Download,
}

pub(super) fn valid(path: &str, limit: u32) -> bool {
    (1..=LIMIT).contains(&limit)
        && path.len() <= MAX_PATH
        && path
            .strip_prefix('/')
            .is_some_and(|s| s.split('/').all(|part| !matches!(part, "" | "." | "..")))
        && !path.contains(['*', '?', '[', ']', '{', '}', '\\'])
        && !path.contains(char::is_control)
}

pub(super) async fn request(
    w: &mut (impl AsyncWrite + Unpin),
    direction: Direction,
    path: &str,
    limit: u32,
) -> io::Result<()> {
    let len = u16::try_from(path.len()).map_err(|_| ErrorKind::InvalidInput)?;
    w.write_u8(VERSION).await?;
    w.write_u8(match direction {
        Direction::Upload => 1,
        Direction::Download => 2,
    })
    .await?;
    w.write_u32(limit).await?;
    w.write_u16(len).await?;
    w.write_all(path.as_bytes()).await
}

pub(super) async fn parse(
    r: &mut (impl AsyncRead + Unpin),
) -> io::Result<(Direction, String, u32)> {
    if r.read_u8().await? != VERSION {
        return Err(ErrorKind::InvalidData.into());
    }
    let direction = match r.read_u8().await? {
        1 => Direction::Upload,
        2 => Direction::Download,
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    let limit = r.read_u32().await?;
    let len = usize::from(r.read_u16().await?);
    if len > MAX_PATH {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut buf = vec![0; len];
    r.read_exact(&mut buf).await?;
    let path = String::from_utf8(buf).map_err(|_| ErrorKind::InvalidData)?;
    if !valid(&path, limit) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok((direction, path, limit))
}

pub(super) async fn end(r: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
    if r.read(&mut [0]).await? != 0 {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub(super) async fn send(w: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> io::Result<()> {
    w.write_u32(u32::try_from(bytes.len()).map_err(|_| ErrorKind::InvalidInput)?)
        .await?;
    w.write_all(bytes).await?;
    w.write_all(digest(&SHA256, bytes).as_ref()).await?;
    w.shutdown().await
}

pub(super) async fn receive(r: &mut (impl AsyncRead + Unpin), limit: u32) -> io::Result<Vec<u8>> {
    let len = r.read_u32().await?;
    if len > limit.min(LIMIT) {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; usize::try_from(len).map_err(|_| ErrorKind::InvalidData)?];
    r.read_exact(&mut bytes).await?;
    let mut expected = [0; 32];
    r.read_exact(&mut expected).await?;
    end(r).await?;
    if digest(&SHA256, &bytes).as_ref() != expected {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn single_file_header_is_bounded_and_incompatible_with_browse() {
        for path in [
            "",
            "/",
            "file",
            "/.",
            "/../x",
            "/a/./b",
            "/a//b",
            "/a/",
            "/a*",
            "/?",
            "/a[0]",
            "/a\0",
            "/a\n",
            "/a\\b",
            &"x".repeat(4097),
        ] {
            assert!(!valid(path, 1), "{path:?}");
        }
        assert!(!valid("/a", 0));
        assert!(!valid("/a", LIMIT + 1));
        assert!(valid("/a", LIMIT));
        let mut hello = Vec::new();
        request(&mut hello, Direction::Download, "/中文 file", 4)
            .await
            .unwrap();
        assert_eq!(
            parse(&mut hello.as_slice()).await.unwrap(),
            (Direction::Download, "/中文 file".to_owned(), 4)
        );
        assert!(parse(&mut [0, 0, 0, 1, 1].as_slice()).await.is_err());
        assert!(parse(&mut [241, 1, 0, 0, 0, 1, 255, 255].as_slice())
            .await
            .is_err());
        assert!(parse(&mut [241, 1, 0, 0, 0, 1, 0, 1, 42].as_slice())
            .await
            .is_err());
        assert!(parse(&mut [241, 3, 0, 0, 0, 1, 0, 1, 42].as_slice())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn single_file_only_accepts_a_complete_verified_stream() {
        for bytes in [b"".as_slice(), b"test"] {
            let mut msg = Vec::new();
            send(&mut msg, bytes).await.unwrap();
            assert_eq!(receive(&mut msg.as_slice(), 4).await.unwrap(), bytes);
            if !bytes.is_empty() {
                assert!(receive(&mut msg.as_slice(), 3).await.is_err());
            }
            msg.push(1);
            assert!(receive(&mut msg.as_slice(), 4).await.is_err());
            msg.pop();
            *msg.last_mut().unwrap() ^= 1;
            assert!(receive(&mut msg.as_slice(), 4).await.is_err());
            msg.pop();
            assert!(receive(&mut msg.as_slice(), 4).await.is_err());
        }
        assert!(receive(&mut u32::MAX.to_be_bytes().as_slice(), LIMIT)
            .await
            .is_err());
    }
}
