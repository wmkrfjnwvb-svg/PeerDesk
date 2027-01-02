//! QUIC 库内部的少见事件：密钥轮换、解不开的包、无状态重置、认不出的包。
//!
//! 库不给这些事件计数，只在调试级别的 `tracing` 事件里说。这里装一个很小的接收器，只放行这几处
//! （`tracing` 按调用点缓存“要不要”，其余调用点几乎不花时间），记成整个进程的累计数；
//! 每秒的统计行取走增量，有才写一行，所以日志不会被刷屏。
//!
//! 装了全局接收器以后，`tracing` 不再把别的库（例如窗口库）的事件转给 `log`，所以由这里照转。

use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Once;

use tracing_core::field::{Field, Visit};
use tracing_core::span::{Attributes, Id, Record};
use tracing_core::{Dispatch, Event, Interest, Level, LevelFilter, Metadata, Subscriber};

/// 要数的事件：名字（写进日志）和认它的那句话（quinn-proto 0.11 的原文开头）。
const KINDS: [(&str, &str); 6] = [
    ("本端发起密钥轮换", "routine key update"),
    ("解不开的包", "failed to authenticate packet"),
    ("收到无状态重置", "got stateless reset"),
    ("发出无状态重置", "sending stateless reset"),
    ("不属于任何连接的包", "packet for unrecognized connection"),
    (
        "不属于任何连接的包（非首包）",
        "ignoring non-initial packet for unknown connection",
    ),
];

static COUNTS: [AtomicU64; KINDS.len()] = [const { AtomicU64::new(0) }; KINDS.len()];

/// 这句话是第几种事件。
fn kind_of(message: &str) -> Option<usize> {
    KINDS.iter().position(|(_, text)| message.starts_with(text))
}

/// 取走上次以来的增量，写成一行；什么都没发生时为 `None`。
#[must_use]
pub fn take_line() -> Option<String> {
    let mut line = String::new();
    for ((name, _), count) in KINDS.iter().zip(&COUNTS) {
        let n = count.swap(0, Ordering::Relaxed);
        if n > 0 {
            let _ = write!(
                line,
                "{}{name} {n} 次",
                if line.is_empty() { "" } else { "，" }
            );
        }
    }
    (!line.is_empty()).then(|| format!("QUIC 事件（整个进程，上次以来）：{line}"))
}

/// 装上接收器（整个进程一次）。已经有别的接收器时不抢，只是没有这些计数。
pub(crate) fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = tracing_core::dispatcher::set_global_default(Dispatch::new(Counter));
    });
}

struct Counter;

/// 事件里的那句话。
#[derive(Default)]
struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            let _ = write!(self.0, "{value:?}");
        } else {
            let _ = write!(self.0, " {}={value:?}", field.name());
        }
    }
}

/// 是不是可能有上面那些事件的调用点。
fn counted(meta: &Metadata<'_>) -> bool {
    *meta.level() == Level::DEBUG
        && matches!(
            meta.target(),
            "quinn_proto::connection"
                | "quinn_proto::connection::packet_builder"
                | "quinn_proto::endpoint"
        )
}

const fn log_level(level: Level) -> log::Level {
    match level {
        Level::ERROR => log::Level::Error,
        Level::WARN => log::Level::Warn,
        Level::INFO => log::Level::Info,
        _ => log::Level::Debug,
    }
}

impl Subscriber for Counter {
    fn register_callsite(&self, meta: &'static Metadata<'static>) -> Interest {
        if self.enabled(meta) {
            Interest::always()
        } else {
            Interest::never()
        }
    }

    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        meta.is_event() && (*meta.level() <= Level::INFO || counted(meta))
    }

    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::DEBUG)
    }

    fn event(&self, event: &Event<'_>) {
        let meta = event.metadata();
        let mut message = Message::default();
        event.record(&mut message);
        if !counted(meta) {
            log::log!(target: meta.target(), log_level(*meta.level()), "{}", message.0);
            return;
        }
        if let Some(count) = kind_of(&message.0).and_then(|i| COUNTS.get(i)) {
            count.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _span: &Id, _values: &Record<'_>) {}
    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}
    fn enter(&self, _span: &Id) {}
    fn exit(&self, _span: &Id) {}
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::{Identity, Node};
    use peerdesk_core::crypto::Policy;
    use std::time::Duration;

    /// 真的连接上：发够 1000 个包必然轮换一次密钥，日志里数得到；认得出库里的原文（升级库时会先在这里露馅）。
    #[tokio::test]
    async fn a_real_connection_reports_its_key_update() {
        let any = "127.0.0.1:0".parse().unwrap();
        let policy = Policy::recommended();
        let bind = || Node::bind(any, &Identity::generate().unwrap(), &policy).unwrap();
        let (a, b) = (bind(), bind());
        let (out, incoming) = tokio::join!(a.connect(b.local_addr().unwrap(), None), b.accept());
        let (out, incoming) = (out.unwrap(), incoming.unwrap().unwrap());
        let mut seen = String::new();
        for _ in 0..60 {
            for _ in 0..25 {
                out.send_raw(vec![7; 1000]).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            seen.push_str(&take_line().unwrap_or_default());
        }
        assert!(seen.contains("本端发起密钥轮换"), "{seen}");
        let stats = incoming.quic_stats();
        assert!(stats.socket_packets >= stats.udp_received, "{stats:?}");
        assert!(stats.peer_packets >= stats.udp_received, "{stats:?}");
        assert!(stats.frames_received > 0);
    }

    #[test]
    fn known_sentences_are_recognised() {
        assert_eq!(kind_of("failed to authenticate packet"), Some(1));
        assert_eq!(
            kind_of("sending stateless reset for ab to 1.2.3.4:5"),
            Some(3)
        );
        assert_eq!(kind_of("frame decoding error"), None);
    }
}
