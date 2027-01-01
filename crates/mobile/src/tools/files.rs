//! 系统选择器只把经用户选择的单个文件交给私有暂存目录。网络侧沿用桌面的
//! 校验、同名保留、进度和取消协议，成功后只交回经过校验的那一个普通文件。
use super::{display, Command, Events, Worker};
use crate::json_string as string;
use peerdesk_core::browse::{check_name, sort_entries, Reply, Request};
use peerdesk_core::file::Outcome;
use peerdesk_net::browse;
use peerdesk_net::files::{FileResult, Progress};
use peerdesk_net::Link;
use std::path::Path;
use std::time::Duration;

pub(super) async fn run(link: &Link, worker: &mut Worker) -> Result<(), String> {
    let mut next = Some(Command::Places);
    loop {
        let command = if let Some(first) = next.take() {
            first
        } else {
            tokio::select! {
                () = crate::stopped(&mut worker.stop) => return Ok(()),
                Some(command) = worker.commands.recv() => command,
            }
        };
        let result = match command {
            Command::Places | Command::List(_) | Command::CreateDir { .. } => {
                let listing = listing(link, command, &worker.events);
                tokio::select! {
                    () = crate::stopped(&mut worker.stop) => return Ok(()),
                    result = tokio::time::timeout(Duration::from_secs(20), listing) => {
                        result.unwrap_or_else(|_| Err("读取远程目录超时".into()))
                    }
                }
            }
            Command::Upload { .. } | Command::Download { .. } => {
                monitor_transfer(link, command, worker).await
            }
            Command::Cancel => continue,
            Command::Input(_) | Command::Resize(..) => return Err("工具类型不匹配".into()),
        };
        if let Err(reason) = result {
            worker.events.message("error", &reason);
        }
    }
}

