//! 错误类型。每一种都说清原因；能给办法的给办法（找不到 Chrome、Chrome 起不来时尤其要说清）。

use std::fmt;

/// 专属 Chrome 的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// 没找到 Chrome。`searched` 是找过的位置。
    ChromeNotFound {
        /// 找过的位置（路径，或者“PATH 里的 xxx”）。
        searched: Vec<String>,
    },
    /// 环境变量指定的 Chrome 不能用。
    ChromeEnvInvalid {
        /// 环境变量的值。
        path: String,
        /// 为什么不能用。
        reason: String,
    },
    /// 这个系统上还不支持。
    Unsupported(&'static str),
    /// Chrome 起不来，或者刚起来就退出了。
    Launch {
        /// 原因。
        reason: String,
        /// Chrome 自己最后输出的几行（stderr），可能为空。
        stderr: String,
    },
    /// 本地文件、目录、进程操作失败。
    Io {
        /// 在做什么。
        what: &'static str,
        /// 系统给的原因。
        detail: String,
    },
    /// 参数不对（例如画面尺寸为 0）。
    Invalid(String),
    /// 请求过了期限还没有应答。
    Timeout {
        /// 请求的方法名。
        method: String,
        /// 等了多久（毫秒）。
        after_ms: u64,
    },
    /// 和 Chrome 的连接断了：Chrome 退出、崩溃，或者管道出错。
    Disconnected(String),
    /// Chrome 拒绝了请求。
    Protocol {
        /// 请求的方法名。
        method: String,
        /// Chrome 给的错误码。
        code: i64,
        /// Chrome 给的错误说明。
        message: String,
    },
    /// Chrome 发来的消息不符合协议。
    BadMessage(String),
    /// 地址不允许打开（只允许 http 和 https）。
    UrlRejected {
        /// 地址。
        url: String,
        /// 原因。
        reason: &'static str,
    },
    /// 导航失败，`error` 是 Chrome 给的网络错误（例如 `net::ERR_TUNNEL_CONNECTION_FAILED`）。
    Navigation {
        /// 地址。
        url: String,
        /// Chrome 给的错误。
        error: String,
    },
    /// 没有这个标签，或者还没有可用的标签。
    NoTab,
    /// 画面解码失败。
    Decode(String),
    /// 网页里的脚本出错。
    Script(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::ChromeNotFound { searched } => write!(
                f,
                "没找到 Chrome。找过：{}。办法：安装 Google Chrome（https://www.google.com/chrome/），\
                 或者用环境变量 {} 指定 Chrome 可执行文件的完整路径",
                searched.join("、"),
                crate::launcher::CHROME_ENV
            ),
            Error::ChromeEnvInvalid { path, reason } => write!(
                f,
                "环境变量 {} 指定的 Chrome（{path}）不能用：{reason}。办法：改成 Chrome 可执行文件的完整路径，\
                 或者去掉这个环境变量让程序自己找",
                crate::launcher::CHROME_ENV
            ),
            Error::Unsupported(what) => write!(f, "还不支持：{what}"),
            Error::Launch { reason, stderr } => {
                write!(f, "Chrome 起不来：{reason}")?;
                if !stderr.is_empty() {
                    write!(f, "。Chrome 最后的输出：\n{stderr}")?;
                }
                Ok(())
            }
            Error::Io { what, detail } => write!(f, "{what}失败：{detail}"),
            Error::Invalid(what) => write!(f, "参数不对：{what}"),
            Error::Timeout { method, after_ms } => {
                write!(f, "Chrome 在 {after_ms} 毫秒内没有应答 {method}")
            }
            Error::Disconnected(reason) => write!(f, "和 Chrome 的连接断了：{reason}"),
            Error::Protocol {
                method,
                code,
                message,
            } => write!(f, "Chrome 拒绝了 {method}（{code}）：{message}"),
            Error::BadMessage(what) => write!(f, "Chrome 发来的消息不符合协议：{what}"),
            Error::UrlRejected { url, reason } => write!(f, "不能打开 {url}：{reason}"),
            Error::Navigation { url, error } => write!(f, "打开 {url} 失败：{error}"),
            Error::NoTab => write!(f, "没有可用的标签"),
            Error::Decode(what) => write!(f, "画面解码失败：{what}"),
            Error::Script(what) => write!(f, "网页脚本出错：{what}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// 本地操作失败。
    pub(crate) fn io(what: &'static str, err: &std::io::Error) -> Self {
        Error::Io {
            what,
            detail: err.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_reads_as_a_sentence() {
        let cases = [
            (
                Error::ChromeNotFound {
                    searched: vec!["/a".into(), "PATH 里的 chromium".into()],
                },
                "找过：/a、PATH 里的 chromium",
            ),
            (
                Error::ChromeEnvInvalid {
                    path: "/x".into(),
                    reason: "不存在".into(),
                },
                "PEERDESK_CHROME 指定的 Chrome（/x）不能用：不存在",
            ),
            (Error::Unsupported("Windows"), "还不支持：Windows"),
            (
                Error::Launch {
                    reason: "退出码 1".into(),
                    stderr: String::new(),
                },
                "Chrome 起不来：退出码 1",
            ),
            (
                Error::Launch {
                    reason: "退出码 1".into(),
                    stderr: "boom".into(),
                },
                "最后的输出：\nboom",
            ),
            (
                Error::io("建目录", &std::io::Error::other("满了")),
                "建目录失败：满了",
            ),
            (Error::Invalid("宽度为 0".into()), "参数不对：宽度为 0"),
            (
                Error::Timeout {
                    method: "Page.navigate".into(),
                    after_ms: 10,
                },
                "10 毫秒内没有应答 Page.navigate",
            ),
            (Error::Disconnected("退出了".into()), "连接断了：退出了"),
            (
                Error::Protocol {
                    method: "X.y".into(),
                    code: -32000,
                    message: "no".into(),
                },
                "拒绝了 X.y（-32000）：no",
            ),
            (Error::BadMessage("坏了".into()), "不符合协议：坏了"),
            (
                Error::UrlRejected {
                    url: "file:///".into(),
                    reason: "只允许 http 和 https",
                },
                "不能打开 file:///",
            ),
            (
                Error::Navigation {
                    url: "http://a".into(),
                    error: "net::X".into(),
                },
                "打开 http://a 失败：net::X",
            ),
            (Error::NoTab, "没有可用的标签"),
            (Error::Decode("截断".into()), "解码失败：截断"),
            (
                Error::Script("ReferenceError".into()),
                "脚本出错：ReferenceError",
            ),
        ];
        for (err, expect) in cases {
            let text = err.to_string();
            assert!(text.contains(expect), "{text} 应包含 {expect}");
            // 实现了标准错误接口，可以装进 Box<dyn Error>。
            let boxed: Box<dyn std::error::Error> = Box::new(err);
            assert_eq!(boxed.to_string(), text);
        }
    }
}
