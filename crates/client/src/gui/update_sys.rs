//! 打开下载好的安装包：Windows 用 `explorer` 运行安装程序（安装程序要求授权时由系统弹框），
//! macOS 用 `open` 挂载 .dmg。只调系统程序，测试不会真的打开安装程序，所以不计入覆盖率（见 `scripts/coverage.sh`）；
//! 选哪个程序在 `update::opener_for`，有测试。

use std::path::Path;

/// 用系统的方式打开 `path`。
///
/// # Errors
/// 系统程序起不来时返回原因。
pub fn open_installer(path: &Path) -> Result<(), String> {
    std::process::Command::new(super::update::opener_for(std::env::consts::OS))
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}
