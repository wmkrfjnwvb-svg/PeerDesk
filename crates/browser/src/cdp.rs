//! Chrome 调试协议（CDP）的管道客户端。
//!
//! `--remote-debugging-pipe`：Chrome 从 fd 3 读请求、往 fd 4 写应答和事件，每条消息是一段 JSON，
//! 消息之间用一个 `\0` 分隔（Chromium `content/browser/devtools/devtools_pipe_handler.cc`）。
//!
//! - 请求和应答按 `id` 对上；没有 `id`、有 `method` 的是事件，按收到的顺序交给 [`Events`]。
//! - flatten 模式（`Target.attachToTarget` 带 `flatten: true`）下，发给某个标签的请求和它的事件都带
//!   `sessionId`，同一条管道上区分。
//! - 每个请求都有期限（[`Cdp::call_with_timeout`]），到期返回 [`Error::Timeout`]。
//! - 读管道遇到结束或出错（Chrome 退出、崩溃、被杀），所有还在等的请求立刻得到 [`Error::Disconnected`]，
//!   之后的新请求也立刻失败，事件流结束。不会有请求一直挂着。
//!
//! 读、写各用一个线程：管道是阻塞的，而且 Chrome 卡住不读时，写也不能卡住异步任务。

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

use crate::Error;

/// 一条消息的上限。最大的是整页截图（4K 的 PNG 转成 base64 约 30 MB），留足余量。
pub const MAX_MESSAGE: usize = 256 * 1024 * 1024;
/// 读管道时一次读多少。
const READ_CHUNK: usize = 256 * 1024;

/// flatten 模式下一个标签（或其他目标）的会话编号。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub String);

/// Chrome 发来的一个事件。
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// 事件名，例如 `Page.screencastFrame`。
    pub method: String,
    /// 参数。
    pub params: Value,
    /// 来自哪个会话；浏览器本身的事件没有。
    pub session: Option<SessionId>,
}

/// 事件流。连接断开后 [`Events::next`] 返回 `None`。
#[derive(Debug)]
pub struct Events {
    rx: mpsc::UnboundedReceiver<Event>,
}

impl Events {
    /// 下一个事件；连接断了返回 `None`。
    pub async fn next(&mut self) -> Option<Event> {
        self.rx.recv().await
    }
}

/// 连接断开时调用：参数是管道层面的原因，返回最终交给等待者的原因
/// （启动器用它补上 Chrome 的退出码和最后的输出）。
pub type CloseHook = Box<dyn FnOnce(String) -> String + Send>;

/// 一个等待应答的请求。
#[derive(Debug)]
enum Waiter {
    /// 调用方在等。
    Reply {
        method: String,
        tx: oneshot::Sender<Result<Value, Error>>,
    },
    /// 不关心应答（确认帧、放行请求这类“发了就行”的命令）。出错只能丢掉。
    Discard,
}

#[derive(Debug, Default)]
struct Table {
    waiters: HashMap<u64, Waiter>,
    /// 连接断开的原因；断开后不再接受新请求。
    closed: Option<String>,
}

/// 读线程、写线程和调用方共用的状态。
struct Shared {
    table: Mutex<Table>,
    /// 断开时补原因的钩子，只调用一次。
    hook: Mutex<Option<CloseHook>>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("table", &self.table)
            .finish_non_exhaustive()
    }
}

