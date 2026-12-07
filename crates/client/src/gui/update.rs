//! 检查更新：问项目 GitHub Releases 的最新版本，和本程序的版本比。只检查，不自动安装
//! （自动安装等 Velopack 接入后再做，见 `docs/design/peerdesk/pages/home.md`）。
//!
//! 取网页用系统自带的 `curl`（Windows 10 1803 起、macOS 和主流 Linux 都有）：客户端里没有 HTTPS 客户端，
//! 为一次查询引进一整套（TLS 根证书、HTTP 栈）不划算；`curl` 缺了或连不上时，菜单里如实写原因，
//! 不静默当成“已是最新”。发给 GitHub 的只有固定的请求头，不带任何设备信息。

use std::process::Command;

use super::i18n::Strings;

/// 版本说明：`v0.1.0 · a0607b6`。提交号编译时写入，拿不到时是 `dev`。
#[must_use]
pub fn version_caption() -> String {
    caption(env!("CARGO_PKG_VERSION"), env!("PEERDESK_COMMIT"))
}

/// 拼版本和提交号。
fn caption(version: &str, commit: &str) -> String {
    format!("v{version} · {commit}")
}

/// 官网（产品负责人 12-06 定）。侧栏左下角的 logo 和“更多 → 官网”都打开它；地址只放在这一个常量里，
/// 以后要换（例如由官网下发的配置覆盖）只改这里。
pub const WEBSITE: &str = "https://peerdesk.ai";

/// 查最新版本的接口：项目 GitHub Releases 的最新一个正式版本。
pub const LATEST_API: &str = "https://api.github.com/repos/peerdesk/peerdesk/releases/latest";

/// 有新版本时“下载”打开的页面（接口没给出地址时用）。官网还没上线，检查更新暂时仍走 GitHub Releases。
pub const RELEASES_PAGE: &str = "https://github.com/peerdesk/peerdesk/releases/latest";

/// 查询最长等多久（秒）。
const TIMEOUT_SECS: &str = "10";

/// 检查更新的状态：菜单里就地显示，不弹窗。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum State {
    /// 还没查过。
    #[default]
    Idle,
    /// 正在查。
    Checking,
    /// 已是最新（带着当前版本号）。
    UpToDate(String),
    /// 有新版本：版本号和下载页。
    Available {
        /// 新版本号。
        version: String,
        /// 下载页。
        url: String,
    },
    /// 没查成：原因（已经翻译成界面语言）。
    Failed(String),
}

impl State {
    /// 菜单项上写的字。
    #[must_use]
    pub fn label(&self, s: &Strings) -> String {
        match self {
            Self::Idle => s.check_update.to_owned(),
            Self::Checking => s.update_checking.to_owned(),
            Self::UpToDate(version) => s.update_latest.replace("{version}", version),
            Self::Available { version, .. } => s.update_available.replace("{version}", version),
            Self::Failed(why) => s.update_failed.replace("{why}", why),
        }
    }

    /// 点这个菜单项会做什么。
    #[must_use]
    pub const fn click(&self) -> Click {
        match self {
            Self::Checking => Click::Nothing,
            Self::Available { .. } => Click::Download,
            Self::Idle | Self::UpToDate(_) | Self::Failed(_) => Click::Check,
        }
    }
}

/// 点“检查更新”菜单项的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    /// 开始（重新）检查。
    Check,
    /// 打开下载页。
    Download,
    /// 正在检查，什么都不做。
    Nothing,
}

/// 最新发布的版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// 版本号（去掉了开头的 v）。
    pub version: String,
    /// 发布页地址。
    pub url: String,
}

/// 读 JSON 里某个键的字符串值（顶层、第一处出现的）。只处理 GitHub 回复里用到的写法：
/// 引号里的反斜杠转义（`\"` `\\` `\/` `\n` `\t` 和 `\uXXXX` 里的基本字符）。找不到、不是字符串时返回 `None`。
#[must_use]
fn json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let after = json.split_once(&needle)?.1;
    let after = after.trim_start().strip_prefix(':')?.trim_start();
    let mut chars = after.strip_prefix('"')?.chars();
    let mut out = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(
                        u32::from_str_radix(&hex, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .unwrap_or('\u{FFFD}'),
                    );
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
}

