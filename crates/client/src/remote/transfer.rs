//! 本地进程启动时明确一次操作，CLI 和 MCP 只消费同一份授权。
use std::future::Future;
use std::io::{self, Write};
use std::time::Duration;

use peerdesk_core::crypto::Policy;
use peerdesk_net::single::{Direction, Transfer};
use peerdesk_net::{Identity, NetError};

use super::{
    authorize_tool, bind_client, dial_client, parse_connect, runtime, session, CloseOnDrop,
    ConnectArgs,
};
use crate::snapshot::{self, Failure};
use crate::{EXIT_FAILED, EXIT_OK};

fn split(args: &[String]) -> Result<(Direction, Vec<String>, Transfer), Failure> {
    let (marker, direction) = if args.iter().any(|s| s == "--allow-upload") {
        ("--allow-upload", Direction::Upload)
    } else {
        ("--allow-download", Direction::Download)
    };
    let values = snapshot::tool_args(
        args,
        marker,
        &[
            "--pin",
            "--server",
            "--server-pin",
            "--device",
            "--direct-only",
            "--relay",
            "--source",
            "--destination",
            "--max-bytes",
        ],
    )?;
    let mut it = values.into_iter();
    let (mut source, mut destination, mut limit) = (None, None, None);
    let mut connect = Vec::new();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--source" => source = it.next(),
            "--destination" => destination = it.next(),
            "--max-bytes" => limit = it.next().and_then(|s| s.parse::<u32>().ok()),
            _ => connect.push(arg),
        }
    }
    let grant = Transfer::new(
        direction,
        source.ok_or(Failure::Usage)?,
        destination.ok_or(Failure::Usage)?,
        limit.ok_or(Failure::Usage)?,
    )
    .map_err(|_| Failure::Usage)?;
    Ok((direction, connect, grant))
}

async fn perform(args: ConnectArgs, job: Transfer) -> Result<u32, NetError> {
    let pin = args.pin.ok_or(NetError::Protocol("缺少设备指纹"))?;
    let policy = Policy::recommended();
    let identity = Identity::load_or_create(&args.data_dir)?;
    let node = bind_client(&args, &identity, &policy)?;
    let _closing = CloseOnDrop(&node);
    let (link, _shim) = dial_client(&node, &args, &mut io::sink()).await?;
    job.run(link, pin, session(&identity, &policy, args.auth))
        .await
}

pub(crate) fn prepare(
    args: &[String],
) -> Result<
    (
        Direction,
        impl Future<Output = Result<u32, Failure>> + 'static,
    ),
    Failure,
> {
    let (direction, values, grant) = split(args)?;
    let mut parsed = parse_connect(&values).map_err(|_| Failure::Usage)?;
    authorize_tool(&parsed)?;
    parsed.restricted_tool = true;
    Ok((direction, async move {
        match tokio::time::timeout(Duration::from_secs(90), perform(parsed, grant)).await {
            Ok(Ok(bytes)) => Ok(bytes),
            Ok(Err(NetError::PinMismatch { .. })) => Err(Failure::PinMismatch),
            Ok(Err(_)) | Err(_) => Err(Failure::Session),
        }
    }))
}

pub(crate) fn run(args: &[String], out: &mut dyn Write) -> u8 {
    let (direction, job) = match prepare(args) {
        Ok(plan) => plan,
        Err(error) => return snapshot::emit(out, Err(error)),
    };
    let result = runtime()
        .map_err(|_| Failure::Session)
        .and_then(|rt| rt.block_on(job));
    let bytes = match result {
        Ok(bytes) => bytes,
        Err(error) => return snapshot::emit(out, Err(error)),
    };
    let name = match direction {
        Direction::Upload => "upload_file",
        Direction::Download => "download_file",
    };
    let value = serde_json::json!({"version":1,"ok":true,"tool":name,"bytes":bytes});
    if writeln!(out, "{value}").is_err() {
        return EXIT_FAILED;
    }
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_requires_one_fixed_grant_and_never_prints_paths() {
        let base = [
            "--allow-upload",
            "127.0.0.1:1",
            "--source",
            "/private",
            "--destination",
            "/fixed",
            "--max-bytes",
            "4",
        ];
        let args = |extra: &[&str]| {
            base.iter()
                .chain(extra)
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        };
        let valid = split(&args(&[]));
        if cfg!(target_os = "linux") {
            let (direction, connect, job) = valid.unwrap();
            assert_eq!(direction, Direction::Upload);
            assert_eq!(connect, ["127.0.0.1:1"]);
            assert!(!format!("{job:?}").contains("private"));
            let mut down = args(&[]);
            down[0] = "--allow-download".into();
            assert_eq!(split(&down).unwrap().0, Direction::Download);
            assert!(split(&down[1..]).is_err());
            assert!(split(&down[..6]).is_err());
            down[1] = "invalid-address".into();
            assert!(matches!(prepare(&down), Err(Failure::Usage)));
        }
        for extra in [
            &["--allow-download"][..],
            &["--allow-upload"],
            &["--source", "/secret"],
            &["--type-line", "private"],
            &["--send", "private"],
            &["--password", "private"],
            &["--allow-screenshot"],
            &["--max-bytes", "3"],
        ] {
            assert!(split(&args(extra)).is_err());
        }
        let mut out = Vec::new();
        assert_ne!(run(&args(&[]), &mut out), EXIT_OK);
        let text = String::from_utf8(out).unwrap();
        for secret in ["private", "fixed", "127.0.0.1"] {
            assert!(!text.contains(secret));
        }
    }
}
