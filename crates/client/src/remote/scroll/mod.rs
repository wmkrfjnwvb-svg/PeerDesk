//! 本机显式指定一笔滚动。控制端可交给 MCP 触发，被控端必须由本机用户启动。
mod options;

use std::future::Future;
use std::io::{self, BufRead, IsTerminal, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_net::host::{HostOptions, Permissions};
use peerdesk_net::identity::to_hex;
use peerdesk_net::scroll::{self, LIFETIME};
use peerdesk_net::{Identity, NetError, Node};

use super::{
    authorize_tool, bind_client, default_data_dir, dial_client, parse_connect, parse_host, runtime,
    session, CloseOnDrop, ConnectArgs, HostArgs,
};
use crate::snapshot::{self, Failure};
use crate::{EXIT_FAILED, EXIT_OK, EXIT_USAGE};
use options::{Options, Role};

async fn perform(args: ConnectArgs, grant: Options) -> Result<(), NetError> {
    let policy = Policy::recommended();
    let identity = Identity::load_or_create(&args.data_dir)?;
    let node = bind_client(&args, &identity, &policy)?;
    let _closing = CloseOnDrop(&node);
    let (link, _shim) = dial_client(&node, &args, &mut io::sink()).await?;
    scroll::request(
        link,
        session(&identity, &policy, args.auth),
        grant.pin,
        grant.step,
        grant.digest,
    )
    .await
}

pub(crate) fn prepare(
    args: &[String],
) -> Result<impl Future<Output = Result<(), Failure>> + 'static, Failure> {
    let grant = Options::parse(args, Role::Controller).ok_or(Failure::Usage)?;
    let mut parsed = parse_connect(&[
        grant.address.to_string(),
        "--pin".into(),
        to_hex(&grant.pin),
    ])
    .map_err(|_| Failure::Usage)?;
    authorize_tool(&parsed)?;
    parsed.restricted_tool = true;
    let started = Instant::now();
    Ok(async move {
        let left = LIFETIME
            .checked_sub(started.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or(Failure::Session)?;
        match tokio::time::timeout(left, perform(parsed, grant)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(NetError::PinMismatch { .. })) => Err(Failure::PinMismatch),
            Ok(Err(_)) | Err(_) => Err(Failure::Session),
        }
    })
}

pub(crate) fn run(args: &[String], out: &mut dyn Write) -> u8 {
    if matches!(args,[only] if only=="--fingerprint") {
        // 只应本机用户显式请求显示证书公有指纹。MCP 永远不能调用这一分支。
        return match Identity::load_or_create(&default_data_dir()) {
            Ok(identity) if writeln!(out, "{}", to_hex(&identity.fingerprint())).is_ok() => EXIT_OK,
            Ok(_) | Err(_) => EXIT_FAILED,
        };
    }
    let result =
        prepare(args).and_then(|task| runtime().map_err(|_| Failure::Session)?.block_on(task));
    match result {
        Ok(()) => {
            if writeln!(
                out,
                "{}",
                serde_json::json!({"version":1,"ok":true,"tool":"scroll_once","sent":true})
            )
            .is_ok()
            {
                EXIT_OK
            } else {
                EXIT_FAILED
            }
        }
        Err(error) => snapshot::emit(out, Err(error)),
    }
}

fn consent(args: &Options, pid: u32, out: &mut dyn Write, mut input: impl BufRead) -> bool {
    let direction = match args.step.direction() {
        scroll::Direction::Up => "向上",
        scroll::Direction::Down => "向下",
    };
    let _ = writeln!(
        out,
        "只允许进程 {pid} 的前台文档{direction}滚动一格。请核对控制端证书指纹 {}",
        to_hex(&args.pin)
    );
    let _=writeln!(out,"确认后有 5 秒切换到对应的记事本或 Word 正文，将鼠标停在授权区内，保持画面不变。移动鼠标或按键将取消授权。");
    let _ = writeln!(out, "同意请在本机输入 SCROLL 并回车，其他输入取消。");
    let mut answer = String::new();
    out.flush().is_ok() && input.read_line(&mut answer).is_ok() && answer.trim() == "SCROLL"
}

