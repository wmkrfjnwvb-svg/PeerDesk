//! 启动器：找 Chrome、专属目录、启动参数。
//!
//! 启动参数（理由见 `docs/research/S-shared-chrome.md` 第 1、5 节，`S-shared-chrome-mac.md` 第 1.3、5 节）：
//! - `--headless=new`：没有窗口，不抢主人的焦点；
//! - `--remote-debugging-pipe`：只用管道，不开调试端口（端口是本机任何进程都能连的后门）；
//! - `--user-data-dir=<专属目录>/profile`：每个专属 Chrome 一个目录，登录状态保留在里面。
//!   Chrome 136 起，调试开关对默认目录不生效，本来也必须用自己的目录；
//! - `--proxy-server=http://127.0.0.1:<端口>`：全部流量走本地过滤代理；
//! - `--proxy-bypass-list=<-loopback>`：不加的话 localhost、127.0.0.1 不走代理（实测）；
//! - `--force-webrtc-ip-handling-policy=disable_non_proxied_udp`：WebRTC 不绕过代理直连；
//! - `--no-first-run`、`--no-default-browser-check`：不弹首次运行的页面和“设为默认浏览器”；
//! - `--mute-audio`：后台 Chrome 的声音不从主人电脑的喇叭放出来（声音以后单独转给对方）；
//! - `--window-size`：和网页视口一致；
//! - `--force-device-scale-factor=<设备像素比>`：screencast 的画面按 Chrome 真实的像素比出（实测 Chrome 153：
//!   只用 `Emulation.setDeviceMetricsOverride` 设像素比 2 时，网页按 2 倍渲染，截图是 1600×1200，但 screencast
//!   的帧还是 800×600，被缩回 CSS 像素；加了这个开关，帧才是 1600×1200）。所以像素比在启动时定下；
//! - macOS 加 `--use-mock-keychain`：不弹钥匙串授权框（后台 Chrome 弹出来，主人会莫名其妙，也没人能点）。
//!   代价是这个专属目录里的 Cookie 用固定的密钥加密，磁盘上的保护弱于主人自己的 Chrome；
//! - Linux 加 `--password-store=basic`：不去连桌面的密钥环（没有桌面会话时会卡住或弹框）。

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::Error;

/// 用这个环境变量指定 Chrome 可执行文件的路径（测试、CI、装在非标准位置的 Chrome）。
pub const CHROME_ENV: &str = "PEERDESK_CHROME";

/// 网页视口：CSS 像素和设备像素比。画面的像素是两者相乘。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// 宽（CSS 像素）。
    pub width: u32,
    /// 高（CSS 像素）。
    pub height: u32,
    /// 设备像素比。控制端是高分屏时设 2，字更清楚。启动时定下，运行中不能改（见 [`crate::Browser::set_viewport`]）。
    pub device_scale_factor: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            device_scale_factor: 1.0,
        }
    }
}

/// 视口的上限（CSS 像素）。
const MAX_SIDE: u32 = 8192;

impl Viewport {
    /// 检查尺寸和像素比是否合理。
    pub fn check(self) -> Result<(), Error> {
        if !(1..=MAX_SIDE).contains(&self.width) || !(1..=MAX_SIDE).contains(&self.height) {
            return Err(Error::Invalid(format!(
                "视口 {}×{} 超出范围（1 到 {MAX_SIDE}）",
                self.width, self.height
            )));
        }
        if !(0.25..=4.0).contains(&self.device_scale_factor) {
            return Err(Error::Invalid(format!(
                "设备像素比 {} 超出范围（0.25 到 4）",
                self.device_scale_factor
            )));
        }
        Ok(())
    }
}

/// 启动选项。
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    /// Chrome 可执行文件。不填时用环境变量 [`CHROME_ENV`]，再找系统里装的 Chrome。
    pub chrome: Option<PathBuf>,
    /// 专属目录：`profile/` 是 Chrome 的用户数据（登录状态），`downloads/` 是下载。
    pub dir: PathBuf,
    /// 网页视口。
    pub viewport: Viewport,
    /// 每个请求的默认期限。
    pub request_timeout: Duration,
    /// 启动的期限：Chrome 第一次用这个目录时要建用户数据，比平时慢。
    pub launch_timeout: Duration,
    /// 测试专用：代理对这些本机地址放行（测试网页由本机的 HTTP 服务提供）。产品构建里没有这个字段。
    #[cfg(test)]
    pub(crate) test_allow: Vec<SocketAddr>,
    /// 测试专用：以 root 运行时关掉沙箱（Chrome 拒绝以 root 带沙箱运行，这台测试机器的容器里是 root）。
    #[cfg(test)]
    pub(crate) no_sandbox: bool,
}

impl LaunchOptions {
    /// 用专属目录建一份默认选项。
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            chrome: None,
            dir: dir.into(),
            viewport: Viewport::default(),
            request_timeout: Duration::from_secs(10),
            launch_timeout: Duration::from_secs(30),
            #[cfg(test)]
            test_allow: Vec::new(),
            #[cfg(test)]
            no_sandbox: false,
        }
    }

    /// Chrome 的用户数据目录。
    #[must_use]
    pub fn profile_dir(&self) -> PathBuf {
        self.dir.join("profile")
    }

    /// 下载目录。
    #[must_use]
    pub fn downloads_dir(&self) -> PathBuf {
        self.dir.join("downloads")
    }
}