async fn monitor_transfer(
    link: &Link,
    command: Command,
    worker: &mut Worker,
) -> Result<(), String> {
    let progress = Progress::default();
    let operation = transfer(link, command, &progress, &worker.events);
    tokio::pin!(operation);
    let mut tick = tokio::time::interval(Duration::from_millis(150));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last = None;
    loop {
        tokio::select! {
            () = crate::stopped(&mut worker.stop) => {
                progress.cancel();
                let _ = tokio::time::timeout(Duration::from_secs(1), operation).await;
                return Ok(());
            }
            result = &mut operation => return result,
            Some(command) = worker.commands.recv() => {
                if matches!(command, Command::Cancel) {
                    progress.cancel();
                    // 桌面端可能已经落地并正在回传 Done。只发一个最终事件，不能宣称成功的上传已取消。
                    return match tokio::time::timeout(Duration::from_secs(1), operation).await {
                        Ok(Ok(())) => Ok(()),
                        Ok(Err(_)) | Err(_) => Err("文件传输已取消".into()),
                    };
                }
                worker.events.message("error", "请等当前文件传输完成再操作");
            }
            _ = tick.tick() => {
                let (done, total) = progress.get();
                if last != Some((done, total)) {
                    last = Some((done, total));
                    worker.events.send("progress", format!(r#","done":{done},"total":{total}"#));
                }
            }
        }
    }
}

async fn listing(link: &Link, command: Command, events: &Events) -> Result<(), String> {
    let request = match command {
        Command::Places => Request::Places,
        Command::List(path) => Request::List { path },
        Command::CreateDir { dir, name } => Request::MakeDir { dir, name },
        Command::Cancel
        | Command::Download { .. }
        | Command::Upload { .. }
        | Command::Input(_)
        | Command::Resize(..) => return Err("目录操作无效".into()),
    };
    let reply = browse::request(link, &request).await.map_err(display)?;
    match reply {
        Reply::Places(places) if request == Request::Places => {
            let items = places
                .into_iter()
                .map(|p| {
                    format!(
                        "{{\"label\":{},\"path\":{}}}",
                        string(&p.label),
                        string(&p.path)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            events.send("places", format!(",\"items\":[{items}]"));
        }
        Reply::List {
            mut entries,
            truncated,
        } => {
            let Request::List { path } = request else {
                return Err("远程目录位置无效".into());
            };
            sort_entries(&mut entries);
            let items = entries
                .into_iter()
                .map(|e| {
                    format!(
                        "{{\"name\":{},\"dir\":{},\"size\":{},\"modified\":{}}}",
                        string(&e.name),
                        e.dir,
                        e.size,
                        e.modified
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            events.send(
                "list",
                format!(
                    ",\"path\":{},\"items\":[{items}],\"truncated\":{truncated}",
                    string(&path)
                ),
            );
        }
        Reply::Done => {
            let Request::MakeDir { name, .. } = request else {
                return Err("远程目录响应无效".into());
            };
            events.send("created", format!(",\"name\":{}", string(&name)));
        }
        Reply::Failed(reason) => return Err(reason),
        Reply::Places(_) | Reply::Dirs(_) | Reply::Ready => return Err("远程目录响应无效".into()),
    }
    Ok(())
}

fn completed(results: &[FileResult], name: &str) -> Result<String, String> {
    let [result] = results else {
        return Err("请选择一个普通文件".into());
    };
    if result.outcome != Some(Outcome::Done) {
        return Err(result
            .note
            .clone()
            .unwrap_or_else(|| "文件未完整送达".into()));
    }
    if result.path != name {
        return Err("接收的文件名与所选文件不一致".into());
    }
    let saved = result.saved_as.as_deref().unwrap_or(name);
    check_name(saved).map_err(display)?;
    Ok(saved.to_owned())
}

fn regular(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

async fn transfer(
    link: &Link,
    command: Command,
    progress: &Progress,
    events: &Events,
) -> Result<(), String> {
    match command {
        Command::Upload {
            local,
            remote,
            name,
        } => {
            let parent = local.parent().ok_or_else(|| "请选择上传文件".to_owned())?;
            if !regular(&local) {
                return Err("上传仅支持普通文件".into());
            }
            if !link
                .peer_caps()
                .has(peerdesk_core::proto::Caps::FILE_CONFLICT)
            {
                return Err("对方不支持保留同名文件，请先升级对方客户端".into());
            }
            let results =
                browse::upload(link, parent, std::slice::from_ref(&name), &remote, progress)
                    .await
                    .map_err(display)?;
            let saved = completed(&results, &name)?;
            events.send("uploaded", format!(",\"name\":{}", string(&saved)));
        }
        Command::Download {
            remote,
            name,
            destination,
        } => {
            if !destination.symlink_metadata().is_ok_and(|m| m.is_dir())
                || destination.read_dir().map_err(display)?.next().is_some()
            {
                return Err("下载需要独立的空暂存目录".into());
            }
            let results = browse::download(
                link,
                &remote,
                std::slice::from_ref(&name),
                &destination,
                progress,
            )
            .await
            .map_err(display)?;
            let saved = completed(&results, &name)?;
            if saved != name {
                // 空暂存目录里不存在同名冲突，不接受与用户选择不同的导出名。
                return Err("下载的文件名与所选文件不一致".into());
            }
            let local = destination.join(&saved);
            if !regular(&local) || destination.read_dir().map_err(display)?.count() != 1 {
                return Err("下载的文件未通过落地检查".into());
            }
            if progress.is_cancelled() {
                return Err("文件传输已取消".into());
            }
            events.send(
                "downloaded",
                format!(
                    ",\"name\":{},\"path\":{}",
                    string(&saved),
                    string(&local.to_string_lossy())
                ),
            );
        }
        Command::Places
        | Command::List(_)
        | Command::CreateDir { .. }
        | Command::Input(_)
        | Command::Resize(..)
        | Command::Cancel => return Err("文件操作无效".into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_only_one_confirmed_file_with_a_safe_name() {
        let name = "picked.txt";
        let mut result = FileResult::new(name, Some(Outcome::Done));
        assert_eq!(
            completed(std::slice::from_ref(&result), name),
            Ok(name.into())
        );
        result.saved_as = Some("duplicate.txt".into());
        assert_eq!(
            completed(std::slice::from_ref(&result), name),
            Ok("duplicate.txt".into())
        );
        assert!(completed(&[], name).is_err());
        assert!(completed(&[result.clone(), result.clone()], name).is_err());
        assert!(completed(std::slice::from_ref(&result), "different.txt").is_err());
        result.saved_as = Some("../outside".into());
        assert!(completed(&[result], name).is_err());
        assert!(completed(&[FileResult::new(name, None)], name).is_err());
        assert!(completed(&[FileResult::new(name, Some(Outcome::Cancelled))], name).is_err());
    }
}
