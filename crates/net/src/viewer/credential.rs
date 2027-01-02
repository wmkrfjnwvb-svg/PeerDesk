//! 一次访问用的认证凭证。用户填的密码不会过期；同账号连接用的是服务器签发的短期票据
//! （每 2 分钟一张，被控端只认当前和下一张），断线重连、升级直连、换路径时要先换新。
//!
//! 实机问题（2027-01-01，Android 和 Mac 控制 Mac）：票据只在点“连接”时取一次，会话开始两分钟后
//! 断线重连还拿旧票据，被控端回“密码错误”，自动重连必败，还占用被控端的错误次数。

use super::{Arc, Duration, Instant, Mutex, PoisonError, ViewEnv};
use peerdesk_core::auth::Auth;
use std::future::Future;
use std::pin::Pin;

/// 拿到还不到这么久的凭证直接用，不再换：票据签发后至少还有这么久有效。
const FRESH: Duration = Duration::from_secs(10);
/// 断线重连时最多等多久换凭证（账号服务器的 HTTPS 请求）。
const BEFORE_DIAL: Duration = Duration::from_secs(8);
/// 新连接已经建好、等着切换时最多等多久：被控端只等 5 秒握手，旧会话这时照常。
pub(super) const BEFORE_MOVE: Duration = Duration::from_secs(4);

/// 已经通过认证的会话重连时密码被拒绝：对方改了密码（见 [`crate::Reason::PasswordChanged`]）。
pub const PASSWORD_CHANGED: &str = "对方在会话期间更换了密码";
/// 同账号的连接授权取不到，或者新授权也被拒绝（见 [`crate::Reason::AccountGrant`]）。
pub const ACCOUNT_GRANT: &str = "同账号连接授权失败";

/// 新的一份凭证。
pub struct Renewed {
    /// 认证方式（新票据）。
    pub auth: Auth,
    /// 信令服务器的账号令牌，和票据一起换新；`None` 沿用开始时的。
    pub account: Option<String>,
}

/// 票据和令牌都是秘密，不打印。
impl std::fmt::Debug for Renewed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renewed").finish_non_exhaustive()
    }
}

/// 正在取新凭证。错误是一句原因。
pub type Renewal = Pin<Box<dyn Future<Output = Result<Renewed, String>> + Send>>;

struct Current {
    auth: Auth,
    account: Option<String>,
    at: Instant,
    /// 上一次没换成的原因。
    failed: Option<String>,
    /// 被拒绝过：不管新旧都要换。
    stale: bool,
    /// 换过几次，最近一次（成或不成）用了多久。
    renewals: u32,
    renew_took: Option<Duration>,
}

/// 对方拒绝凭证之后怎么办。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum AfterReject {
    /// 换一张新票据再连一次。
    Renew,
    /// 不再试，这是真正的原因。
    Stop(String),
    /// 第一次连就被拒绝：照原样报告（密码填错了）。
    Report,
}

/// 当前凭证。
pub(super) struct CredentialSlot(Mutex<Current>);

impl CredentialSlot {
    pub(super) const fn new(auth: Auth, at: Instant) -> Self {
        Self(Mutex::new(Current {
            auth,
            account: None,
            at,
            failed: None,
            stale: false,
            renewals: 0,
            renew_took: None,
        }))
    }

