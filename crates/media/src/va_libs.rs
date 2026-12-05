//! Linux 硬件编解码要的三个系统库（libva、libva-drm、libgbm）：名字、对应的安装包、缺了时给用户看的话。
//!
//! 这些库在运行时才加载（见 `vadl.rs`），不是启动时由系统加载器硬性要求的：没装这几个库的机器上，
//! 程序照常启动，硬件编解码不可用，原因和办法写进日志和 `peerdesk hw-check`。这个文件只有判断和文字，
//! 不碰系统接口，测试覆盖全部分支。

use std::ffi::OsStr;
use std::path::PathBuf;

/// 一个运行时才加载的系统库。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lib {
    /// 加载时用的名字（soname）。
    pub soname: &'static str,
    /// Debian / Ubuntu 上提供它的包。
    pub package: &'static str,
}

/// libva：VA-API 本体。
pub const LIBVA: Lib = Lib {
    soname: "libva.so.2",
    package: "libva2",
};
/// libva-drm：`vaGetDisplayDRM`（用渲染节点，不需要图形会话）。
pub const LIBVA_DRM: Lib = Lib {
    soname: "libva-drm.so.2",
    package: "libva-drm2",
};
/// libgbm：给编码器分配显存缓冲。
pub const LIBGBM: Lib = Lib {
    soname: "libgbm.so.1",
    package: "libgbm1",
};

/// 按加载顺序：libva-drm 依赖 libva，先加载 libva。
pub const ALL: [Lib; 3] = [LIBVA, LIBVA_DRM, LIBGBM];

/// 指定库所在目录的环境变量（装在非标准位置时用；测试用它指向不存在的目录来模拟“没装”）。
pub const DIR_ENV: &str = "PEERDESK_LIBVA_DIR";

/// 哪个库提供这个符号：`gbm_` 开头的在 libgbm，`vaGetDisplayDRM` 在 libva-drm，其余 `va` 开头的在 libva。
#[must_use]
pub fn lib_for_symbol(name: &str) -> Lib {
    if name.starts_with("gbm_") {
        LIBGBM
    } else if name == "vaGetDisplayDRM" {
        LIBVA_DRM
    } else {
        LIBVA
    }
}

/// 传给 `dlopen` 的名字：设了目录就用目录里的文件（完整路径），没设就用 soname 走系统的搜索路径。
#[must_use]
pub fn open_name(lib: Lib, dir: Option<&OsStr>) -> PathBuf {
    match dir.filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir).join(lib.soname),
        None => PathBuf::from(lib.soname),
    }
}

/// 有几个库没加载上时给用户看的话：缺哪些、系统说了什么、用软件编码、装哪些包能开硬件编码。
/// `failed` 是（库，加载器给的原因）。
#[must_use]
pub fn unavailable_message(failed: &[(Lib, String)]) -> String {
    let names: Vec<&str> = failed.iter().map(|(lib, _)| lib.soname).collect();
    let reasons: Vec<String> = failed
        .iter()
        .map(|(lib, why)| format!("{}：{why}", lib.soname))
        .collect();
    // 三个包一起列：它们是一起装的，只装一半没有用
    let packages: Vec<&str> = ALL.iter().map(|lib| lib.package).collect();
    format!(
        "未找到 {}，用软件编码；安装 {} 可开启硬件编码（Debian / Ubuntu：sudo apt install {}）。加载器的说明：{}",
        names.join("、"),
        packages.join(" "),
        packages.join(" "),
        reasons.join("；")
    )
}

/// 某个函数在系统的库里找不到（库太旧）：给用户看的话。
#[must_use]
pub fn too_old_message(lib: Lib, symbol: &str) -> String {
    format!(
        "{} 里没有 {symbol}，库版本太旧，用软件编码；升级 {} 可开启硬件编码",
        lib.soname, lib.package
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbols_map_to_the_library_that_exports_them() {
        assert_eq!(lib_for_symbol("gbm_create_device"), LIBGBM);
        assert_eq!(lib_for_symbol("vaGetDisplayDRM"), LIBVA_DRM);
        assert_eq!(lib_for_symbol("vaInitialize"), LIBVA);
        assert_eq!(lib_for_symbol("vaErrorStr"), LIBVA);
    }

    #[test]
    fn a_directory_override_gives_a_full_path() {
        assert_eq!(open_name(LIBVA, None), PathBuf::from("libva.so.2"));
        assert_eq!(
            open_name(LIBVA, Some(OsStr::new(""))),
            PathBuf::from("libva.so.2"),
            "空字符串当作没设"
        );
        assert_eq!(
            open_name(LIBGBM, Some(OsStr::new("/opt/va"))),
            PathBuf::from("/opt/va/libgbm.so.1")
        );
    }

    #[test]
    fn the_message_names_what_is_missing_and_how_to_fix_it() {
        let text = unavailable_message(&[(LIBVA, "cannot open shared object file".into())]);
        assert!(text.contains("未找到 libva.so.2"), "{text}");
        assert!(text.contains("用软件编码"), "{text}");
        assert!(
            text.contains("sudo apt install libva2 libva-drm2 libgbm1"),
            "三个包一起装：{text}"
        );
        assert!(text.contains("cannot open shared object file"), "{text}");
        let both = unavailable_message(&[(LIBVA, "a".into()), (LIBGBM, "b".into())]);
        assert!(both.contains("未找到 libva.so.2、libgbm.so.1"), "{both}");
        assert!(both.contains("libva.so.2：a；libgbm.so.1：b"), "{both}");
    }

    #[test]
    fn an_old_library_is_reported_with_the_symbol() {
        let text = too_old_message(LIBVA, "vaSyncBuffer");
        assert!(text.contains("libva.so.2 里没有 vaSyncBuffer"), "{text}");
        assert!(text.contains("升级 libva2"), "{text}");
    }
}