/// 被控端的系统（决定去哪里找 Chrome、加哪些系统相关的参数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostOs {
    Mac,
    Linux,
    Other,
}

impl HostOs {
    pub(crate) fn current() -> Self {
        Self::from_name(std::env::consts::OS)
    }

    /// `std::env::consts::OS` 的名字 → 系统。
    fn from_name(os: &str) -> Self {
        match os {
            "macos" => HostOs::Mac,
            "linux" => HostOs::Linux,
            _ => HostOs::Other,
        }
    }
}

/// 一个候选位置：完整路径，或者在 PATH 里找的名字。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Candidate {
    Path(PathBuf),
    OnPath(&'static str),
}

fn candidates(os: HostOs, home: Option<&Path>) -> Vec<Candidate> {
    const MAC_APPS: [&str; 3] = [
        "Google Chrome.app/Contents/MacOS/Google Chrome",
        "Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
        "Chromium.app/Contents/MacOS/Chromium",
    ];
    match os {
        HostOs::Mac => {
            let mut out: Vec<Candidate> = MAC_APPS
                .iter()
                .map(|app| Candidate::Path(Path::new("/Applications").join(app)))
                .collect();
            if let Some(home) = home {
                out.extend(
                    MAC_APPS
                        .iter()
                        .map(|app| Candidate::Path(home.join("Applications").join(app))),
                );
            }
            out
        }
        HostOs::Linux => [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ]
        .into_iter()
        .map(Candidate::OnPath)
        .collect(),
        HostOs::Other => Vec::new(),
    }
}

/// 找 Chrome：先看环境变量 [`CHROME_ENV`]，再按系统找常见的安装位置。找不到时说明找过哪里、怎么办。
pub fn find_chrome() -> Result<PathBuf, Error> {
    find_chrome_in(
        std::env::var_os(CHROME_ENV),
        std::env::var_os("PATH"),
        std::env::var_os("HOME").map(PathBuf::from),
        HostOs::current(),
        &|p| p.is_file(),
    )
}

pub(crate) fn find_chrome_in(
    env: Option<OsString>,
    path_var: Option<OsString>,
    home: Option<PathBuf>,
    os: HostOs,
    is_file: &dyn Fn(&Path) -> bool,
) -> Result<PathBuf, Error> {
    if let Some(value) = env.filter(|v| !v.is_empty()) {
        let path = PathBuf::from(&value);
        return if is_file(&path) {
            Ok(path)
        } else {
            Err(Error::ChromeEnvInvalid {
                path: path.display().to_string(),
                reason: "文件不存在".into(),
            })
        };
    }
    let dirs: Vec<PathBuf> = path_var
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default();
    let mut searched = Vec::new();
    for candidate in candidates(os, home.as_deref()) {
        match candidate {
            Candidate::Path(path) => {
                if is_file(&path) {
                    return Ok(path);
                }
                searched.push(path.display().to_string());
            }
            Candidate::OnPath(name) => {
                if let Some(found) = dirs.iter().map(|d| d.join(name)).find(|p| is_file(p)) {
                    return Ok(found);
                }
                searched.push(format!("PATH 里的 {name}"));
            }
        }
    }
    if searched.is_empty() {
        return Err(Error::Unsupported(
            "这个系统上还不能自动找 Chrome，请用环境变量 PEERDESK_CHROME 指定",
        ));
    }
    Err(Error::ChromeNotFound { searched })
}

