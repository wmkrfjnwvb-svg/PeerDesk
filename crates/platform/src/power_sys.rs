//! 真的重启、关机：`SystemPower` 的执行器实现，过了保险（[`crate::power::guard`]）就调各系统的接口。
//!
//! 单独成文件的原因：这里的最后一步会**真的重启或关机**，测试不能执行，所以不计覆盖率（见 `scripts/coverage.sh`）。
//! 保险本身、命令的拼法、错误原因的翻译都在 `power.rs`，照常测试；这里的测试只证明在 cargo 里它一定拒绝。

use peerdesk_core::proto::PowerAction;
use peerdesk_net::power::PowerExecutor;

use crate::power::{guard, SystemPower};

impl PowerExecutor for SystemPower {
    fn execute(&self, action: PowerAction) -> Result<(), String> {
        guard(|name| std::env::var_os(name).is_some())?;
        run(action)
    }
}

#[cfg(windows)]
fn run(action: PowerAction) -> Result<(), String> {
    crate::winpower::execute(action)
}

#[cfg(target_os = "macos")]
fn run(action: PowerAction) -> Result<(), String> {
    crate::macpower::execute(action)
}

#[cfg(target_os = "linux")]
fn run(action: PowerAction) -> Result<(), String> {
    crate::linuxpower::execute(action)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn run(_: PowerAction) -> Result<(), String> {
    Err("这个系统不支持远程重启、关机".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 这个测试本身就是在 cargo 里跑的：真执行器必须拒绝，机器不会动。
    #[test]
    fn the_real_executor_never_acts_under_cargo() {
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some() || cfg!(not(test)));
        for action in [PowerAction::Restart, PowerAction::Shutdown] {
            let why = SystemPower.execute(action).unwrap_err();
            assert!(why.contains("开发构建"), "{why}");
        }
    }
}
