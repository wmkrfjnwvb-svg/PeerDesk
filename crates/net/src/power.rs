//! 远程重启、关机（见 `docs/research/O-preview-1.0.md` P6）。
//!
//! 一次请求一条流（[`StreamKind::Power`]）：控制端发 [`Control::PowerRequest`]，被控端回
//! [`Control::PowerReply`]。流程和每个状态的出口：
//!
//! 1. 被控端检查：双方协商了 [`Caps::POWER`]、这次连接有输入权限（只能看的连接不行）、本机打开了
//!    “允许对方远程重启、关机”、没有别的电源请求正在进行、有执行器。任何一条不满足：回 `Refused` 加原因，结束。
//! 2. 都满足：先回 `Accepted`（带“重启后 PeerDesk 会不会自己回来”），再弹提示（被控端的人看得见是谁在做什么），
//!    等 [`EXEC_DELAY`]（让答复送到、提示被看到），**再核对一次开关**（等的时候本机的人关掉了就不做），
//!    最后交给 [`PowerExecutor`] 执行。
//! 3. 执行器返回错误（没有权限、策略不允许、系统接口出错）：回 `Failed` 加原因，不静默；
//!    执行器返回成功：关掉流（机器随后就关了）。
//!
//! 接受之后的等待和执行放在独立的任务里，不跟着会话走：控制端点完“重启”马上关了窗口，已经答应的事照样做完。
//!
//! 为什么执行器是注入的：测试里**绝不能**真的重启跑测试的电脑。真正的执行器（`peerdesk-platform` 的
//! `SystemPower`）只在随发布的客户端启动被控端时构造；测试一律用假的。

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::proto::{Caps, Control, PowerAction, PowerOutcome};
use quinn::{RecvStream, SendStream};

use crate::stream::{read_control, write_control, write_kind, StreamKind};
use crate::{Link, NetError};

/// 接受之后到真正执行之间等多久：让答复送到控制端、让本机的人看到提示。
pub const EXEC_DELAY: Duration = Duration::from_secs(3);
/// 被控端等控制端发请求的时间上限。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// 控制端等第一条答复的时间上限。
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// 执行器返回成功后，这么久之内不再接新的请求（机器应当已经在关了；没关的话之后可以再试）。
const BUSY_HOLD: Duration = Duration::from_secs(120);

/// 拒绝的原因：这次连接只能看。
pub const REFUSE_VIEW_ONLY: &str =
    "这次连接只能看、不能操作（没有控制权限），所以不能重启或关闭对方电脑。需要用完全控制的连接";
/// 拒绝的原因：被控端的人没打开开关。
pub const REFUSE_DISABLED: &str =
    "对方的 PeerDesk 没有打开“允许对方远程重启、关机”。要在那台电脑上：设置 → 权限，打开这个开关";
/// 拒绝的原因：这个构建没有执行器。
pub const REFUSE_UNSUPPORTED: &str = "对方这个版本的 PeerDesk 不能重启或关机";
/// 拒绝的原因：已经有一个在进行。
pub const REFUSE_BUSY: &str = "对方已经在重启或关机了，请稍等";
/// 失败的原因：等待期间开关被关掉。
pub const FAIL_SWITCHED_OFF: &str =
    "对方在等待的几秒里关掉了“允许对方远程重启、关机”，所以没有执行";

/// 真正执行电源操作的东西。
///
/// 实现只管调用系统接口、把失败原因说清楚；权限、等待、答复都在 [`serve`]。成功返回时系统可能还没有
/// 开始关闭（只是命令被接受了）。
pub trait PowerExecutor: Send + Sync + fmt::Debug {
    /// 执行。失败时返回给人看的原因（要包含系统的原话和办法）。
    ///
    /// # Errors
    /// 没有权限、策略不允许、系统接口出错。
    fn execute(&self, action: PowerAction) -> Result<(), String>;
}

/// 被控端有人要重启或关机时的通知：（操作，控制端设备的简短标识）。在接受之后、执行之前调用，
/// 界面据此告诉被控端的人“某某正在重启这台电脑”。不能阻塞。
pub type Notice = Arc<dyn Fn(PowerAction, &str) + Send + Sync>;

/// 被控端的电源设置：谁来执行、现在允不允许、重启后会不会回来、通知谁。
#[derive(Clone)]
pub struct PowerSetup {
    executor: Arc<dyn PowerExecutor>,
    /// “允许对方远程重启、关机”开关；每次请求和执行前都看一眼，改了马上生效。
    enabled: Arc<AtomicBool>,
    /// 重启后 PeerDesk 会不会自己上线（装了无人值守服务、开机就启动）。
    returns: bool,
    notice: Option<Notice>,
    delay: Duration,
    /// 执行器返回成功后多久之内不接新的请求。
    hold: Duration,
    /// 有一个已接受的请求在等待或执行。同一个设置的所有会话共用。
    busy: Arc<AtomicBool>,
}

