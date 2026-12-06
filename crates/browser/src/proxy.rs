//! 本地过滤代理：专属 Chrome 的全部流量都经过它（`--proxy-server`），它解析域名之后拒绝不许连的地址
//! （规则见 [`crate::addr`]）。
//!
//! - 只监听 127.0.0.1 的随机端口；
//! - `CONNECT 主机:端口`（https、wss，以及 Chrome 经代理走的 ws）：解析、检查、连上之后原样转发字节；
//! - 普通 HTTP 代理请求（`GET http://主机/路径`）：解析、检查、连上，把请求改成发给源站的形式
//!   （`GET /路径`）。每个连接只转一个请求：给源站和 Chrome 的应答都带 `Connection: close`，
//!   这样不用解析应答的长度，也不会把同一条连接上的下一个请求（可能是别的网站）错发给这一个源站；
//!   网页大多是 https，走 CONNECT，不受影响；
//! - **防 DNS 重绑定**：只解析一次，用解析出来的那个地址去连，不再按域名连第二次。域名解析出多个地址时，
//!   跳过不许连的，只连许可的；全都不许连才拒绝；
//! - 拒绝时：普通 HTTP 回一个 403 网页说明原因（Chrome 直接显示它）；CONNECT 回 403（Chrome 显示
//!   `ERR_TUNNEL_CONNECTION_FAILED`）。每次拒绝都发一个事件，界面告诉用户为什么打不开。

use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

use crate::addr::{check_ip, Forbidden};
use crate::Error;

/// 请求头或应答头的上限。
const MAX_HEAD: usize = 64 * 1024;
/// 等 Chrome 发来请求头的期限（Chrome 会预先连上代理再用，所以不能太短）。
const HEAD_TIMEOUT: Duration = Duration::from_secs(60);
/// 解析域名的期限。
const DNS_TIMEOUT: Duration = Duration::from_secs(10);
/// 连一个地址的期限。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// 代理拒绝了一次连接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Blocked {
    /// 要连的主机（域名或地址）。
    pub(crate) host: String,
    /// 端口。
    pub(crate) port: u16,
    /// 原因。
    pub(crate) reason: Forbidden,
}

/// 放行规则。
#[derive(Debug, Clone, Default)]
pub(crate) struct Policy {
    /// 测试专用：放行这些本机地址（测试网页由本机的 HTTP 服务提供）。只在测试构建里存在，产品里没有这个口子。
    #[cfg(test)]
    pub(crate) allow: Vec<SocketAddr>,
}

impl Policy {
    fn check(&self, addr: SocketAddr) -> Result<(), Forbidden> {
        #[cfg(test)]
        if self.allow.contains(&addr) {
            return Ok(());
        }
        check_ip(addr.ip())
    }
}

/// 启动代理：返回监听地址和后台任务（abort 它就停下代理和所有转发中的连接）。
pub(crate) async fn start(
    policy: Policy,
    blocked: mpsc::UnboundedSender<Blocked>,
) -> Result<(SocketAddr, JoinHandle<()>), Error> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|e| Error::io("本地代理监听端口", &e))?;
    let addr = listener
        .local_addr()
        .map_err(|e| Error::io("读本地代理的端口", &e))?;
    let policy = Arc::new(policy);
    let task = tokio::spawn(async move {
        // 连接任务都放在这里：代理停下时（这个任务被 abort）它们一起被 abort。
        let mut connections = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        let policy = Arc::clone(&policy);
                        let blocked = blocked.clone();
                        connections.spawn(async move {
                            let _ = handle(stream, &policy, &blocked).await;
                        });
                    }
                    // 文件描述符用完这类错误：稍等再接，免得空转。
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
                Some(_) = connections.join_next() => {}
            }
        }
    });
    Ok((addr, task))
}

/// 一个请求头：方法、目标、版本、各个头。
#[derive(Debug, PartialEq, Eq)]
struct Head {
    method: String,
    target: String,
    version: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// 读到空行为止。返回头（不含空行）和多读到的字节。
async fn read_head<R: AsyncRead + Unpin>(stream: &mut R) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = find_blank_line(&buf) {
            let rest = buf.split_off(end + 4);
            buf.truncate(end);
            return Ok((buf, rest));
        }
        if buf.len() > MAX_HEAD {
            return Err(std::io::Error::other("请求头太长"));
        }
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                ErrorKind::UnexpectedEof,
                "没读完头连接就断了",
            ));
        }
        buf.extend_from_slice(chunk.get(..n).unwrap_or_default());
    }
}