    /// 写日志用：这次用的是哪种凭证，票据多旧、还剩多久，换过几次、最近一次用了多久。
    pub(super) fn describe(&self) -> String {
        let now = self.lock();
        format!(
            "{} renewals={} renew_ms={} renew_err={}",
            crate::connlog::credential(&now.auth, now.at.elapsed()),
            now.renewals,
            now.renew_took
                .map_or_else(|| "none".to_owned(), |t| crate::connlog::ms(t).to_string()),
            now.failed
                .as_deref()
                .map_or_else(|| "none".to_owned(), crate::connlog::quote),
        )
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Current> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn auth(&self) -> Auth {
        self.lock().auth.clone()
    }

    /// 拨号用的账号令牌：换过新的用新的，没换过用 `first`（开始时的）。
    pub(super) fn account_or(&self, first: &str) -> String {
        self.lock()
            .account
            .clone()
            .unwrap_or_else(|| first.to_owned())
    }

    /// 凭证旧了就换新，最多等 `limit`。不会过期的凭证、刚拿到的凭证立刻返回。
    pub(super) async fn refresh(
        &self,
        env: &Arc<dyn ViewEnv>,
        limit: Duration,
    ) -> Result<(), String> {
        {
            let now = self.lock();
            if !now.stale && now.at.elapsed() < FRESH {
                return Ok(());
            }
        }
        let Some(renewal) = env.renew() else {
            return Ok(());
        };
        let started = Instant::now();
        let result = tokio::time::timeout(limit, renewal)
            .await
            .unwrap_or_else(|_| Err("账号服务器没有及时回应".to_owned()));
        let mut now = self.lock();
        let took = started.elapsed();
        now.renew_took = Some(took);
        match result {
            Ok(new) => {
                now.renewals = now.renewals.saturating_add(1);
                now.auth = new.auth;
                if new.account.is_some() {
                    now.account = new.account;
                }
                now.at = Instant::now();
                now.failed = None;
                now.stale = false;
                crate::conn!(
                    "renew",
                    "ok=1 took_ms={} {}",
                    crate::connlog::ms(took),
                    crate::connlog::credential(&now.auth, Duration::ZERO)
                );
                Ok(())
            }
            Err(why) => {
                crate::conn!(
                    "renew",
                    "ok=0 took_ms={} why={}",
                    crate::connlog::ms(took),
                    crate::connlog::quote(&why)
                );
                let text = format!("{ACCOUNT_GRANT}：{why}");
                now.failed = Some(why);
                Err(text)
            }
        }
    }

    /// 拨号的同时换凭证：拨号失败立刻返回；换不成照用旧的（也许还有效，无效时 [`Self::after_reject`] 说明原因）。
    /// 拨号可能很久（等用户同意用中继），拨通时再看一次新旧。
    pub(super) async fn alongside<T, E>(
        &self,
        env: &Arc<dyn ViewEnv>,
        dial: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let renew = self.refresh(env, BEFORE_DIAL);
        tokio::pin!(dial, renew);
        let link = tokio::select! {
            link = &mut dial => {
                let link = link?;
                let _ = tokio::time::timeout(BEFORE_MOVE, renew).await;
                return Ok(link);
            }
            renewed = &mut renew => {
                let link = dial.await?;
                if renewed.is_err() {
                    return Ok(link);
                }
                link
            }
        };
        let _ = self.refresh(env, BEFORE_MOVE).await;
        Ok(link)
    }

    /// 对方拒绝了凭证。`established` 是这次访问认证通过过，`retried` 是已经因为被拒绝换过一次。
    pub(super) fn after_reject(
        &self,
        env: &Arc<dyn ViewEnv>,
        established: bool,
        retried: bool,
    ) -> AfterReject {
        let renewable = env.renew().is_some();
        let mut now = self.lock();
        // 调用方换不了的票据（终端、文件这些连接）：说清楚是授权过期，不说成密码问题
        let ticket =
            matches!(&now.auth, Auth::Password(p) if peerdesk_core::auth::peer_slot(p).is_some());
        if ticket && !renewable {
            return AfterReject::Stop(format!("{ACCOUNT_GRANT}：授权已过期，请重新连接"));
        }
        match (renewable, retried, established) {
            (true, false, _) => {
                now.stale = true;
                AfterReject::Renew
            }
            (true, true, _) => AfterReject::Stop(now.failed.as_ref().map_or_else(
                || format!("{ACCOUNT_GRANT}：对方没有接受新签发的授权"),
                |why| format!("{ACCOUNT_GRANT}：{why}"),
            )),
            // 填的密码刚才还能用，现在不行：再试也没用，还会让对方因错误次数太多锁定
            (false, _, true) => AfterReject::Stop(PASSWORD_CHANGED.to_owned()),
            (false, _, false) => AfterReject::Report,
        }
    }
}

#[cfg(test)]
#[path = "credential_tests.rs"]
pub(super) mod tests;