impl Shared {
    fn new(on_close: CloseHook) -> Self {
        Self {
            table: Mutex::new(Table::default()),
            hook: Mutex::new(Some(on_close)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Table> {
        // 锁里只做表操作，不会在持锁时 panic；万一中毒也照常使用数据。
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 读线程或写线程发现管道断了：先让钩子补上原因（Chrome 的退出状态、最后的输出），再标记断开。
    ///
    /// 谁先发现谁调用钩子，调用期间另一个线程在这把锁上等着。不等的话，例如 Chrome 被杀后
    /// 写线程先碰到 Broken pipe、正在等退出状态，读线程读到结束就会抢先用“关闭了调试管道”
    /// 标记断开，用户就看不到 Chrome 是怎么没的。
    fn disconnect(&self, pipe_reason: String) {
        let mut hook = self.hook.lock().unwrap_or_else(PoisonError::into_inner);
        let reason = match hook.take() {
            Some(on_close) => on_close(pipe_reason),
            None => pipe_reason,
        };
        self.close(reason);
    }

    /// 标记断开，所有还在等的请求立刻得到错误。只有第一次的原因有效。
    /// 管道断开走 [`Shared::disconnect`]，这里只管记录和通知。
    fn close(&self, reason: String) {
        let waiters = {
            let mut table = self.lock();
            if table.closed.is_some() {
                return;
            }
            table.closed = Some(reason.clone());
            std::mem::take(&mut table.waiters)
        };
        for waiter in waiters.into_values() {
            if let Waiter::Reply { tx, .. } = waiter {
                let _ = tx.send(Err(Error::Disconnected(reason.clone())));
            }
        }
    }

    fn closed_reason(&self) -> Option<String> {
        self.lock().closed.clone()
    }

    /// 处理一条应答。
    fn reply(&self, id: u64, outcome: Outcome) {
        let waiter = self.lock().waiters.remove(&id);
        match waiter {
            Some(Waiter::Reply { method, tx }) => {
                let result = match outcome {
                    Outcome::Ok(value) => Ok(value),
                    Outcome::Err { code, message } => Err(Error::Protocol {
                        method,
                        code,
                        message,
                    }),
                };
                let _ = tx.send(result);
            }
            // 不关心应答，或者调用方已经超时、放弃了：丢掉。
            Some(Waiter::Discard) | None => {}
        }
    }
}

enum Outcome {
    Ok(Value),
    Err { code: i64, message: String },
}

#[derive(Debug, Deserialize)]
struct Incoming {
    id: Option<u64>,
    method: Option<String>,
    params: Option<Value>,
    result: Option<Value>,
    error: Option<RpcError>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RpcError {
    code: i64,
    message: String,
}

/// 一条 CDP 连接。可以克隆，克隆共用同一条管道；最后一个克隆释放时关闭写端，Chrome 随之退出。
#[derive(Debug, Clone)]
pub struct Cdp {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    shared: Arc<Shared>,
    outgoing: std_mpsc::Sender<Vec<u8>>,
    next_id: AtomicU64,
    timeout: Duration,
}

/// 已经发出、还在等应答的请求（[`Cdp::request`]）。丢掉它就是放弃等待（等待者从表里删掉）。
#[derive(Debug)]
pub struct Pending {
    shared: Arc<Shared>,
    id: u64,
    method: String,
    rx: oneshot::Receiver<Result<Value, Error>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.shared.lock().waiters.remove(&self.id);
    }
}

impl Pending {
    /// 等应答，最多等 `timeout`。
    pub async fn wait(mut self, timeout: Duration) -> Result<Value, Error> {
        match tokio::time::timeout(timeout, &mut self.rx).await {
            Ok(Ok(result)) => result,
            // 等待者被丢掉而没有回音：只会发生在断开时（close 会先发错误，这里是兜底）。
            Ok(Err(_)) => Err(Error::Disconnected(
                self.shared
                    .closed_reason()
                    .unwrap_or_else(|| "连接已关闭".to_owned()),
            )),
            Err(_) => Err(Error::Timeout {
                method: self.method.clone(),
                after_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
            }),
        }
    }
}

impl Cdp {
    /// 在一对管道上建立连接：`from_chrome` 是 Chrome 的 fd 4 的读端，`to_chrome` 是它 fd 3 的写端。
    /// `timeout` 是 [`Cdp::call`] 的默认期限。`on_close` 在连接断开时调用一次。
    pub fn start<R, W>(
        from_chrome: R,
        to_chrome: W,
        timeout: Duration,
        on_close: CloseHook,
    ) -> Result<(Cdp, Events), Error>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        let shared = Arc::new(Shared::new(on_close));
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let (out_tx, out_rx) = std_mpsc::channel::<Vec<u8>>();

        let reader_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("cdp-read".into())
            .spawn(move || {
                read_loop(from_chrome, &reader_shared, &events_tx, MAX_MESSAGE);
            })
            .map_err(|e| Error::io("启动读管道的线程", &e))?;
        let writer_shared = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("cdp-write".into())
            .spawn(move || write_loop(to_chrome, &out_rx, &writer_shared))
            .map_err(|e| Error::io("启动写管道的线程", &e))?;

        Ok((
            Cdp {
                inner: Arc::new(Inner {
                    shared,
                    outgoing: out_tx,
                    next_id: AtomicU64::new(1),
                    timeout,
                }),
            },
            Events { rx: events_rx },
        ))
    }

    /// 默认期限。
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.inner.timeout
    }

    /// 连接是否已经断开，断开的原因。
    #[must_use]
    pub fn closed_reason(&self) -> Option<String> {
        self.inner.shared.closed_reason()
    }

    /// 发一个请求，在默认期限内等应答。`session` 为空时发给浏览器本身。
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
    ) -> Result<Value, Error> {
        self.call_with_timeout(method, params, session, self.inner.timeout)
            .await
    }

    /// 发一个请求，最多等 `timeout`。
    pub async fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        session: Option<&SessionId>,
        timeout: Duration,
    ) -> Result<Value, Error> {
        self.request(method, &params, session)?.wait(timeout).await
    }

