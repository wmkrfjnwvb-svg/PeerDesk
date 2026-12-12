//! 由本机客户端显式拉起，一次授权、一次操作。标准输出只写协议消息。
mod protocol;

use std::io::{self, Write};

use crate::{remote, EXIT_FAILED, EXIT_OK, EXIT_USAGE};

pub(crate) fn run(args: &[String], out: &mut dyn Write) -> u8 {
    let permit = if args.iter().any(|s| s == "--allow-screenshot") {
        remote::mcp_capture(args).map(|job| protocol::Permit::Screen(Box::pin(job)))
    } else if args.iter().any(|s| s == "--allow-scroll") {
        remote::scroll::prepare(args).map(|job| protocol::Permit::Scroll(Box::pin(job)))
    } else {
        remote::transfer::prepare(args)
            .map(|(direction, job)| protocol::Permit::File(direction, Box::pin(job)))
    };
    let capture = match permit {
        Ok(capture) => capture,
        Err(_) => {
            let _ = writeln!(
                io::stderr().lock(),
                "MCP 未启动。请检查单次授权选项、设备和服务器指纹及 PEERDESK_PASSWORD。"
            );
            return EXIT_USAGE;
        }
    };
    let Ok(runtime) = remote::runtime() else {
        return EXIT_FAILED;
    };
    // 系统 stdin 是阻塞接口，单独读取，取消和 EOF 不能被拨号或等待画面挡住。
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let reader = std::thread::Builder::new()
        .name("peerdesk-mcp-stdin".into())
        .spawn(move || protocol::read_lines(io::stdin().lock(), tx));
    if reader.is_err() {
        return EXIT_FAILED;
    }
    match runtime.block_on(protocol::serve(rx, out, capture)) {
        Ok(()) => EXIT_OK,
        Err(_) => EXIT_FAILED,
    }
}
