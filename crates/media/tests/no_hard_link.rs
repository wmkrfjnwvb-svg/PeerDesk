//! Linux：没装 libva、libva-drm、libgbm 的机器上程序要能启动、退回软件编码，并说清楚原因。
//!
//! 两件事分开验证：
//! 1. 程序（这里是测试程序，链接方式和 `peerdesk` 一样）的 `DT_NEEDED` 里没有这三个库：
//!    有的话系统加载器在 `main` 之前就拒绝启动，后面的退路走不到；
//! 2. 库找不到时，打开硬件编码器、解码器返回的是原因和办法，不崩溃、不静默。
#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

/// 读本进程可执行文件的 `DT_NEEDED`（只支持 64 位小端 ELF：x86_64、aarch64）。
fn needed_libraries() -> Vec<String> {
    let data = std::fs::read("/proc/self/exe").unwrap();
    assert_eq!(&data[..4], b"\x7fELF");
    assert_eq!((data[4], data[5]), (2, 1), "64 位小端");
    let u16_at = |at: usize| u64::from(u16::from_le_bytes(data[at..at + 2].try_into().unwrap()));
    let u32_at = |at: usize| u64::from(u32::from_le_bytes(data[at..at + 4].try_into().unwrap()));
    let u64_at = |at: usize| u64::from_le_bytes(data[at..at + 8].try_into().unwrap());
    let to_usize = |v: u64| usize::try_from(v).unwrap();
    let (phoff, phentsize, phnum) = (
        to_usize(u64_at(0x20)),
        to_usize(u16_at(0x36)),
        to_usize(u16_at(0x38)),
    );
    let mut loads = Vec::new(); // （虚拟地址, 文件偏移, 大小）
    let mut dynamic = None;
    for i in 0..phnum {
        let at = phoff + i * phentsize;
        let (kind, offset, vaddr, filesz) =
            (u32_at(at), u64_at(at + 8), u64_at(at + 16), u64_at(at + 32));
        match kind {
            1 => loads.push((vaddr, offset, filesz)),
            2 => dynamic = Some((to_usize(offset), to_usize(filesz))),
            _ => {}
        }
    }
    let Some((dyn_off, dyn_len)) = dynamic else {
        return Vec::new(); // 静态链接，什么都不需要
    };
    let file_offset = |vaddr: u64| {
        loads
            .iter()
            .find(|(v, _, size)| vaddr >= *v && vaddr < v + size)
            .map(|(v, o, _)| to_usize(vaddr - v + o))
            .unwrap()
    };
    let (mut strtab, mut names) = (0, Vec::new());
    for entry in data[dyn_off..dyn_off + dyn_len].chunks_exact(16) {
        let tag = i64::from_le_bytes(entry[..8].try_into().unwrap());
        let value = u64::from_le_bytes(entry[8..].try_into().unwrap());
        match tag {
            0 => break,
            1 => names.push(to_usize(value)),
            5 => strtab = file_offset(value),
            _ => {}
        }
    }
    names
        .into_iter()
        .map(|n| {
            let start = strtab + n;
            let end = start + data[start..].iter().position(|b| *b == 0).unwrap();
            String::from_utf8_lossy(&data[start..end]).into_owned()
        })
        .collect()
}

#[test]
fn the_executable_does_not_hard_link_libva_or_libgbm() {
    let needed = needed_libraries();
    assert!(
        needed.iter().any(|n| n.starts_with("libc.so")),
        "读得出 DT_NEEDED：{needed:?}"
    );
    let bad: Vec<&String> = needed
        .iter()
        .filter(|n| n.starts_with("libva") || n.starts_with("libgbm") || n.starts_with("libdrm"))
        .collect();
    assert!(
        bad.is_empty(),
        "这些库是启动时硬性要求的，缺了程序起不来：{bad:?}（全部：{needed:?}）"
    );
}

#[test]
fn without_the_libraries_hardware_codecs_say_why_and_do_not_crash() {
    // 指向不存在的目录，等于这几个库没装（环境变量要在第一次打开硬件编码器之前设好）
    std::env::set_var("PEERDESK_LIBVA_DIR", "/nonexistent-peerdesk-libva");
    let why = peerdesk_media::hardware_libs().unwrap_err();
    assert!(why.contains("未找到 libva.so.2"), "{why}");
    assert!(why.contains("用软件编码"), "{why}");
    assert!(
        why.contains("sudo apt install libva2 libva-drm2 libgbm1"),
        "{why}"
    );

    let encoder = peerdesk_media::open_system_hardware(1280, 720, 30, 4_000_000)
        .map(|_| ())
        .unwrap_err();
    assert_eq!(encoder, why, "编码器打不开的原因就是缺库");
    let decoder = peerdesk_media::open_system_hardware_decoder()
        .map(|_| ())
        .unwrap_err();
    assert_eq!(decoder, why, "解码器打不开的原因就是缺库");
}