fn find_blank_line(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// 解析请求行（或应答的状态行，三段一样用空格分开）和头。
fn parse_head(bytes: &[u8]) -> Option<Head> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.splitn(3, ' ');
    let (method, target, version) = (first.next()?, first.next()?, first.next()?);
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    Some(Head {
        method: method.to_owned(),
        target: target.to_owned(),
        version: version.to_owned(),
        headers,
    })
}

/// `主机:端口`（IPv6 写在方括号里）。没写端口时用 `default_port`。
fn split_host_port(authority: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        (host, after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None => default_port?,
    };
    (!host.is_empty()).then(|| (host.to_owned(), port))
}

/// 为什么没连上。
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    /// 规则不许连。
    Blocked(Forbidden),
    /// 解析或连接失败。
    Failed(String),
}

/// 解析一次，只连许可的地址。解析、连接超时和其他出错一样报给浏览器（`timed out`）。
async fn connect_checked(host: &str, port: u16, policy: &Policy) -> Result<TcpStream, Refusal> {
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => {
            let resolved = tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((host, port)))
                .await
                .unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()));
            match resolved {
                Ok(addrs) => addrs.collect(),
                Err(e) => return Err(Refusal::Failed(format!("解析不到 {host}：{e}"))),
            }
        }
    };
    let mut forbidden = None;
    let mut last_error = format!("{host} 没有地址");
    for addr in addrs {
        if let Err(why) = policy.check(addr) {
            forbidden.get_or_insert(why);
            continue;
        }
        let connected = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .unwrap_or_else(|_| Err(ErrorKind::TimedOut.into()));
        match connected {
            Ok(stream) => return Ok(stream),
            Err(e) => last_error = format!("连不上 {addr}：{e}"),
        }
    }
    Err(forbidden.map_or(Refusal::Failed(last_error), Refusal::Blocked))
}

fn html_response(status: &str, message: &str) -> Vec<u8> {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>PeerDesk</title>\
         <p style=\"font:16px sans-serif;margin:2em\">PeerDesk：{}</p>",
        escape_html(message)
    );
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\nX-PeerDesk-Blocked: 1\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn handle(
    mut client: TcpStream,
    policy: &Policy,
    blocked: &mpsc::UnboundedSender<Blocked>,
) -> std::io::Result<()> {
    let (head_bytes, rest) = tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut client))
        .await
        .map_err(|_| std::io::Error::other("等请求头超时"))??;
    let Some(head) = parse_head(&head_bytes) else {
        return client
            .write_all(&html_response("400 Bad Request", "看不懂的代理请求"))
            .await;
    };
    let connect = head.method.eq_ignore_ascii_case("CONNECT");
    let target = if connect {
        split_host_port(&head.target, None).map(|hp| (hp, String::new()))
    } else {
        absolute_http(&head.target)
    };
    let Some(((host, port), path)) = target else {
        return client
            .write_all(&html_response(
                "400 Bad Request",
                "代理只转发 http 地址和 CONNECT",
            ))
            .await;
    };
    let upstream = match connect_checked(&host, port, policy).await {
        Ok(stream) => stream,
        Err(Refusal::Blocked(reason)) => {
            let _ = blocked.send(Blocked {
                host: host.clone(),
                port,
                reason,
            });
            let message = format!("已拦截 {host}：{}", reason.reason());
            return client
                .write_all(&html_response("403 Forbidden", &message))
                .await;
        }
        Err(Refusal::Failed(why)) => {
            return client
                .write_all(&html_response("502 Bad Gateway", &why))
                .await;
        }
    };
    if connect {
        tunnel(client, upstream, &rest).await
    } else {
        forward_one(client, upstream, &head, &path, rest).await
    }
}

/// `http://主机[:端口]/路径` → ((主机, 端口), 路径)。
fn absolute_http(target: &str) -> Option<((String, u16), String)> {
    let scheme = target.get(..7)?;
    if !scheme.eq_ignore_ascii_case("http://") {
        return None;
    }
    let rest = target.get(7..)?;
    let split = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(split);
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    // 不转发“用户名:密码@”：Chrome 不会把它放进代理请求，出现了就是不正常的请求。
    if authority.contains('@') {
        return None;
    }
    Some((split_host_port(authority, Some(80))?, path))
}

