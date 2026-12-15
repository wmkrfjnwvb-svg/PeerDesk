//! 仅供单线程仿真。算法不读取追踪状态、文件或系统时钟。调用方提供时钟和记录器。
use super::{Time, TraceId};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keys {
    pub frame: Option<u32>,
    pub media: Option<u32>,
    pub feedback: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
pub enum Key {
    None,
    Frame(u32),
    Media(u32, Option<u32>),
    Feedback(u32),
}

impl Keys {
    fn with(mut self, key: Key) -> Self {
        match key {
            Key::None => {}
            Key::Frame(id) => self.frame = Some(id),
            Key::Media(seq, id) => {
                self.media = Some(seq);
                self.frame = id;
            }
            Key::Feedback(seq) => self.feedback = Some(seq),
        }
        self
    }
}

#[derive(Debug)]
pub struct Row<'a> {
    pub trace: TraceId,
    pub at: Time,
    pub step: u64,
    pub call: u64,
    pub parent: u64,
    pub phase: &'static str,
    pub label: &'static str,
    pub keys: Keys,
    pub detail: &'a str,
}

pub trait Observer {
    fn clock(&self, now: Time);
    fn record(&self, row: Row<'_>);
}

#[derive(Debug, Clone, Copy, Default)]
struct Context {
    call: u64,
    parent: u64,
    label: &'static str,
    keys: Keys,
}
struct State {
    trace: TraceId,
    observer: Rc<dyn Observer>,
    at: Time,
    step: u64,
    current: Context,
}
thread_local! {static ACTIVE:Cell<Option<State>>=const{Cell::new(None)};}

// 记录时临时摘下观察器，避免格式化或查询状态递归产生新的调用。
struct Restore(Option<State>);
impl Drop for Restore {
    fn drop(&mut self) {
        ACTIVE.set(self.0.take());
    }
}
fn with_state<T>(read: impl FnOnce(&mut State) -> T) -> Option<T> {
    let mut saved = Restore(Some(ACTIVE.take()?));
    saved.0.as_mut().map(read)
}

pub fn observe<T>(trace: TraceId, observer: Rc<dyn Observer>, run: impl FnOnce() -> T) -> T {
    let state = State {
        trace,
        observer,
        at: Time::ZERO,
        step: 0,
        current: Context::default(),
    };
    let _restore = Restore(ACTIVE.replace(Some(state)));
    run()
}

pub fn advance(at: Time) {
    with_state(|s| {
        if s.at != at {
            s.at = at;
            s.observer.clock(at)
        }
    });
}

impl State {
    fn write(&mut self, phase: &'static str, ctx: Context, detail: &str) {
        self.step += 1;
        self.observer.record(Row {
            trace: self.trace,
            at: self.at,
            step: self.step,
            call: ctx.call,
            parent: ctx.parent,
            label: ctx.label,
            phase,
            keys: ctx.keys,
            detail,
        });
    }
}

#[must_use]
#[derive(Debug)]
pub struct Scope {
    previous: Option<Context>,
    output: std::cell::OnceCell<String>,
}

impl Scope {
    /// 插桩仅对数字、布尔值和 Time 调用。原表达式只求值一次。
    pub fn returning<T: Copy + std::fmt::Debug>(&self, value: T) -> T {
        if self.previous.is_some() {
            let _ = self.output.set(format!("return={value:?}"));
        }
        value
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if let Some(previous) = self.previous {
            with_state(|s| {
                s.write(
                    "exit",
                    s.current,
                    self.output.take().as_deref().unwrap_or_default(),
                );
                s.current = previous;
            });
        }
    }
}

pub fn call(label: &'static str) -> Scope {
    enter(label, Key::None, String::new)
}

pub fn enter(label: &'static str, key: Key, input: impl FnOnce() -> String) -> Scope {
    Scope {
        previous: with_state(|s| {
            let previous = s.current;
            s.current = Context {
                call: s.step + 1,
                parent: previous.call,
                label,
                keys: previous.keys.with(key),
            };
            s.write("enter", s.current, &input());
            previous
        }),
        output: std::cell::OnceCell::new(),
    }
}

/// 事件归属当前函数。只传数字、枚举或原因，绝不传入报文、像素或输入内容。
pub fn event(label: &'static str, key: Key, detail: impl FnOnce() -> String) {
    with_state(|s| {
        let ctx = Context {
            label,
            keys: s.current.keys.with(key),
            ..s.current
        };
        s.write("decision", ctx, &detail());
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    type LogRow = (TraceId, u64, u64, u64, Time, Keys, &'static str);
    #[derive(Default)]
    struct Log(RefCell<Vec<LogRow>>);
    impl Observer for Log {
        fn clock(&self, _: Time) {}
        fn record(&self, r: Row<'_>) {
            self.0
                .borrow_mut()
                .push((r.trace, r.step, r.call, r.parent, r.at, r.keys, r.phase));
        }
    }

    #[test]
    fn scoped_calls_keep_parent_keys_and_never_reenter_the_recorder() {
        let log = Rc::new(Log::default());
        let unexpected = Cell::new(false);
        let key = Key::Media(4128, Some(397));
        let disabled = || {
            unexpected.set(true);
            String::new()
        };
        event("outside", key, disabled);
        observe(TraceId(2), log.clone(), || {
            advance(Time(45));
            let _feedback = enter("feedback", Key::Feedback(542), String::new);
            {
                let _lookup = call("resolve");
                event("decision", key, || {
                    event("printing", Key::None, disabled);
                    String::new()
                });
            }
            advance(Time(46));
        });
        event("after", key, disabled);
        assert!(!unexpected.get());
        let records = log.0.borrow();
        assert_eq!(records.len(), 5);
        let keys = Keys {
            frame: Some(397),
            media: Some(4128),
            feedback: Some(542),
        };
        assert_eq!(
            records[2],
            (TraceId(2), 3, 2, 1, Time(45), keys, "decision")
        );
        assert_eq!(records[3].5.frame, None);
        assert_eq!(
            records[4],
            (
                TraceId(2),
                5,
                1,
                0,
                Time(46),
                Keys::default().with(Key::Feedback(542)),
                "exit"
            )
        );
    }
}