impl fmt::Debug for PowerSetup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PowerSetup")
            .field("executor", &self.executor)
            .field("enabled", &self.enabled.load(Ordering::Relaxed))
            .field("returns", &self.returns)
            .field("delay", &self.delay)
            .finish_non_exhaustive()
    }
}

impl PowerSetup {
    /// 新的设置。`enabled` 是开关（界面改它）；`returns` 见 [`PowerOutcome::Accepted`]。
    #[must_use]
    pub fn new(executor: Arc<dyn PowerExecutor>, enabled: Arc<AtomicBool>, returns: bool) -> Self {
        Self {
            executor,
            enabled,
            returns,
            notice: None,
            delay: EXEC_DELAY,
            hold: BUSY_HOLD,
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 接受请求后通知界面。
    #[must_use]
    pub fn with_notice(mut self, notice: Notice) -> Self {
        self.notice = Some(notice);
        self
    }

    /// 改等待时间（测试用）。
    #[must_use]
    pub const fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// 改“成功之后不接新请求”的时间（测试用）。
    #[must_use]
    pub const fn with_hold(mut self, hold: Duration) -> Self {
        self.hold = hold;
        self
    }

    /// 换一个“重启后会不会回来”的判断（每次连接时按当时的情况重新算）。
    #[must_use]
    pub const fn with_returns(mut self, returns: bool) -> Self {
        self.returns = returns;
        self
    }
}

/// 这次请求能不能做。返回要用的设置，或者拒绝的原因。
fn decide(setup: Option<&PowerSetup>, input_allowed: bool) -> Result<&PowerSetup, &'static str> {
    let setup = setup.ok_or(REFUSE_UNSUPPORTED)?;
    // 先看输入权限：只能看的连接，不管开关怎样都不行，原因也不同（开关是给“完全控制”的人用的）
    if !input_allowed {
        return Err(REFUSE_VIEW_ONLY);
    }
    if !setup.enabled.load(Ordering::Relaxed) {
        return Err(REFUSE_DISABLED);
    }
    // 抢占：同一时刻只接一个
    if setup
        .busy
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(REFUSE_BUSY);
    }
    Ok(setup)
}

async fn reply(send: &mut SendStream, outcome: PowerOutcome) -> Result<(), NetError> {
    write_control(send, &Control::PowerReply { outcome }).await
}

/// 被控端：处理控制端打开的一条电源流（流类型标记已经读掉）。
///
/// `negotiated`：握手协商出了 [`Caps::POWER`]；`input_allowed`：这次连接有输入权限；
/// `peer`：控制端设备的简短标识（给通知用）。拒绝时返回 `Ok`（拒绝是正常的答复，不是错误）。
///
/// # Errors
/// 读不到请求、请求不对、写不出答复。
pub async fn serve(
    mut send: SendStream,
    mut recv: RecvStream,
    setup: Option<&PowerSetup>,
    negotiated: bool,
    input_allowed: bool,
    peer: &str,
) -> Result<(), NetError> {
    let request = tokio::time::timeout(REQUEST_TIMEOUT, read_control(&mut recv))
        .await
        .map_err(|_| NetError::Timeout("等待电源请求"))??;
    let Control::PowerRequest { action } = request else {
        return Err(NetError::Protocol("电源流上的第一条消息必须是电源请求"));
    };
    let decision = if negotiated {
        decide(setup, input_allowed)
    } else {
        Err(REFUSE_UNSUPPORTED)
    };
    let setup = match decision {
        Ok(setup) => setup.clone(),
        Err(why) => {
            crate::note!(warn, "被控：拒绝远程电源请求（{action:?}）：{why}");
            reply(
                &mut send,
                PowerOutcome::Refused {
                    reason: why.to_owned(),
                },
            )
            .await?;
            let _ = send.finish();
            return Ok(());
        }
    };
    // 关机之后没有“回来”：不管有没有无人值守，都不承诺
    let returns = setup.returns && action == PowerAction::Restart;
    if let Err(e) = reply(&mut send, PowerOutcome::Accepted { returns }).await {
        setup.busy.store(false, Ordering::Release);
        return Err(e);
    }
    crate::note!(info, "被控：接受远程电源请求（{action:?}），{peer} 发起");
    tokio::spawn(run_later(setup, action, peer.to_owned(), send));
    Ok(())
}

