//! 会话结束后上传诊断日志。逻辑在 `peerdesk_net::sessionlog`（手机端共用），这里只把桌面端的版本说明和服务器设置接上，
//! 另有只在桌面端用的异常摘要（[`quality`]）。

use std::path::Path;
use std::time::SystemTime;

use peerdesk_core::sessionlog::Role;
use peerdesk_net::rendezvous::Server;
pub use peerdesk_net::sessionlog::{enabled, gzip, send, set_enabled, Window};

use crate::gui::{i18n::ZH, settings::ServerSettings};

pub(crate) mod quality;

/// 会话结束后在后台线程里上传。`server` 是本机登记的服务器（没有就不传）。立刻返回，不挡会话收尾。
/// 等待或重试期间用户换了服务器，就不再传。
pub fn upload_in_background(
    data_dir: &Path,
    server: Option<Server>,
    role: Role,
    start: SystemTime,
) {
    let dir = data_dir.to_path_buf();
    peerdesk_net::sessionlog::upload_in_background(
        data_dir,
        server,
        crate::crashreport::build_info(),
        role,
        start,
        move |used| {
            ServerSettings::try_load(&dir)
                .ok()
                .and_then(|s| s.server(&ZH).ok())
                .as_ref()
                == Some(used)
        },
    );
}

#[cfg(test)]
pub(crate) mod tests;