    /// 立刻发出一个请求，应答以后再等（[`Pending::wait`]）。几个请求要按顺序发出、又不能一个个等应答时用：
    /// 例如停在加载之前的弹出窗口，`Page.enable` 要等网页放行后才应答（实测），放行的命令得先发出去。
    pub fn request(
        &self,
        method: &str,
        params: &Value,
        session: Option<&SessionId>,
    ) -> Result<Pending, Error> {
        let (tx, rx) = oneshot::channel();
        let id = self.send(
            method,
            params,
            session,
            Waiter::Reply {
                method: method.to_owned(),
                tx,
            },
        )?;
        Ok(Pending {
            shared: Arc::clone(&self.inner.shared),
            id,
            method: method.to_owned(),
            rx,
        })
    }

    /// 发一个请求，不等应答（应答到了直接丢掉）。连接已断开时返回错误。
    pub fn send_detached(
        &self,
        method: &str,
        params: &Value,
        session: Option<&SessionId>,
    ) -> Result<(), Error> {
        self.send(method, params, session, Waiter::Discard)
            .map(|_| ())
    }

    fn send(
        &self,
        method: &str,
        params: &Value,
        session: Option<&SessionId>,
        waiter: Waiter,
    ) -> Result<u64, Error> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        // 用 Value 的 Display 拼：它不会失败（JSON 的值总能写出来），不用处理不存在的编码错误。
        let mut text = format!(
            "{{\"id\":{id},\"method\":{},\"params\":{params}",
            Value::from(method)
        );
        if let Some(session) = session {
            text.push_str(",\"sessionId\":");
            text.push_str(&Value::from(session.0.as_str()).to_string());
        }
        text.push('}');
        let mut bytes = text.into_bytes();
        bytes.push(0);
        {
            let mut table = self.inner.shared.lock();
            if let Some(reason) = &table.closed {
                return Err(Error::Disconnected(reason.clone()));
            }
            table.waiters.insert(id, waiter);
        }
        // 写线程只会在写管道失败后退出，而它退出前已经标记断开、清掉了等待者（包括这一个），
        // 所以发送失败时什么都不用做：等待者已经拿到了错误。
        let _ = self.inner.outgoing.send(bytes);
        Ok(id)
    }
}

/// 把读到的字节按 `\0` 切成一条条消息。
#[derive(Debug)]
pub(crate) struct Splitter {
    buf: Vec<u8>,
    /// `buf` 里这个位置之前已经确认没有 `\0`，下次从这里接着找。
    scanned: usize,
    max: usize,
}

