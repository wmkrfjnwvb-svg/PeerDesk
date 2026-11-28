//! 退出检测状态机：shell 什么时候算“结束了”，要不要主动释放 PTY。
//!
//! 为什么不能只看读线程的 EOF：Windows 的 ConPTY 在子进程退出后输出管道并不会结束，要等
//! `ClosePseudoConsole`（portable-pty 里是丢掉 master，`win/psuedocon.rs` 的 `Drop`）才关；
//! Unix 上如果 shell 留下了后台作业占着从端，EOF 也要等到作业结束。所以以进程句柄为准：
//!
//! ```text
//!   Running ──查到进程已退出──▶ Draining ──EOF，或静默 200 毫秒──▶ Finished
//!      │                                    （静默收尾时要释放 PTY，让读线程结束）
//!      └──EOF 后 2 秒还查不到退出码──▶ Finished（退出码按 0）
//! ```
//!
//! 每个状态都有出口：`Running` 靠进程退出或 EOF 加超时；`Draining` 靠 EOF 或静默超时；
//! `Finished` 是终点。纯逻辑，时间（毫秒）由调用者传入。

/// 进程退出后，输出静默多久（毫秒）就认为剩下的输出已经读完。
pub const DRAIN_QUIET_MS: u64 = 200;
/// 读线程 EOF 之后，最多等多久拿退出码（毫秒）。
pub const EOF_WAIT_MS: u64 = 2000;

/// 状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 进程还在（或还没查到它退出）。
    Running,
    /// 进程已经退出，在等剩下的输出读完。
    Draining {
        /// 退出码。
        code: i32,
        /// 第一次查到进程已退出的时刻。
        since_ms: u64,
    },
    /// 已经作出结论。
    Finished,
}

/// 结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// 退出码。
    pub code: i32,
    /// 需要主动释放 PTY（读线程还没 EOF，要靠释放让它结束）。
    pub release: bool,
}

/// 退出检测。
#[derive(Debug, Clone, Copy)]
pub struct ExitWatch {
    state: State,
    eof_at: Option<u64>,
    last_output_ms: u64,
}

impl Default for ExitWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl ExitWatch {
    /// 新建。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: State::Running,
            eof_at: None,
            last_output_ms: 0,
        }
    }

    /// 当前状态。
    #[must_use]
    pub const fn state(&self) -> State {
        self.state
    }

    /// 还要不要去问进程退出码。
    #[must_use]
    pub const fn wants_poll(&self) -> bool {
        !matches!(self.state, State::Finished)
    }

    /// 读到了输出。
    pub const fn on_output(&mut self, now_ms: u64) {
        self.last_output_ms = now_ms;
    }

    /// 读线程 EOF。
    pub const fn on_eof(&mut self, now_ms: u64) {
        if self.eof_at.is_none() {
            self.eof_at = Some(now_ms);
        }
    }

    /// 定时：`code` 是向进程句柄问到的退出码（还在运行为 `None`）。有结论时返回它，之后不再返回。
    pub fn poll(&mut self, now_ms: u64, code: Option<i32>) -> Option<Verdict> {
        if self.state == State::Running {
            if let Some(code) = code {
                self.state = State::Draining {
                    code,
                    since_ms: now_ms,
                };
            }
        }
        let verdict = match self.state {
            State::Draining { code, since_ms } => {
                let quiet =
                    now_ms.saturating_sub(self.last_output_ms.max(since_ms)) >= DRAIN_QUIET_MS;
                (self.eof_at.is_some() || quiet).then_some(Verdict {
                    code,
                    release: self.eof_at.is_none(),
                })
            }
            State::Running => self
                .eof_at
                .filter(|at| now_ms.saturating_sub(*at) >= EOF_WAIT_MS)
                .map(|_| Verdict {
                    code: 0,
                    release: false,
                }),
            State::Finished => None,
        };
        if verdict.is_some() {
            self.state = State::Finished;
        }
        verdict
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_style_eof_then_exit_code() {
        let mut w = ExitWatch::new();
        assert!(w.wants_poll());
        w.on_output(10);
        w.on_eof(20);
        w.on_eof(25);
        // EOF 了，进程还没查到退出：等。
        assert_eq!(w.poll(30, None), None);
        assert_eq!(w.state(), State::Running);
        // 查到了：EOF 已经有，立刻结论，不需要释放。
        assert_eq!(
            w.poll(40, Some(7)),
            Some(Verdict {
                code: 7,
                release: false
            })
        );
        assert_eq!(w.state(), State::Finished);
        assert!(!w.wants_poll());
        assert_eq!(w.poll(50, Some(7)), None, "只给一次结论");
    }

    #[test]
    fn conpty_style_process_exits_without_eof() {
        let mut w = ExitWatch::new();
        w.on_output(0);
        assert_eq!(w.poll(100, None), None);
        // 进程退出了，但还在输出（shell 最后的几行）：继续等静默。
        assert_eq!(w.poll(200, Some(3)), None);
        assert_eq!(
            w.state(),
            State::Draining {
                code: 3,
                since_ms: 200
            }
        );
        w.on_output(300);
        assert_eq!(w.poll(450, Some(3)), None, "距最后一次输出还不到 200 毫秒");
        // 静默够了：结论，并要求释放 PTY。
        assert_eq!(
            w.poll(500, Some(3)),
            Some(Verdict {
                code: 3,
                release: true
            })
        );
        // 释放之后读线程 EOF，不影响结论。
        w.on_eof(520);
        assert_eq!(w.poll(600, Some(3)), None);
    }

    #[test]
    fn draining_ends_at_once_when_eof_arrives_first() {
        let mut w = ExitWatch::new();
        w.on_output(0);
        assert_eq!(w.poll(10, Some(0)), None);
        w.on_eof(50);
        assert_eq!(
            w.poll(60, Some(0)),
            Some(Verdict {
                code: 0,
                release: false
            })
        );
    }

    #[test]
    fn quiet_is_counted_from_the_exit_when_nothing_was_ever_printed() {
        let mut w = ExitWatch::new();
        assert_eq!(w.poll(5000, Some(1)), None);
        assert_eq!(w.poll(5199, Some(1)), None);
        assert_eq!(
            w.poll(5200, Some(1)),
            Some(Verdict {
                code: 1,
                release: true
            })
        );
    }

    #[test]
    fn eof_without_any_exit_code_gives_up_after_two_seconds() {
        let mut w = ExitWatch::new();
        w.on_eof(100);
        assert_eq!(w.poll(2099, None), None);
        assert_eq!(
            w.poll(2100, None),
            Some(Verdict {
                code: 0,
                release: false
            })
        );
        assert_eq!(w.state(), State::Finished);
        // 没有 EOF、进程也没退出：一直等（会话还活着）。
        let mut alive = ExitWatch::default();
        assert_eq!(alive.poll(1_000_000, None), None);
        assert_eq!(alive.state(), State::Running);
    }
}