/// 接受之后：通知、等、再核对开关、执行、失败就告诉控制端。
async fn run_later(setup: PowerSetup, action: PowerAction, peer: String, mut send: SendStream) {
    if let Some(notice) = &setup.notice {
        notice(action, &peer);
    }
    tokio::time::sleep(setup.delay).await;
    let failure = if setup.enabled.load(Ordering::Relaxed) {
        let executor = Arc::clone(&setup.executor);
        match tokio::task::spawn_blocking(move || executor.execute(action)).await {
            Ok(Ok(())) => None,
            Ok(Err(why)) => Some(why),
            Err(e) => Some(format!("执行电源操作的线程异常结束：{e}")),
        }
    } else {
        Some(FAIL_SWITCHED_OFF.to_owned())
    };
    match failure {
        None => {
            crate::note!(info, "被控：电源操作（{action:?}）已交给系统");
            let _ = send.finish();
            // 机器应当马上就关了；万一没关，过一阵可以再接请求
            tokio::time::sleep(setup.hold).await;
            setup.busy.store(false, Ordering::Release);
        }
        Some(reason) => {
            crate::note!(warn, "被控：电源操作（{action:?}）失败：{reason}");
            setup.busy.store(false, Ordering::Release);
            let _ = reply(&mut send, PowerOutcome::Failed { reason }).await;
            let _ = send.finish();
        }
    }
}

/// 控制端：向对方发一个电源请求。每收到一条答复就调一次 `on_outcome`：先是 `Accepted` 或 `Refused`；
/// 接受之后如果对方执行失败，还会收到 `Failed`。对方执行成功时机器关了，流随之断掉，函数正常返回。
///
/// # Errors
/// 对方没有声明 [`Caps::POWER`]；打不开流、等不到第一条答复、对方答复不对。
pub async fn request(
    link: &Link,
    action: PowerAction,
    mut on_outcome: impl FnMut(PowerOutcome) + Send,
) -> Result<(), NetError> {
    if !link.peer_caps().has(Caps::POWER) {
        return Err(NetError::Protocol(
            "对方的 PeerDesk 版本不支持远程重启、关机，请先升级对方",
        ));
    }
    let (mut send, mut recv) = link.open_stream().await?;
    write_kind(&mut send, StreamKind::Power).await?;
    write_control(&mut send, &Control::PowerRequest { action }).await?;
    let first = tokio::time::timeout(REPLY_TIMEOUT, read_control(&mut recv))
        .await
        .map_err(|_| NetError::Timeout("等待对方答复电源请求"))??;
    let Control::PowerReply { outcome } = first else {
        return Err(NetError::Protocol("电源流上的答复不对"));
    };
    let accepted = matches!(outcome, PowerOutcome::Accepted { .. });
    on_outcome(outcome);
    if !accepted {
        return Ok(());
    }
    // 接受之后只可能再来一条 Failed；流断了说明机器在关了（或连接断了），都是正常结束
    if let Ok(Control::PowerReply { outcome }) = read_control(&mut recv).await {
        on_outcome(outcome);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Never;
    impl PowerExecutor for Never {
        fn execute(&self, _: PowerAction) -> Result<(), String> {
            Err("测试里不应当被调用".into())
        }
    }

    fn setup(on: bool) -> PowerSetup {
        PowerSetup::new(Arc::new(Never), Arc::new(AtomicBool::new(on)), true)
    }

    #[test]
    fn the_gate_checks_executor_permission_switch_and_busy_in_order() {
        assert_eq!(decide(None, true).unwrap_err(), REFUSE_UNSUPPORTED);
        let off = setup(false);
        // 只能看：先说权限，不管开关
        assert_eq!(decide(Some(&off), false).unwrap_err(), REFUSE_VIEW_ONLY);
        assert_eq!(decide(Some(&off), true).unwrap_err(), REFUSE_DISABLED);
        // 开关没开不占用“正在进行”
        assert!(!off.busy.load(Ordering::Relaxed));
        let on = setup(true);
        assert!(decide(Some(&on), true).is_ok());
        assert_eq!(decide(Some(&on), true).unwrap_err(), REFUSE_BUSY);
        // 各会话的克隆共用同一个“正在进行”
        let clone = on.clone();
        assert_eq!(decide(Some(&clone), true).unwrap_err(), REFUSE_BUSY);
    }

    #[test]
    fn setup_builders_and_debug() {
        let s = setup(true)
            .with_delay(Duration::from_millis(5))
            .with_returns(false)
            .with_notice(Arc::new(|_, _| {}));
        assert_eq!(s.delay, Duration::from_millis(5));
        assert!(!s.returns);
        assert!(s.notice.is_some());
        let text = format!("{s:?}");
        assert!(text.contains("PowerSetup") && text.contains("enabled: true"));
    }
}
