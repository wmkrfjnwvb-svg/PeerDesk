//! 软件 H.264 每次任务的决策。记录分支和标量，不接收画面、码流、抽样、路径或错误文本。
use crate::qp::{Choice, Kind};
use peerdesk_core::time::Time;
use std::cell::RefCell;
use std::fmt::{self, Display, Write};

thread_local! {
    static CAPTURE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 只收集当前线程在 `run` 内的编码决策。E2E 单线程回放使用，不替换全局日志器。
/// 嵌套调用只交给最内层，正常退出和展开栈时都恢复原作用域。
pub fn with_h264_encode_log<T>(run: impl FnOnce() -> T) -> (T, String) {
    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CAPTURE.set(self.0.take());
        }
    }
    let _restore = Restore(CAPTURE.replace(Some(String::new())));
    (run(), CAPTURE.take().unwrap_or_default())
}

pub(super) fn record(id: u32, at: Option<Time>, fields: fmt::Arguments<'_>) {
    let captured = CAPTURE.with_borrow_mut(|slot| {
        let Some(text) = slot else { return false };
        let _ = writeln!(
            text,
            "frame_id={id} at_us={} {fields}",
            Value(at.map(Time::micros))
        );
        true
    });
    if !captured {
        log::trace!(target: "peerdesk::h264_encode", "frame_id={id} at_us={} {fields}", Value(at.map(Time::micros)));
    }
}

pub(super) struct Value<T>(pub Option<T>);

impl<T: Display> Display for Value<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(value) => value.fmt(f),
            None => f.write_str("NA"),
        }
    }
}

pub(super) struct Plan {
    pub kind: Kind,
    pub fresh: bool,
    pub force_key: bool,
    pub rate_from_sender: bool,
    pub bps: u64,
    pub target: u64,
    pub limit: &'static str,
    pub allowed: u64,
    pub cap: Option<u8>,
    pub choice: Choice,
}

impl Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let c = self.choice;
        write!(f, "kind={:?} fresh={} force_key={} rate_from_sender={} bps={} target={} limit={} allowed={} cap={} source={} candidate={} selected={}",
            self.kind, self.fresh, self.force_key, self.rate_from_sender, self.bps, self.target, self.limit, self.allowed, Value(self.cap), c.source, c.candidate, c.qp)?;
        if let Some(s) = c.step {
            write!(
                f,
                " step_top={} step_floor={} step_limit={} step_last_bytes={} step_stop={}",
                s.top,
                s.floor,
                Value(s.limit),
                Value(s.last_bytes),
                s.stop
            )?;
            #[cfg(feature = "h264-refine-model")]
            if self.kind == Kind::Refine {
                write!(
                    f,
                    " step_first_bytes={} step_detail={}",
                    Value(s.first_bytes),
                    s.step_detail
                )?;
            }
        }
        Ok(())
    }
}