/// 从 GitHub 的 `releases/latest` 回复里取版本号和发布页；看不懂时 `None`。
#[must_use]
pub fn parse_release(json: &str) -> Option<Release> {
    let tag = json_string(json, "tag_name")?;
    let version = tag.trim().trim_start_matches(['v', 'V']).to_owned();
    if version.is_empty() {
        return None;
    }
    let url = json_string(json, "html_url")
        .filter(|u| u.starts_with("https://"))
        .unwrap_or_else(|| RELEASES_PAGE.to_owned());
    Some(Release { version, url })
}

/// 版本号拆成数字段：`1.0.1`、`v1.0.1`、`1.0.1-rc1`、`1.0.1+abc` 都取前面的数字；
/// 某一段不是数字（或为空）当作 0。
fn parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

/// `latest` 比 `current` 新吗。按数字段逐段比，缺的段当 0（`1.0` 和 `1.0.0` 一样）。
/// 带预发布后缀的（`1.1.0-rc1`）当作它前面的数字比：比当前新就提示；相同时不提示。
#[must_use]
pub fn is_newer(latest: &str, current: &str) -> bool {
    let (a, b) = (parts(latest), parts(current));
    let n = a.len().max(b.len());
    for i in 0..n {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

/// 把取回的网页内容变成检查结果。`current` 是本程序的版本。
#[must_use]
pub fn decide(body: &str, current: &str, s: &Strings) -> State {
    match parse_release(body) {
        Some(release) if is_newer(&release.version, current) => State::Available {
            version: release.version,
            url: release.url,
        },
        Some(_) => State::UpToDate(current.to_owned()),
        None => State::Failed(s.update_bad_reply.to_owned()),
    }
}

/// `curl` 失败的原因，翻成一句话。`code` 是退出码（被信号杀掉时没有），`stderr` 是它的错误输出。
/// `-f` 让服务器返回 4xx 时退出码为 22：404 是项目还没有发布正式版本，其余照实写。
#[must_use]
pub fn explain_failure(code: Option<i32>, stderr: &str, s: &Strings) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or_default();
    if code == Some(22) && line.contains("404") {
        return s.update_no_release.to_owned();
    }
    if line.is_empty() {
        format!(
            "curl {}",
            code.map_or_else(|| "?".to_owned(), |c| c.to_string())
        )
    } else {
        line.trim_start_matches("curl: ").to_owned()
    }
}

/// 用 `curl` 取一个网址的内容。失败时返回写好的原因（已翻译）。
///
/// # Errors
/// 找不到 `curl`、连不上、服务器返回错误时返回原因。
pub fn fetch(url: &str, s: &Strings) -> Result<String, String> {
    run("curl", url, s)
}

/// [`fetch`] 用哪个程序取由调用方给（测试里换成别的程序，走一遍各种结果）。
fn run(program: &str, url: &str, s: &Strings) -> Result<String, String> {
    let output = Command::new(program)
        .args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--max-time",
            TIMEOUT_SECS,
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "User-Agent: PeerDesk",
            url,
        ])
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                s.update_no_curl.to_owned()
            } else {
                e.to_string()
            }
        })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(explain_failure(
            output.status.code(),
            &String::from_utf8_lossy(&output.stderr),
            s,
        ))
    }
}

/// 检查一次：取最新版本、和 `current` 比，给出结果状态。在后台线程里调用（会等网络）。
#[must_use]
pub fn check(url: &str, current: &str, s: &Strings) -> State {
    match fetch(url, s) {
        Ok(body) => decide(&body, current, s),
        Err(why) => State::Failed(why),
    }
}

#[cfg(test)]
mod tests {
    use super::super::i18n::{EN, ZH};
    use super::*;