impl Splitter {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            buf: Vec::new(),
            scanned: 0,
            max,
        }
    }

    /// 加入读到的字节，返回其中完整的消息。一条消息超过上限时返回错误。
    pub(crate) fn push(&mut self, data: &[u8]) -> Result<Vec<Vec<u8>>, String> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            let found = self
                .buf
                .get(self.scanned..)
                .and_then(|rest| rest.iter().position(|b| *b == 0));
            match found {
                Some(offset) => {
                    let end = self.scanned + offset;
                    let mut message: Vec<u8> = self.buf.drain(..=end).collect();
                    message.pop();
                    self.scanned = 0;
                    if message.len() > self.max {
                        return Err(too_large(message.len(), self.max));
                    }
                    out.push(message);
                }
                None => {
                    self.scanned = self.buf.len();
                    if self.buf.len() > self.max {
                        return Err(too_large(self.buf.len(), self.max));
                    }
                    return Ok(out);
                }
            }
        }
    }
}

fn too_large(len: usize, max: usize) -> String {
    format!("一条消息超过 {len} 字节，上限是 {max}")
}

fn read_loop<R: Read>(
    mut from_chrome: R,
    shared: &Shared,
    events: &mpsc::UnboundedSender<Event>,
    max: usize,
) {
    let mut splitter = Splitter::new(max);
    let mut chunk = vec![0u8; READ_CHUNK];
    let reason = loop {
        let n = match from_chrome.read(&mut chunk) {
            Ok(0) => break "Chrome 关闭了调试管道".to_owned(),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => break format!("读调试管道出错：{e}"),
        };
        let messages = match splitter.push(chunk.get(..n).unwrap_or_default()) {
            Ok(messages) => messages,
            Err(reason) => break reason,
        };
        if let Some(reason) = messages
            .iter()
            .find_map(|m| dispatch(m, shared, events).err())
        {
            break reason;
        }
    };
    shared.disconnect(reason);
    // 返回时 events 的发送端随之释放，事件流结束。
}