async fn tunnel(
    mut client: TcpStream,
    mut upstream: TcpStream,
    rest: &[u8],
) -> std::io::Result<()> {
    client
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;
    upstream.write_all(rest).await?;
    tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
    Ok(())
}

/// 逐跳的头：只对这一段连接有效，不转发。
fn hop_by_hop(name: &str) -> bool {
    [
        "connection",
        "proxy-connection",
        "keep-alive",
        "proxy-authorization",
        "te",
        "trailer",
    ]
    .iter()
    .any(|h| name.eq_ignore_ascii_case(h))
}

fn rewrite_head(first_line: &str, headers: &[(String, String)]) -> Vec<u8> {
    let mut out = format!("{first_line}\r\n");
    for (name, value) in headers.iter().filter(|(n, _)| !hop_by_hop(n)) {
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    out.into_bytes()
}

async fn forward_one(
    mut client: TcpStream,
    mut upstream: TcpStream,
    head: &Head,
    path: &str,
    rest: Vec<u8>,
) -> std::io::Result<()> {
    let request = rewrite_head(
        &format!("{} {path} {}", head.method, head.version),
        &head.headers,
    );
    // 请求体：按 Content-Length 只转这么多；分块编码的照原样转到 Chrome 不再发为止（浏览器极少这样发）。
    let length = head
        .header("content-length")
        .and_then(|v| v.parse::<u64>().ok());
    let chunked = head.header("transfer-encoding").is_some();
    let (mut client_read, mut client_write) = client.split();
    let (mut upstream_read, mut upstream_write) = upstream.split();
    let send = async {
        upstream_write.write_all(&request).await?;
        let prefix_len = match (length, chunked) {
            (_, true) => rest.len(),
            (Some(n), false) => usize::try_from(n).unwrap_or(usize::MAX).min(rest.len()),
            (None, false) => 0,
        };
        upstream_write
            .write_all(rest.get(..prefix_len).unwrap_or_default())
            .await?;
        if chunked {
            tokio::io::copy(&mut client_read, &mut upstream_write).await?;
        } else if let Some(n) = length {
            let left = n.saturating_sub(u64::try_from(prefix_len).unwrap_or(u64::MAX));
            tokio::io::copy(&mut (&mut client_read).take(left), &mut upstream_write).await?;
        }
        Ok::<_, std::io::Error>(())
    };
    let receive = relay_response(&mut upstream_read, &mut client_write);
    tokio::pin!(send, receive);
    let mut sent = false;
    loop {
        tokio::select! {
            result = &mut receive => return result,
            result = &mut send, if !sent => {
                result?;
                sent = true;
            }
        }
    }
}

/// 源站的应答转给 Chrome：头里换成 `Connection: close`，其余原样。
async fn relay_response<R, W>(upstream: &mut R, client: &mut W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (head_bytes, rest) = read_head(upstream).await?;
    let rewritten = std::str::from_utf8(&head_bytes).ok().and_then(|text| {
        let (first, _) = text.split_once("\r\n").unwrap_or((text, ""));
        parse_head(&head_bytes).map(|head| rewrite_head(first, &head.headers))
    });
    match rewritten {
        Some(head) => client.write_all(&head).await?,
        // 看不懂的应答头：原样转。
        None => {
            client.write_all(&head_bytes).await?;
            client.write_all(b"\r\n\r\n").await?;
        }
    }
    client.write_all(&rest).await?;
    tokio::io::copy(upstream, client).await?;
    client.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncBufReadExt;

    #[test]
    fn heads_parse() {
        let head = parse_head(b"GET http://a.com/x HTTP/1.1\r\nHost: a.com\r\nX-A:  b c ").unwrap();
        assert_eq!(head.method, "GET");
        assert_eq!(head.target, "http://a.com/x");
        assert_eq!(head.version, "HTTP/1.1");
        assert_eq!(head.header("host"), Some("a.com"));
        assert_eq!(head.header("x-a"), Some("b c"));
        assert_eq!(head.header("missing"), None);
        assert_eq!(parse_head(b"GET /x"), None);
        assert_eq!(parse_head(b"GET / HTTP/1.1\r\nno colon"), None);
        assert_eq!(parse_head(b"\xff\xfe"), None);
        assert_eq!(find_blank_line(b"a\r\n\r\nb"), Some(1));
    }

    #[test]
    fn authorities_and_absolute_urls() {
        assert_eq!(
            split_host_port("a.com:443", None),
            Some(("a.com".into(), 443))
        );
        assert_eq!(
            split_host_port("[::1]:8080", None),
            Some(("::1".into(), 8080))
        );
        assert_eq!(split_host_port("[::1]", Some(80)), Some(("::1".into(), 80)));
        assert_eq!(
            split_host_port("a.com", Some(80)),
            Some(("a.com".into(), 80))
        );
        assert_eq!(split_host_port("a.com", None), None);
        assert_eq!(split_host_port("a.com:x", None), None);
        assert_eq!(split_host_port(":80", None), None);
        assert_eq!(split_host_port("[::1", None), None);
        assert_eq!(
            absolute_http("http://a.com:81/p?q"),
            Some((("a.com".into(), 81), "/p?q".into()))
        );
        assert_eq!(
            absolute_http("HTTP://a.com?q"),
            Some((("a.com".into(), 80), "/?q".into()))
        );
        assert_eq!(
            absolute_http("http://a.com"),
            Some((("a.com".into(), 80), "/".into()))
        );
        assert_eq!(absolute_http("https://a.com/"), None);
        assert_eq!(absolute_http("/relative"), None);
        assert_eq!(absolute_http("http://u:p@a.com/"), None);
    }

    #[test]
    fn hop_by_hop_headers_are_replaced_by_close() {
        let headers = vec![
            ("Host".to_owned(), "a".to_owned()),
            ("Proxy-Connection".to_owned(), "keep-alive".to_owned()),
            ("connection".to_owned(), "keep-alive".to_owned()),
            ("Keep-Alive".to_owned(), "5".to_owned()),
        ];
        assert_eq!(
            String::from_utf8(rewrite_head("GET / HTTP/1.1", &headers)).unwrap(),
            "GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n"
        );
        let page = String::from_utf8(html_response("403 Forbidden", "<b>&")).unwrap();
        assert!(page.starts_with("HTTP/1.1 403 Forbidden\r\n"));
        assert!(page.ends_with("PeerDesk：&lt;b&gt;&amp;</p>"));
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// 一个本机的“源站”：记下收到的请求，回一段固定的应答，然后关连接。
    async fn origin(reply: &'static [u8]) -> (SocketAddr, mpsc::UnboundedReceiver<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut got = Vec::new();
                    let mut buf = [0u8; 4096];
                    // 读到请求头结束再多等一点请求体。
                    loop {
                        let n = tokio::time::timeout(Duration::from_millis(200), s.read(&mut buf))
                            .await
                            .unwrap_or(Ok(0))
                            .unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        got.extend_from_slice(&buf[..n]);
                    }
                    tx.send(got).unwrap();
                    s.write_all(reply).await.unwrap();
                });
            }
        });
        (addr, rx)
    }

    async fn proxy_with(
        allow: Vec<SocketAddr>,
    ) -> (SocketAddr, JoinHandle<()>, mpsc::UnboundedReceiver<Blocked>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (addr, task) = start(Policy { allow }, tx).await.unwrap();
        (addr, task, rx)
    }

    async fn exchange(proxy: SocketAddr, request: &[u8]) -> String {
        let mut s = TcpStream::connect(proxy).await.unwrap();
        s.write_all(request).await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn plain_http_is_rewritten_and_closed() {
        rt().block_on(async {
            let (origin_addr, mut seen) =
                origin(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nhi").await;
            let (proxy, task, _) = proxy_with(vec![origin_addr]).await;
            let request = format!(
                "POST http://{origin_addr}/form?a=1 HTTP/1.1\r\nHost: {origin_addr}\r\n\
                 Proxy-Connection: keep-alive\r\nContent-Length: 3\r\n\r\nabcGET http://evil/ HTTP/1.1\r\n\r\n"
            );
            let reply = exchange(proxy, request.as_bytes()).await;
            assert_eq!(reply, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi");
            let got = String::from_utf8(seen.recv().await.unwrap()).unwrap();
            assert_eq!(
                got,
                format!("POST /form?a=1 HTTP/1.1\r\nHost: {origin_addr}\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc"),
                "请求体只转 Content-Length 那么多，后面的请求不转"
            );
            task.abort();
        });
    }

    #[test]
    fn body_longer_than_the_first_read_and_chunked_bodies() {
        rt().block_on(async {
            let (origin_addr, mut seen) = origin(b"HTTP/1.1 204 No Content\r\n\r\n").await;
            let (proxy, task, _) = proxy_with(vec![origin_addr]).await;
            // 请求体分两次到：先头，再体。
            let mut s = TcpStream::connect(proxy).await.unwrap();
            s.write_all(format!("PUT http://{origin_addr}/ HTTP/1.1\r\nContent-Length: 5\r\n\r\nab").as_bytes())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            s.write_all(b"cde").await.unwrap();
            let mut reply = String::new();
            tokio::io::BufReader::new(&mut s).read_line(&mut reply).await.unwrap();
            assert_eq!(reply, "HTTP/1.1 204 No Content\r\n");
            assert!(String::from_utf8(seen.recv().await.unwrap()).unwrap().ends_with("\r\n\r\nabcde"));
            // 分块的请求体原样转。
            let request = format!(
                "POST http://{origin_addr}/ HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n"
            );
            let mut s = TcpStream::connect(proxy).await.unwrap();
            s.write_all(request.as_bytes()).await.unwrap();
            let got = String::from_utf8(seen.recv().await.unwrap()).unwrap();
            assert!(got.ends_with("\r\n\r\n3\r\nabc\r\n0\r\n\r\n"), "{got}");
            task.abort();
        });
    }

    #[test]
    fn odd_response_heads_pass_through() {
        rt().block_on(async {
            let (origin_addr, _seen) = origin(b"\xff\xfe weird\r\n\r\nbody").await;
            let (proxy, task, _) = proxy_with(vec![origin_addr]).await;
            let reply = exchange(
                proxy,
                format!("GET http://{origin_addr}/ HTTP/1.1\r\n\r\n").as_bytes(),
            )
            .await;
            assert!(reply.ends_with(" weird\r\n\r\nbody"), "{reply:?}");
            // 源站没回完整的头就关了：Chrome 那边也是连接直接关闭。
            let (origin_addr, _seen) = origin(b"HTTP/1.1 200").await;
            let (proxy2, task2, _) = proxy_with(vec![origin_addr]).await;
            let reply = exchange(
                proxy2,
                format!("GET http://{origin_addr}/ HTTP/1.1\r\n\r\n").as_bytes(),
            )
            .await;
            assert_eq!(reply, "");
            task.abort();
            task2.abort();
        });
    }

    #[test]
    fn connect_tunnels_bytes_both_ways() {
        rt().block_on(async {
            // 回声服务器。
            let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let echo_addr = echo.local_addr().unwrap();
            let echo_task = tokio::spawn(async move {
                let (mut s, _) = echo.accept().await.unwrap();
                let (mut r, mut w) = s.split();
                tokio::io::copy(&mut r, &mut w).await.unwrap();
            });
            let (proxy, task, _) = proxy_with(vec![echo_addr]).await;
            let mut s = TcpStream::connect(proxy).await.unwrap();
            s.write_all(format!("CONNECT {echo_addr} HTTP/1.1\r\nHost: x\r\n\r\nearly").as_bytes())
                .await
                .unwrap();
            let mut buf = vec![0u8; 39 + 5];
            s.read_exact(&mut buf).await.unwrap();
            assert_eq!(
                &buf[..],
                b"HTTP/1.1 200 Connection Established\r\n\r\nearly"
            );
            s.write_all(b"ping").await.unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"ping");
            // 浏览器关掉连接：代理把关闭传给对面，回声服务器读到结束。
            drop(s);
            tokio::time::timeout(Duration::from_secs(5), echo_task)
                .await
                .unwrap()
                .unwrap();
            task.abort();
        });
    }

    #[test]
    fn private_and_local_targets_are_refused_and_reported() {
        rt().block_on(async {
            let (proxy, task, mut blocked) = proxy_with(Vec::new()).await;
            for (request, host, port, reason) in [
                (
                    "CONNECT 127.0.0.1:443 HTTP/1.1\r\n\r\n",
                    "127.0.0.1",
                    443,
                    Forbidden::Loopback,
                ),
                (
                    "CONNECT [::1]:443 HTTP/1.1\r\n\r\n",
                    "::1",
                    443,
                    Forbidden::Loopback,
                ),
                (
                    "GET http://10.1.2.3/ HTTP/1.1\r\n\r\n",
                    "10.1.2.3",
                    80,
                    Forbidden::Private,
                ),
                (
                    "GET http://192.168.1.1:8080/ HTTP/1.1\r\n\r\n",
                    "192.168.1.1",
                    8080,
                    Forbidden::Private,
                ),
                (
                    "GET http://169.254.169.254/latest/ HTTP/1.1\r\n\r\n",
                    "169.254.169.254",
                    80,
                    Forbidden::LinkLocal,
                ),
                // 域名也一样：解析出来是本机。
                (
                    "GET http://localhost:9/ HTTP/1.1\r\n\r\n",
                    "localhost",
                    9,
                    Forbidden::Loopback,
                ),
            ] {
                let reply = exchange(proxy, request.as_bytes()).await;
                assert!(
                    reply.starts_with("HTTP/1.1 403 Forbidden\r\n"),
                    "{request}: {reply}"
                );
                assert!(reply.contains(reason.reason()), "{reply}");
                assert_eq!(
                    blocked.recv().await.unwrap(),
                    Blocked {
                        host: host.into(),
                        port,
                        reason
                    }
                );
            }
            task.abort();
        });
    }

    #[test]
    fn bad_requests_and_unreachable_targets() {
        rt().block_on(async {
            let (proxy, task, _) = proxy_with(Vec::new()).await;
            let reply = exchange(proxy, b"NONSENSE\r\n\r\n").await;
            assert!(reply.starts_with("HTTP/1.1 400 Bad Request"), "{reply}");
            let reply = exchange(proxy, b"GET https://a.com/ HTTP/1.1\r\n\r\n").await;
            assert!(reply.contains("代理只转发 http 地址和 CONNECT"), "{reply}");
            let reply = exchange(proxy, b"CONNECT nohost HTTP/1.1\r\n\r\n").await;
            assert!(reply.starts_with("HTTP/1.1 400"), "{reply}");
            // 解析不到的域名：502，并说明原因。
            let reply = exchange(proxy, b"CONNECT no-such-host.invalid:443 HTTP/1.1\r\n\r\n").await;
            assert!(reply.starts_with("HTTP/1.1 502 Bad Gateway"), "{reply}");
            // 头没发完就断开：什么都不回。
            let mut s = TcpStream::connect(proxy).await.unwrap();
            s.write_all(b"GET http://a/ HTTP/1.1\r\n").await.unwrap();
            s.shutdown().await.unwrap();
            let mut out = Vec::new();
            s.read_to_end(&mut out).await.unwrap();
            assert!(out.is_empty());
            // 头太长：断开。
            let mut s = TcpStream::connect(proxy).await.unwrap();
            let _ = s.write_all(&vec![b'a'; MAX_HEAD + 5000]).await;
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out).await;
            assert!(out.is_empty());
            task.abort();
        });
    }

    #[test]
    fn refused_ports_and_mixed_resolution() {
        rt().block_on(async {
            // 许可的地址但没人监听：连不上，502。
            let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let dead = free.local_addr().unwrap();
            drop(free);
            let policy = Policy { allow: vec![dead] };
            let refused = connect_checked("127.0.0.1", dead.port(), &policy).await;
            assert!(
                matches!(&refused, Err(Refusal::Failed(why)) if why.contains("连不上")),
                "{refused:?}"
            );
            // 一个许可、一个不许可：跳过不许可的。localhost 在有 IPv6 的机器上解析出 ::1 和 127.0.0.1。
            let ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let ok_addr = ok.local_addr().unwrap();
            let policy = Policy {
                allow: vec![ok_addr],
            };
            assert!(connect_checked("localhost", ok_addr.port(), &policy)
                .await
                .is_ok());
            assert_eq!(
                connect_checked("localhost", ok_addr.port(), &Policy::default())
                    .await
                    .unwrap_err(),
                Refusal::Blocked(Forbidden::Loopback)
            );
        });
    }

    #[test]
    fn head_reader_limits() {
        rt().block_on(async {
            let mut data = &b"GET / HTTP/1.1\r\n\r\nrest"[..];
            let (head, rest) = read_head(&mut data).await.unwrap();
            assert_eq!(head, b"GET / HTTP/1.1");
            assert_eq!(rest, b"rest");
            let big = vec![b'a'; MAX_HEAD + 10];
            let err = read_head(&mut &big[..]).await.unwrap_err();
            assert!(err.to_string().contains("太长"));
            let err = read_head(&mut &b"GET"[..]).await.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
        });
    }
}
