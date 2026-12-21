use sha2::{Digest, Sha256};
use std::{env, fs, path::Path};

fn sha(path: &Path) -> String {
    println!("cargo:rerun-if-changed={}", path.display());
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    format!("{:x}", Sha256::digest(bytes))
}

fn main() {
    println!("cargo:rerun-if-env-changed=PEERDESK_RTC_DIR");
    println!("cargo:rerun-if-changed=native");
    if env::var_os("CARGO_FEATURE_NATIVE").is_none() {
        return;
    }
    let target = env::var("TARGET").unwrap();
    let revision = include_str!("WEBRTC.lock")
        .lines()
        .find_map(|l| l.strip_prefix("revision="))
        .unwrap();
    let root = Path::new("../..");
    let mut sources = Vec::new();
    let mut track = |name: &str| {
        sources.push(format!("{}  {name}\n", sha(&root.join(name))));
    };
    track("crates/rtc/WEBRTC.lock");
    track("scripts/webrtc/build.py");
    for entry in fs::read_dir("native").expect("找不到 WebRTC 适配源码") {
        let path = entry.unwrap().path();
        if path.is_file() {
            track(&format!(
                "crates/rtc/native/{}",
                path.file_name().unwrap().to_str().unwrap()
            ));
        }
    }
    sources.sort();
    let inputs = sources.concat();
    let version = format!("{revision} {target} 5");
    let simulated = env::var_os("CARGO_FEATURE_SIMULATION").is_some();
    let flavor = if simulated { "sim" } else { "desktop" };
    let identity = format!("{version} {flavor} {:x}", Sha256::digest(inputs.as_bytes()));
    println!("cargo:rustc-env=PDR_BUILD_ID={identity}");
    println!("cargo:rerun-if-env-changed=PEERDESK_RTC_TYPECHECK");
    // Metadata-only checks may run on a machine without the native SDK.
    // Force a link error if this setting ever leaks into a build or test.
    if env::var_os("PEERDESK_RTC_TYPECHECK").as_deref() == Some(std::ffi::OsStr::new("1")) {
        println!("cargo:warning=WebRTC Rust typecheck only, native SDK not verified");
        println!("cargo:rustc-link-lib=dylib=peerdesk_typecheck_no_link");
        return;
    }
    let sdk = env::var_os("PEERDESK_RTC_DIR")
        .expect("先运行 scripts/webrtc/build.py 并设置 PEERDESK_RTC_DIR");
    let sdk = Path::new(&sdk).join(if simulated { "simulation" } else { "" });
    let prefix = sdk
        .join(&target)
        .canonicalize()
        .expect("找不到目标平台的 SDK");
    let read = |name: &str| {
        let file = prefix.join(name);
        println!("cargo:rerun-if-changed={}", file.display());
        fs::read_to_string(file).expect("缺少 WebRTC SDK 构建清单")
    };
    assert_eq!(
        read("peerdesk_rtc.version").trim(),
        version,
        "WebRTC 提交、平台或 ABI 不匹配"
    );
    let info = read("build.txt");
    assert_eq!(
        info.lines().next(),
        Some(identity.as_str()),
        "适配代码已变化，请重建 SDK"
    );
    assert!(info.ends_with(&format!("\n{inputs}")), "SDK 源码清单不完整");
    let hashes = read("SHA256SUMS");
    let artifacts: &[&str] = match env::var("CARGO_CFG_TARGET_OS").unwrap().as_str() {
        "windows" => &["peerdesk_rtc.dll", "peerdesk_rtc.lib"],
        "macos" => &["libpeerdesk_rtc.dylib"],
        "linux" => &["libpeerdesk_rtc.so"],
        _ => panic!("此平台不支持 WebRTC 桌面库"),
    };
    for file in artifacts
        .iter()
        .copied()
        .chain(["build.txt", "WEBRTC.lock"])
    {
        let checksum = format!("{}  {file}", sha(&prefix.join(file)));
        assert!(
            hashes.lines().any(|line| line == checksum),
            "{file} 校验失败"
        );
    }
    assert_eq!(
        read("WEBRTC.lock"),
        include_str!("WEBRTC.lock"),
        "SDK 版本锁不符"
    );
    println!("cargo:rustc-link-search=native={}", prefix.display());
    println!("cargo:rustc-link-lib=dylib=peerdesk_rtc");
}