pub(super) fn host(args: &[String], out: &mut dyn Write) -> u8 {
    let Some(grant) = Options::parse(args, Role::Host) else {
        let _ = writeln!(
            out,
            "请核对单步滚动所需的私网地址、控制端指纹、文档进程、方向和屏幕区域。"
        );
        return EXIT_USAGE;
    };
    if !cfg!(windows) || cfg!(test) {
        let _ = writeln!(out, "单步滚动被控端仅在 Windows 交互桌面提供（实验）。");
        return EXIT_FAILED;
    }
    interactive_host(grant, out, |step, pid| {
        std::thread::sleep(Duration::from_secs(5));
        peerdesk_platform::scroll::approve(step, pid)
    })
}

// 只有先通过平台检查、本机密码和交互终端确认，才能请求平台核对前台窗口。
fn interactive_host(
    grant: Options,
    out: &mut dyn Write,
    approve: impl FnOnce(scroll::Step, u32) -> Option<peerdesk_platform::scroll::LocalApproval>,
) -> u8 {
    let Ok(parsed) = parse_host(&["--listen".into(), grant.address.to_string()]) else {
        let _ = writeln!(out, "请通过 PEERDESK_PASSWORD 设置至少 8 个字符的密码。");
        return EXIT_USAGE;
    };
    host_once(
        parsed,
        grant,
        out,
        |args, pid, out| {
            io::stdin().is_terminal()
                && io::stdout().is_terminal()
                && consent(args, pid, out, io::stdin().lock())
        },
        approve,
        Node::bind,
    )
}

// 本机确认、平台授权、绑定端口按此顺序进行，任何一步未成功都不能启动下一步。
fn host_once(
    parsed: HostArgs,
    grant: Options,
    out: &mut dyn Write,
    confirm: impl FnOnce(&Options, u32, &mut dyn Write) -> bool,
    approve: impl FnOnce(scroll::Step, u32) -> Option<peerdesk_platform::scroll::LocalApproval>,
    bind: impl FnOnce(SocketAddr, &Identity, &Policy) -> Result<Node, NetError>,
) -> u8 {
    let Some(pid) = grant.pid else {
        return EXIT_USAGE;
    };
    let Ok(rt) = runtime() else {
        return EXIT_FAILED;
    };
    if !confirm(&grant, pid, out) {
        let _ = writeln!(out, "没有收到本机交互确认，未开始监听。");
        return EXIT_FAILED;
    }
    let Some(approval) = approve(grant.step, pid) else {
        let _ = writeln!(out, "未确认单屏、当前解锁桌面和指定文档正文，未开始监听。");
        return EXIT_FAILED;
    };
    let _ = writeln!(
        out,
        "单步滚动授权最多 60 秒，图像摘要 {}",
        to_hex(approval.digest())
    );
    let _ = out.flush();
    let serve = async {
        let policy = Policy::recommended();
        let identity = Identity::load_or_create(&parsed.data_dir)?;
        let node = bind(parsed.listen, &identity, &policy)?;
        let _closing = CloseOnDrop(&node);
        let link = node
            .accept()
            .await
            .ok_or(NetError::Protocol("连接已结束"))??;
        let mut opts = HostOptions::new(
            session(&identity, &policy, parsed.auth),
            parsed.fps,
            PathBuf::new(),
        );
        opts.permissions = Permissions {
            input: parsed.permissions.input,
            files: false,
            clipboard: false,
            audio: false,
            terminal: false,
        };
        scroll::serve(link, opts, grant.pin, approval).await
    };
    let result = rt.block_on(async { tokio::time::timeout(LIFETIME, serve).await });
    if matches!(result, Ok(Ok(()))) {
        let _ = writeln!(out, "已向原文档发送一格滚动消息。");
        EXIT_OK
    } else {
        let _ = writeln!(out, "未确认滚动结果，请检查授权、文档与连接，勿自动重试。");
        EXIT_FAILED
    }
}

#[cfg(test)]
mod tests;
