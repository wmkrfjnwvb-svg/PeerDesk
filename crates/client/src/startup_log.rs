//! 启动时写一行：版本、系统、机型、权限；Windows 上另外自查有没有依赖没装的 C 运行库。

use std::io::Read;

/// 写进日志。自查要读整个程序文件，放在后台线程里。
pub fn write() {
    let perms = peerdesk_platform::check_permissions();
    peerdesk_net::conn!(
        "start",
        "build={} os={} perm_screen={} perm_input={}",
        peerdesk_net::connlog::quote(&crate::crashreport::build_info()),
        peerdesk_net::connlog::quote(&peerdesk_platform::system_info()),
        u8::from(perms.screen_capture),
        u8::from(perms.input_injection),
    );
    if cfg!(windows) {
        let _ = std::thread::Builder::new()
            .name("peerdesk-crt-check".into())
            .spawn(|| {
                let found = std::env::current_exe()
                    .and_then(std::fs::File::open)
                    .and_then(runtime_imports);
                peerdesk_net::conn!(
                    "crt",
                    "static={} dynamic_runtime={}",
                    u8::from(cfg!(target_feature = "crt-static")),
                    match &found {
                        Ok(names) if names.is_empty() => "none".to_owned(),
                        Ok(names) => names.join(","),
                        Err(e) => peerdesk_net::connlog::quote(&format!("读不了程序文件：{e}")),
                    }
                );
            });
    }
}

/// 程序文件里提到的 C 运行库。名字倒着写：正着写的话，这里的常量自己就会被找到。
const REVERSED: [&str; 3] = ["LLD.041EMITNURCV", "LLD.1_041EMITNURCV", "LLD.041PCVSM"];

fn runtime_imports(mut file: impl Read) -> std::io::Result<Vec<String>> {
    let wanted = REVERSED.map(|name| name.chars().rev().collect::<String>());
    let longest = wanted.iter().map(String::len).max().unwrap_or(0);
    let mut found = Vec::new();
    let mut tail: Vec<u8> = Vec::new();
    let mut block = vec![0u8; 256 * 1024];
    loop {
        let n = file.read(&mut block)?;
        if n == 0 {
            return Ok(found);
        }
        tail.extend(
            block
                .get(..n)
                .unwrap_or_default()
                .iter()
                .map(u8::to_ascii_uppercase),
        );
        for name in &wanted {
            if !found.contains(name) && tail.windows(name.len()).any(|w| w == name.as_bytes()) {
                found.push(name.clone());
            }
        }
        let keep = tail.len().saturating_sub(longest);
        drop(tail.drain(..keep));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_dynamic_runtime_is_found_across_block_edges() {
        let mut file = vec![0u8; 256 * 1024 - 5];
        file.extend_from_slice(b"vcruntime140.dll");
        assert_eq!(
            runtime_imports(file.as_slice()).unwrap(),
            ["VCRUNTIME140.DLL"]
        );
        assert!(runtime_imports(b"KERNEL32.dll".as_slice())
            .unwrap()
            .is_empty());
    }
}