/// Chrome 的启动参数。
pub(crate) fn chrome_args(
    profile: &Path,
    proxy: SocketAddr,
    viewport: Viewport,
    os: HostOs,
    no_sandbox: bool,
) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(profile.as_os_str());
    let mut args: Vec<OsString> = vec![
        "--headless=new".into(),
        "--remote-debugging-pipe".into(),
        user_data_dir,
        format!("--proxy-server=http://{proxy}").into(),
        "--proxy-bypass-list=<-loopback>".into(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--mute-audio".into(),
        format!("--window-size={},{}", viewport.width, viewport.height).into(),
        format!(
            "--force-device-scale-factor={}",
            viewport.device_scale_factor
        )
        .into(),
    ];
    match os {
        HostOs::Mac => args.push("--use-mock-keychain".into()),
        HostOs::Linux => args.push("--password-store=basic".into()),
        HostOs::Other => {}
    }
    if no_sandbox {
        args.push("--no-sandbox".into());
    }
    // 启动时打开一个空白标签：它就是第一个标签。
    args.push("about:blank".into());
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_limits() {
        assert!(Viewport::default().check().is_ok());
        let bad = |w, h, s| {
            Viewport {
                width: w,
                height: h,
                device_scale_factor: s,
            }
            .check()
        };
        assert!(bad(0, 10, 1.0).unwrap_err().to_string().contains("0×10"));
        assert!(bad(10, 9000, 1.0).is_err());
        assert!(bad(10, 10, 0.1)
            .unwrap_err()
            .to_string()
            .contains("像素比 0.1"));
        assert!(bad(10, 10, f64::NAN).is_err());
        assert!(bad(8192, 8192, 4.0).is_ok());
    }

    #[test]
    fn options_layout() {
        let o = LaunchOptions::new("/data/c1");
        assert_eq!(o.profile_dir(), Path::new("/data/c1/profile"));
        assert_eq!(o.downloads_dir(), Path::new("/data/c1/downloads"));
        assert_eq!(o.request_timeout, Duration::from_secs(10));
        assert!(o.chrome.is_none());
    }

    #[test]
    fn env_variable_wins_and_is_checked() {
        let exists = |p: &Path| p == Path::new("/opt/chrome");
        let found = find_chrome_in(
            Some("/opt/chrome".into()),
            None,
            None,
            HostOs::Linux,
            &exists,
        );
        assert_eq!(found.unwrap(), Path::new("/opt/chrome"));
        let err =
            find_chrome_in(Some("/nope".into()), None, None, HostOs::Linux, &exists).unwrap_err();
        assert_eq!(
            err,
            Error::ChromeEnvInvalid {
                path: "/nope".into(),
                reason: "文件不存在".into()
            }
        );
        // 空的环境变量当作没设。
        let err = find_chrome_in(Some("".into()), None, None, HostOs::Linux, &exists).unwrap_err();
        assert!(matches!(err, Error::ChromeNotFound { .. }));
    }

    #[test]
    fn linux_searches_path() {
        let path_var = std::env::join_paths(["/usr/local/bin", "/usr/bin"]).unwrap();
        let exists = |p: &Path| p == Path::new("/usr/bin/chromium");
        let found = find_chrome_in(None, Some(path_var.clone()), None, HostOs::Linux, &exists);
        assert_eq!(found.unwrap(), Path::new("/usr/bin/chromium"));
        let err =
            find_chrome_in(None, Some(path_var), None, HostOs::Linux, &|_| false).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("PATH 里的 google-chrome、PATH 里的 google-chrome-stable"),
            "{text}"
        );
        assert!(text.contains("PEERDESK_CHROME"), "{text}");
        assert!(text.contains("https://www.google.com/chrome/"), "{text}");
    }

    #[test]
    fn mac_looks_in_applications() {
        let home = PathBuf::from("/Users/me");
        let want = Path::new("/Users/me/Applications/Chromium.app/Contents/MacOS/Chromium");
        let found = find_chrome_in(None, None, Some(home.clone()), HostOs::Mac, &|p| p == want);
        assert_eq!(found.unwrap(), want);
        let err = find_chrome_in(None, None, None, HostOs::Mac, &|_| false);
        let Err(Error::ChromeNotFound { searched }) = err else {
            panic!("{err:?}")
        };
        assert_eq!(searched.len(), 3, "没有 HOME 时只找 /Applications");
        assert_eq!(
            searched[0],
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
        );
        let err = find_chrome_in(None, None, None, HostOs::Other, &|_| true).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)));
        assert_eq!(HostOs::from_name("macos"), HostOs::Mac);
        assert_eq!(HostOs::from_name("linux"), HostOs::Linux);
        assert_eq!(HostOs::from_name("windows"), HostOs::Other);
        assert_eq!(HostOs::current(), HostOs::from_name(std::env::consts::OS));
    }

    #[test]
    fn args_cover_the_security_switches() {
        let proxy: SocketAddr = "127.0.0.1:4567".parse().unwrap();
        let vp = Viewport {
            width: 1024,
            height: 768,
            device_scale_factor: 2.0,
        };
        let args: Vec<String> = chrome_args(Path::new("/d/profile"), proxy, vp, HostOs::Mac, false)
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        for want in [
            "--headless=new",
            "--remote-debugging-pipe",
            "--user-data-dir=/d/profile",
            "--proxy-server=http://127.0.0.1:4567",
            "--proxy-bypass-list=<-loopback>",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--window-size=1024,768",
            "--force-device-scale-factor=2",
            "--use-mock-keychain",
            "--mute-audio",
        ] {
            assert!(args.iter().any(|a| a == want), "缺 {want}");
        }
        assert_eq!(args.last().map(String::as_str), Some("about:blank"));
        assert!(!args.iter().any(|a| a == "--no-sandbox"));
        assert!(
            !args.iter().any(|a| a.contains("remote-debugging-port")),
            "不开调试端口"
        );
        let linux = chrome_args(Path::new("/d"), proxy, vp, HostOs::Linux, true);
        assert!(linux.iter().any(|a| a == "--password-store=basic"));
        assert!(linux.iter().any(|a| a == "--no-sandbox"));
        let other = chrome_args(Path::new("/d"), proxy, vp, HostOs::Other, false);
        assert_eq!(other.len(), 12);
        let fractional = Viewport {
            device_scale_factor: 1.5,
            ..vp
        };
        let args = chrome_args(Path::new("/d"), proxy, fractional, HostOs::Other, false);
        assert!(args.iter().any(|a| a == "--force-device-scale-factor=1.5"));
    }
}