    #[test]
    fn version_caption_has_version_and_commit() {
        assert_eq!(caption("0.1.0", "a0607b6"), "v0.1.0 · a0607b6");
        let c = version_caption();
        assert!(c.starts_with('v') && c.contains(env!("PEERDESK_COMMIT")));
    }

    const REPLY: &str = r#"{"url":"https://api.github.com/x","html_url":"https://github.com/peerdesk/peerdesk/releases/tag/v1.0.1","tag_name": "v1.0.1","name":"PeerDesk \"1.0.1\"","draft":false}"#;

    #[test]
    fn check_reads_a_real_reply_from_a_local_server() {
        use std::io::{Read, Write};
        // 本机起一个只答一次的小服务，走一遍真的取页面、读版本、比版本
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request).unwrap();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{REPLY}",
                REPLY.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
        });
        let state = check(&format!("http://127.0.0.1:{port}/"), "1.0.0", &ZH);
        // 先判结果再等小服务：取页面没连上时它一直等连接，先等它测试就卡住（判失败时直接结束，不等）
        let State::Available { version, .. } = state else {
            panic!("服务说有 1.0.1，当前 1.0.0，应该是有新版本：{state:?}");
        };
        server.join().unwrap();
        assert_eq!(version, "1.0.1");
    }

    #[test]
    fn check_reports_a_failed_fetch_instead_of_saying_up_to_date() {
        // 本机没有服务在听的端口：取不到页面，结果必须是失败（并带原因），不能当成“已是最新”
        let State::Failed(why) = check("http://127.0.0.1:9/", "1.0.0", &ZH) else {
            panic!("取不到页面应该是失败");
        };
        assert!(!why.is_empty());
    }

    #[test]
    fn reads_the_version_and_page_from_the_github_reply() {
        let release = parse_release(REPLY).unwrap();
        assert_eq!(release.version, "1.0.1");
        assert_eq!(
            release.url,
            "https://github.com/peerdesk/peerdesk/releases/tag/v1.0.1"
        );
        // 没有发布页地址（或不是 https）时用固定的发布页
        let bare = parse_release(r#"{"tag_name":"V2.0"}"#).unwrap();
        assert_eq!(
            (bare.version.as_str(), bare.url.as_str()),
            ("2.0", RELEASES_PAGE)
        );
        let odd = parse_release(r#"{"tag_name":"1.2","html_url":"javascript:alert(1)"}"#).unwrap();
        assert_eq!(odd.url, RELEASES_PAGE);
        // 看不懂的回复
        for bad in [
            "",
            "not json",
            r#"{"tag_name":""}"#,
            r#"{"tag_name":42}"#,
            r#"{"tag_name":"v"}"#,
        ] {
            assert_eq!(parse_release(bad), None, "{bad:?}");
        }
        // 转义
        assert_eq!(
            json_string(r#"{"a":"x\"y\\z\/w\n\tAé"}"#, "a").as_deref(),
            Some("x\"y\\z/w\n\tAé")
        );
        assert_eq!(
            json_string(r#"{"a":"\uZZZZ"}"#, "a").as_deref(),
            Some("\u{FFFD}")
        );
        assert_eq!(json_string(r#"{"a":"unterminated"#, "a"), None);
        assert_eq!(json_string(r#"{"a" "no colon"}"#, "a"), None);
    }

    #[test]
    fn versions_compare_by_number_not_by_text() {
        for (latest, current, newer) in [
            ("1.0.1", "1.0.0", true),
            ("1.0.0", "1.0.0", false),
            ("1.0.0", "1.0.1", false),
            ("1.10.0", "1.9.0", true),
            ("2.0", "1.9.9", true),
            ("1.0", "1.0.0", false),
            ("1.0.0.1", "1.0.0", true),
            ("v1.1.0", "1.0.5", true),
            ("1.1.0-rc1", "1.0.5", true),
            ("1.0.0-rc1", "1.0.0", false),
            ("x", "1.0.0", false),
            ("1.0.0", "x", true),
        ] {
            assert_eq!(is_newer(latest, current), newer, "{latest} vs {current}");
        }
    }

    #[test]
    fn the_reply_becomes_a_state_in_the_menu() {
        let up = decide(REPLY, "1.0.1", &ZH);
        assert_eq!(up, State::UpToDate("1.0.1".to_owned()));
        assert_eq!(up.label(&ZH), "已是最新版本 1.0.1");
        assert_eq!(up.click(), Click::Check);
        let new = decide(REPLY, "1.0.0", &ZH);
        assert!(matches!(&new, State::Available { version, .. } if version == "1.0.1"));
        assert_eq!(new.label(&ZH), "有新版本 1.0.1 · 下载");
        assert_eq!(new.label(&EN), "New version 1.0.1 · Download");
        assert_eq!(new.click(), Click::Download);
        let bad = decide("<html>", "1.0.0", &ZH);
        assert_eq!(bad, State::Failed("更新服务器的回复看不懂".to_owned()));
        assert_eq!(bad.label(&ZH), "连不上更新服务器：更新服务器的回复看不懂");
        assert_eq!(bad.click(), Click::Check);
        assert_eq!(State::Idle.label(&ZH), "检查更新");
        assert_eq!(State::Idle.click(), Click::Check);
        assert_eq!(State::Checking.label(&ZH), "正在检查…");
        assert_eq!(State::Checking.click(), Click::Nothing);
        assert_eq!(State::default(), State::Idle);
    }

    #[test]
    fn curl_failures_are_explained() {
        let e = "curl: (22) The requested URL returned error: 404\n";
        assert_eq!(explain_failure(Some(22), e, &ZH), "项目还没有发布正式版本");
        assert_eq!(
            explain_failure(
                Some(6),
                "curl: (6) Could not resolve host: api.github.com\n",
                &ZH
            ),
            "(6) Could not resolve host: api.github.com"
        );
        assert_eq!(
            explain_failure(
                Some(22),
                "curl: (22) The requested URL returned error: 403",
                &ZH
            ),
            "(22) The requested URL returned error: 403"
        );
        assert_eq!(explain_failure(Some(28), "", &ZH), "curl 28");
        assert_eq!(explain_failure(None, "\n", &ZH), "curl ?");
    }

    /// 真的跑一次 curl，连一个没人监听的本机端口：一定失败，并且是一句原因，不是“已是最新”。
    /// （机器上没有 curl 时失败的原因是“找不到 curl”，同样是失败。）
    #[test]
    fn a_failing_fetch_reports_why() {
        let state = check("http://127.0.0.1:9/releases/latest", "1.0.0", &ZH);
        assert!(
            matches!(&state, State::Failed(why) if !why.is_empty()),
            "{state:?}"
        );
        assert!(fetch("http://127.0.0.1:9/", &EN).is_err());
    }

    /// 取网页的各种结局：程序找不到、起不来、成功、失败（用系统里现成的小程序代替 curl）。
    #[cfg(unix)]
    #[test]
    fn running_the_download_tool_covers_every_outcome() {
        let missing = run("peerdesk-no-such-tool", "http://x", &ZH);
        assert_eq!(missing, Err("找不到系统自带的下载工具 curl".to_owned()));
        // 路径是个文件夹：起不来，但不是“找不到”
        let refused = run("/", "http://x", &EN).unwrap_err();
        assert!(!refused.is_empty() && !refused.contains("curl was not found"));
        assert_eq!(run("true", "http://x", &ZH), Ok(String::new()));
        assert_eq!(run("false", "http://x", &ZH), Err("curl 1".to_owned()));
    }

    #[test]
    fn the_constants_point_at_the_project() {
        assert!(LATEST_API.starts_with("https://api.github.com/repos/"));
        assert!(RELEASES_PAGE.starts_with("https://github.com/peerdesk/peerdesk/"));
        assert_eq!(WEBSITE, "https://peerdesk.ai");
    }
}