/// 处理一条消息。消息不符合协议时返回原因：管道里的数据已经不可信，整条连接关掉。
fn dispatch(
    bytes: &[u8],
    shared: &Shared,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<(), String> {
    let msg: Incoming = serde_json::from_slice(bytes).map_err(|e| {
        let head = String::from_utf8_lossy(bytes.get(..120).unwrap_or(bytes));
        format!("Chrome 发来的消息不是 JSON（{e}）：{head}")
    })?;
    match (msg.id, msg.method) {
        (Some(id), _) => {
            let outcome = match msg.error {
                Some(err) => Outcome::Err {
                    code: err.code,
                    message: err.message,
                },
                None => Outcome::Ok(msg.result.unwrap_or(Value::Null)),
            };
            shared.reply(id, outcome);
        }
        (None, Some(method)) => {
            // 没人收事件（调用方把事件流丢了）时直接丢掉。
            let _ = events.send(Event {
                method,
                params: msg.params.unwrap_or(Value::Null),
                session: msg.session_id.map(SessionId),
            });
        }
        (None, None) => return Err("Chrome 发来的消息既不是应答也不是事件".to_owned()),
    }
    Ok(())
}

fn write_loop<W: Write>(mut to_chrome: W, rx: &std_mpsc::Receiver<Vec<u8>>, shared: &Shared) {
    // 所有 Cdp 都释放后 rx 结束，返回时关掉写端。
    for message in rx {
        if let Err(e) = to_chrome
            .write_all(&message)
            .and_then(|()| to_chrome.flush())
        {
            shared.disconnect(format!("写调试管道出错：{e}"));
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::future::Future;
    use std::io::{BufRead, BufReader};

    /// 假的 Chrome：从 `rx` 读请求，按 `script` 回话。返回连接和测试这一端。
    struct Fake {
        /// 测试往这里写“Chrome 发来的消息”。
        to_client: std::io::PipeWriter,
        /// 测试从这里读客户端发出的请求。
        from_client: BufReader<std::io::PipeReader>,
    }

    impl Fake {
        fn start(timeout: Duration) -> (Cdp, Events, Fake, std_mpsc::Receiver<String>) {
            let (client_read, to_client) = std::io::pipe().unwrap();
            let (from_client, client_write) = std::io::pipe().unwrap();
            let (closed_tx, closed_rx) = std_mpsc::channel();
            let (cdp, events) = Cdp::start(
                client_read,
                client_write,
                timeout,
                Box::new(move |reason| {
                    let _ = closed_tx.send(reason.clone());
                    format!("{reason}（补充）")
                }),
            )
            .unwrap();
            (
                cdp,
                events,
                Fake {
                    to_client,
                    from_client: BufReader::new(from_client),
                },
                closed_rx,
            )
        }

        fn request(&mut self) -> Value {
            let mut buf = Vec::new();
            self.from_client.read_until(0, &mut buf).unwrap();
            assert_eq!(buf.pop(), Some(0), "每条请求以 \\0 结尾");
            serde_json::from_slice(&buf).unwrap()
        }

        fn send(&mut self, v: &Value) {
            let mut bytes = serde_json::to_vec(v).unwrap();
            bytes.push(0);
            self.to_client.write_all(&bytes).unwrap();
        }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
    }

    #[test]
    fn replies_are_matched_by_id_even_out_of_order() {
        rt().block_on(async {
            let (cdp, _events, mut fake, _) = Fake::start(Duration::from_secs(5));
            let session = SessionId("S1".into());
            let a = tokio::spawn({
                let cdp = cdp.clone();
                async move { cdp.call("A.a", json!({"x": 1}), None).await }
            });
            let first = tokio::task::spawn_blocking(move || {
                let first = fake.request();
                (fake, first)
            })
            .await
            .unwrap();
            let (mut fake, first) = first;
            assert_eq!(first["method"], "A.a");
            assert_eq!(first["params"], json!({"x": 1}));
            assert!(first.get("sessionId").is_none(), "发给浏览器本身的不带会话");
            let b = tokio::spawn({
                let cdp = cdp.clone();
                let session = session.clone();
                async move { cdp.call("B.b", json!({}), Some(&session)).await }
            });
            let (mut fake, second) = tokio::task::spawn_blocking(move || {
                let second = fake.request();
                (fake, second)
            })
            .await
            .unwrap();
            assert_eq!(second["sessionId"], "S1");
            // 先回第二个，再回第一个。
            fake.send(&json!({"id": second["id"], "result": {"b": true}, "sessionId": "S1"}));
            fake.send(&json!({"id": first["id"], "result": {"a": true}}));
            assert_eq!(b.await.unwrap().unwrap(), json!({"b": true}));
            assert_eq!(a.await.unwrap().unwrap(), json!({"a": true}));
            assert_eq!(cdp.timeout(), Duration::from_secs(5));
            assert_eq!(cdp.closed_reason(), None);
        });
    }

    #[test]
    fn errors_events_and_missing_result() {
        rt().block_on(async {
            let (cdp, mut events, fake, _) = Fake::start(Duration::from_secs(5));
            let fake = Arc::new(Mutex::new(fake));
            let peer = Arc::clone(&fake);
            let answer = tokio::task::spawn_blocking(move || {
                let mut f = peer.lock().unwrap();
                let r1 = f.request();
                // 事件夹在应答中间，按顺序交出去。
                f.send(
                    &json!({"method": "Page.loadEventFired", "params": {"t": 1}, "sessionId": "S"}),
                );
                f.send(&json!({"method": "Target.targetCreated"}));
                f.send(
                    &json!({"id": r1["id"], "error": {"code": -32601, "message": "没有这个方法"}}),
                );
                let r2 = f.request();
                f.send(&json!({"id": r2["id"]}));
                // 没人等的应答（例如已经超时的）直接丢掉。
                f.send(&json!({"id": 999_999, "result": {}}));
            });
            let err = cdp.call("No.such", json!({}), None).await.unwrap_err();
            assert_eq!(
                err,
                Error::Protocol {
                    method: "No.such".into(),
                    code: -32601,
                    message: "没有这个方法".into()
                }
            );
            assert_eq!(
                cdp.call("Empty.reply", json!({}), None).await.unwrap(),
                Value::Null
            );
            answer.await.unwrap();
            let e1 = events.next().await.unwrap();
            assert_eq!(e1.method, "Page.loadEventFired");
            assert_eq!(e1.session, Some(SessionId("S".into())));
            assert_eq!(e1.params, json!({"t": 1}));
            let e2 = events.next().await.unwrap();
            assert_eq!(
                (e2.method.as_str(), e2.session, e2.params),
                ("Target.targetCreated", None, Value::Null)
            );
        });
    }

    #[test]
    fn a_request_without_reply_times_out_and_is_forgotten() {
        rt().block_on(async {
            let (cdp, _events, fake, _) = Fake::start(Duration::from_millis(50));
            let err = cdp.call("Slow.call", json!({}), None).await.unwrap_err();
            assert_eq!(
                err,
                Error::Timeout {
                    method: "Slow.call".into(),
                    after_ms: 50
                }
            );
            assert!(
                cdp.inner.shared.lock().waiters.is_empty(),
                "超时的请求不留在表里"
            );
            // 超时后迟到的应答丢掉，不影响后面的请求。
            let mut fake = fake;
            let r = fake.request();
            fake.send(&json!({"id": r["id"], "result": {}}));
            drop(fake);
        });
    }

    #[test]
    fn pipe_end_fails_every_waiting_request_and_later_ones() {
        rt().block_on(async {
            let (cdp, mut events, fake, closed) = Fake::start(Duration::from_secs(30));
            let waiting: Vec<_> = (0..3)
                .map(|i| {
                    let cdp = cdp.clone();
                    tokio::spawn(async move { cdp.call(&format!("W.{i}"), json!({}), None).await })
                })
                .collect();
            // 等三条请求都发出去，再让“Chrome”退出：读端得到结束。
            let fake = tokio::task::spawn_blocking(move || {
                let mut fake = fake;
                for _ in 0..3 {
                    fake.request();
                }
                fake
            })
            .await
            .unwrap();
            let started = std::time::Instant::now();
            drop(fake);
            for w in waiting {
                let err = w.await.unwrap().unwrap_err();
                assert_eq!(
                    err,
                    Error::Disconnected("Chrome 关闭了调试管道（补充）".into())
                );
            }
            assert!(started.elapsed() < Duration::from_secs(5), "不等到期限");
            assert_eq!(closed.recv().unwrap(), "Chrome 关闭了调试管道");
            assert_eq!(events.next().await, None, "事件流结束");
            let err = cdp.call("After.close", json!({}), None).await.unwrap_err();
            assert!(matches!(err, Error::Disconnected(_)));
            let err = cdp
                .send_detached("After.close", &json!({}), None)
                .unwrap_err();
            assert!(matches!(err, Error::Disconnected(_)));
        });
    }

    #[test]
    fn garbage_from_chrome_closes_the_connection_with_the_reason() {
        rt().block_on(async {
            for (bytes, expect) in [
                (&b"not json\0"[..], "不是 JSON"),
                (&b"{\"params\":{}}\0"[..], "既不是应答也不是事件"),
            ] {
                let (cdp, _events, mut fake, _) = Fake::start(Duration::from_secs(30));
                let call = tokio::spawn({
                    let cdp = cdp.clone();
                    async move { cdp.call("X.y", json!({}), None).await }
                });
                fake.to_client.write_all(bytes).unwrap();
                let err = call.await.unwrap().unwrap_err();
                assert!(err.to_string().contains(expect), "{err}");
                assert!(cdp.closed_reason().unwrap().contains(expect));
            }
        });
    }

    #[test]
    fn detached_requests_do_not_wait() {
        rt().block_on(async {
            let (cdp, _events, mut fake, _) = Fake::start(Duration::from_secs(30));
            cdp.send_detached(
                "Page.screencastFrameAck",
                &json!({"sessionId": 3}),
                Some(&SessionId("S".into())),
            )
            .unwrap();
            let (mut fake, r) = tokio::task::spawn_blocking(move || {
                let r = fake.request();
                fake.send(&json!({"id": r["id"], "result": {}}));
                (fake, r)
            })
            .await
            .unwrap();
            assert_eq!(r["method"], "Page.screencastFrameAck");
            assert_eq!(r["sessionId"], "S");
            // 再走一个来回：读线程按顺序处理，这个应答到了，前一个应答一定处理过了。
            let ping = tokio::spawn({
                let cdp = cdp.clone();
                async move { cdp.call("Ping.x", json!({}), None).await }
            });
            tokio::task::spawn_blocking(move || {
                let r = fake.request();
                fake.send(&json!({"id": r["id"], "result": {}}));
            })
            .await
            .unwrap();
            ping.await.unwrap().unwrap();
            // 应答到了也没人等：表是空的。
            assert!(cdp.inner.shared.lock().waiters.is_empty());
        });
    }

    #[test]
    fn write_failure_marks_the_connection_closed() {
        rt().block_on(async {
            let (client_read, _to_client) = std::io::pipe().unwrap();
            let (from_client, client_write) = std::io::pipe().unwrap();
            drop(from_client); // Chrome 那头不读了：写会失败（EPIPE）
            let (cdp, _events) = Cdp::start(
                client_read,
                client_write,
                Duration::from_secs(30),
                Box::new(|r| r),
            )
            .unwrap();
            let err = cdp.call("X.y", json!({}), None).await.unwrap_err();
            let Error::Disconnected(reason) = err else {
                panic!("{err:?}");
            };
            assert!(reason.contains("写调试管道出错"), "{reason}");
            // 断开后，新的请求在发送时就失败。
            let err = cdp.send_detached("X.z", &json!({}), None).unwrap_err();
            assert!(matches!(err, Error::Disconnected(_)), "{err:?}");
        });
    }

    #[test]
    fn messages_are_valid_json_with_escaping() {
        rt().block_on(async {
            let (cdp, _events, mut fake, _) = Fake::start(Duration::from_secs(30));
            let session = SessionId("S\"1".into());
            cdp.send_detached(
                "Input.insertText",
                &json!({"text": "引号\"和\\反斜杠\n"}),
                Some(&session),
            )
            .unwrap();
            let r = tokio::task::spawn_blocking(move || fake.request())
                .await
                .unwrap();
            assert_eq!(r["method"], "Input.insertText");
            assert_eq!(r["params"]["text"], "引号\"和\\反斜杠\n");
            assert_eq!(r["sessionId"], "S\"1");
            assert!(r["id"].as_u64().is_some());
        });
    }

    #[test]
    fn splitter_handles_partial_and_multiple_messages() {
        let mut s = Splitter::new(10);
        assert_eq!(s.push(b"ab").unwrap(), Vec::<Vec<u8>>::new());
        assert_eq!(
            s.push(b"c\0de\0f").unwrap(),
            vec![b"abc".to_vec(), b"de".to_vec()]
        );
        assert_eq!(s.push(b"\0").unwrap(), vec![b"f".to_vec()]);
        assert_eq!(s.push(b"\0").unwrap(), vec![Vec::<u8>::new()]);
        // 超过上限：还没收完时就报错，不无限攒内存。
        let err = s.push(b"0123456789AB").unwrap_err();
        assert!(err.contains("上限是 10"), "{err}");
        let mut s = Splitter::new(3);
        let err = s.push(b"abcd\0").unwrap_err();
        assert!(err.contains("超过 4 字节"), "{err}");
    }

    #[test]
    fn the_first_thread_to_notice_runs_the_hook_and_the_other_waits() {
        // 模拟 Chrome 被杀：写线程先碰到 Broken pipe，钩子正在等退出状态时，读线程读到了结束。
        let (started_tx, started_rx) = std_mpsc::channel();
        let (go_tx, go_rx) = std_mpsc::channel::<()>();
        let calls = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&calls);
        let shared = Arc::new(Shared::new(Box::new(move |reason| {
            counted.fetch_add(1, Ordering::SeqCst);
            started_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            format!("{reason}（被信号 9 结束）")
        })));
        let writer = {
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || shared.disconnect("写调试管道出错：Broken pipe".into()))
        };
        started_rx.recv().unwrap();
        let reader = {
            let shared = Arc::clone(&shared);
            std::thread::spawn(move || shared.disconnect("Chrome 关闭了调试管道".into()))
        };
        std::thread::sleep(Duration::from_millis(50));
        // 钩子还没返回，读线程没有抢先标记断开。
        assert_eq!(shared.closed_reason(), None);
        go_tx.send(()).unwrap();
        writer.join().unwrap();
        reader.join().unwrap();
        assert_eq!(
            shared.closed_reason().unwrap(),
            "写调试管道出错：Broken pipe（被信号 9 结束）"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(format!("{shared:?}").contains("Shared"));
    }

    #[test]
    fn oversized_message_closes_the_connection() {
        let shared = Shared::new(Box::new(|r| r));
        let (events_tx, _rx) = mpsc::unbounded_channel();
        read_loop(&b"0123456789"[..], &shared, &events_tx, 4);
        let reason = shared.closed_reason().unwrap();
        assert!(reason.contains("上限是 4"), "{reason}");
    }

    #[test]
    fn read_errors_and_interrupts() {
        struct Flaky(u32);
        impl Read for Flaky {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                self.0 += 1;
                if self.0 == 1 {
                    Err(std::io::Error::from(ErrorKind::Interrupted))
                } else {
                    Err(std::io::Error::other("坏了"))
                }
            }
        }
        let shared = Shared::new(Box::new(|r| r));
        let (events_tx, _rx) = mpsc::unbounded_channel();
        read_loop(Flaky(0), &shared, &events_tx, MAX_MESSAGE);
        assert_eq!(shared.closed_reason().unwrap(), "读调试管道出错：坏了");
        // 只认第一次的原因。
        shared.close("后来的".into());
        assert_eq!(shared.closed_reason().unwrap(), "读调试管道出错：坏了");
    }

    #[test]
    fn a_dropped_call_forgets_its_waiter() {
        rt().block_on(async {
            let (cdp, _events, _fake, _) = Fake::start(Duration::from_secs(30));
            let call = cdp.call("Never.answered", json!({}), None);
            // 只轮询一次（请求已登记、已发出），然后丢掉 future。
            let mut call = Box::pin(call);
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(call.as_mut().poll(&mut cx).is_pending());
            assert_eq!(cdp.inner.shared.lock().waiters.len(), 1);
            drop(call);
            assert!(cdp.inner.shared.lock().waiters.is_empty());
        });
    }

    #[test]
    fn sender_dropped_without_answer_reads_as_disconnected() {
        // close() 总是先发错误；这里模拟等待者被直接丢掉的兜底路径。
        rt().block_on(async {
            let (cdp, _events, _fake, _) = Fake::start(Duration::from_secs(30));
            let call = tokio::spawn({
                let cdp = cdp.clone();
                async move { cdp.call("X.y", json!({}), None).await }
            });
            loop {
                let removed = {
                    let mut table = cdp.inner.shared.lock();
                    let id = table.waiters.keys().next().copied();
                    id.and_then(|id| table.waiters.remove(&id))
                };
                if removed.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let err = call.await.unwrap().unwrap_err();
            assert_eq!(err, Error::Disconnected("连接已关闭".into()));
        });
    }
}
