//! PeerDesk 服务端入口。逻辑都在库里，这里只接线。

use std::{io::Write, process::ExitCode};

fn main() -> ExitCode {
    peerdesk_server::logging::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [op, path] = args.as_slice() {
        if matches!(op.as_str(), "--init-account" | "--account-status") {
            return match peerdesk_server::bootstrap(
                path,
                op == "--init-account",
                std::io::stdin().lock(),
            ) {
                Ok(ready) => {
                    if ready {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::from(3)
                    }
                }
                Err(err) => {
                    let _ = writeln!(std::io::stderr().lock(), "{err}");
                    ExitCode::FAILURE
                }
            };
        }
    }
    match peerdesk_server::node::launch(&args, &mut std::io::stdout().lock()) {
        Ok(node) => {
            node.wait();
            ExitCode::SUCCESS
        }
        Err(code) => ExitCode::from(code),
    }
}
