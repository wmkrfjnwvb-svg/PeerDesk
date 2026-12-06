//! 地址规则：只允许 http 和 https。
//!
//! 三处用到：
//! - 地址栏和新标签（[`check_url`]、[`address_to_url`]）：用户只能打开 http、https；
//! - `Fetch` 拦截（[`request_allowed`]）：网页发出的请求只放行 http、https，`file://` 等直接失败；
//! - 标签地址守卫（[`tab_url_allowed`]）：`chrome://` 这类内部页面不经过 `Fetch`（实测 `chrome://version`
//!   拦不住），标签的地址一旦变成不允许的，立刻换成空白页。网页自己打不开这些地址（Chrome 不让网页跳到
//!   `chrome://`、`file://`），这一道是兜底。
//!
//! 用允许名单，不用禁止名单：以后 Chrome 加了新的内部协议也不会漏。

use crate::Error;

/// 协议名（冒号之前的部分，转成小写）。不像协议名的返回 `None`。
pub(crate) fn scheme_of(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once(':')?;
    let mut chars = scheme.chars();
    let first_is_letter = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    (first_is_letter && rest_ok).then(|| scheme.to_ascii_lowercase())
}

const ONLY_HTTP: &str = "只允许 http 和 https 地址";

/// 检查要打开的地址：协议是 http 或 https，有主机名，没有空白和控制字符。
pub fn check_url(url: &str) -> Result<(), Error> {
    let reject = |reason| {
        Err(Error::UrlRejected {
            url: url.to_owned(),
            reason,
        })
    };
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return reject("地址里不能有空格或控制字符");
    }
    match scheme_of(url).as_deref() {
        Some("http" | "https") => {}
        _ => return reject(ONLY_HTTP),
    }
    // 协议后面必须是 //主机名
    let rest = url.split_once(':').map_or("", |(_, rest)| rest);
    let Some(authority) = rest.strip_prefix("//") else {
        return reject("地址里没有主机名");
    };
    let authority = authority.split(['/', '?', '#']).next().unwrap_or_default();
    // 去掉“用户名:密码@”和端口。
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host.starts_with('[') {
        host.split_once(']')
            .map_or("", |(h, _)| h.trim_start_matches('['))
    } else {
        host.split(':').next().unwrap_or_default()
    };
    if host.is_empty() {
        return reject("地址里没有主机名");
    }
    Ok(())
}

/// 地址栏里输入的文字 → 要打开的地址。没写协议的补上 `https://`（`example.com`、`example.com:8443/a`）。
pub fn address_to_url(input: &str) -> Result<String, Error> {
    let text = input.trim();
    if text.is_empty() {
        return Err(Error::UrlRejected {
            url: String::new(),
            reason: "地址是空的",
        });
    }
    // “主机名:端口”在语法上也像“协议:内容”，冒号后面是数字的当作端口。
    let after_colon_is_digit = text
        .split_once(':')
        .is_some_and(|(_, rest)| rest.starts_with(|c: char| c.is_ascii_digit()));
    let url = if scheme_of(text).is_some() && !after_colon_is_digit {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    check_url(&url)?;
    Ok(url)
}

/// `Fetch` 拦截时，这个请求放不放行。
pub(crate) fn request_allowed(url: &str) -> bool {
    matches!(scheme_of(url).as_deref(), Some("http" | "https"))
}

/// 标签停在这个地址上是否允许：http、https，空白页，Chrome 自己的出错页（打不开时显示的就是它），
/// 以及网页自己生成的内容（`data:`、`blob:`，它们不读本机文件也不访问网络）。
pub(crate) fn tab_url_allowed(url: &str) -> bool {
    match scheme_of(url).as_deref() {
        Some("http" | "https" | "data" | "blob") => true,
        // 空白页可以带 # 或 ?（window.open('about:blank#x')）。
        Some("about") => {
            let page = url.split(['#', '?']).next().unwrap_or_default();
            matches!(page, "about:blank" | "about:srcdoc")
        }
        Some("chrome-error") => url.starts_with("chrome-error://chromewebdata/"),
        Some(_) | None => url.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemes() {
        assert_eq!(scheme_of("HTTPS://a").as_deref(), Some("https"));
        assert_eq!(
            scheme_of("view-source:http://a").as_deref(),
            Some("view-source")
        );
        assert_eq!(scheme_of("c+d.e:x").as_deref(), Some("c+d.e"));
        assert_eq!(scheme_of("no-colon"), None);
        assert_eq!(scheme_of("1http://a"), None);
        assert_eq!(scheme_of(":x"), None);
        assert_eq!(scheme_of("a b:x"), None);
    }

    #[test]
    fn only_http_and_https_with_a_host() {
        for ok in [
            "http://example.com",
            "https://example.com/a?b#c",
            "HTTP://EXAMPLE.COM",
            "https://user:pw@example.com:8443/",
            "http://[::1]:8080/",
            "http://127.0.0.1/",
        ] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        for (bad, reason) in [
            ("file:///etc/passwd", ONLY_HTTP),
            ("chrome://settings", ONLY_HTTP),
            ("javascript:alert(1)", ONLY_HTTP),
            ("about:blank", ONLY_HTTP),
            ("data:text/html,x", ONLY_HTTP),
            ("ftp://example.com", ONLY_HTTP),
            ("example.com", ONLY_HTTP),
            ("http:example.com", "地址里没有主机名"),
            ("http://", "地址里没有主机名"),
            ("http:///path", "地址里没有主机名"),
            ("http://user@/", "地址里没有主机名"),
            ("http://[]/", "地址里没有主机名"),
            ("http://:80/", "地址里没有主机名"),
            ("http://a b.com", "地址里不能有空格或控制字符"),
            ("http://a.com/\n", "地址里不能有空格或控制字符"),
        ] {
            assert_eq!(
                check_url(bad),
                Err(Error::UrlRejected {
                    url: bad.into(),
                    reason
                }),
                "{bad}"
            );
        }
    }

    #[test]
    fn address_bar_adds_https() {
        assert_eq!(
            address_to_url(" example.com ").unwrap(),
            "https://example.com"
        );
        assert_eq!(
            address_to_url("example.com:8443/a").unwrap(),
            "https://example.com:8443/a"
        );
        assert_eq!(address_to_url("http://a.com").unwrap(), "http://a.com");
        assert!(address_to_url("file:///etc/hosts").is_err());
        assert!(address_to_url("javascript:alert(1)").is_err());
        assert!(address_to_url("chrome://version").is_err());
        assert!(address_to_url("rust lang").is_err());
        assert_eq!(
            address_to_url("  "),
            Err(Error::UrlRejected {
                url: String::new(),
                reason: "地址是空的"
            })
        );
    }

    #[test]
    fn requests_and_tab_urls() {
        assert!(request_allowed("https://a/"));
        assert!(request_allowed("http://a/"));
        assert!(!request_allowed("file:///etc/passwd"));
        assert!(!request_allowed("chrome://version"));
        assert!(!request_allowed("garbage"));
        for ok in [
            "",
            "about:blank",
            "about:srcdoc",
            "about:blank#popup",
            "about:blank?x",
            "https://a/",
            "data:text/html,x",
            "blob:https://a/1",
            "chrome-error://chromewebdata/",
        ] {
            assert!(tab_url_allowed(ok), "{ok}");
        }
        for bad in [
            "chrome://version/",
            "about:settings",
            "about:blankx",
            "file:///etc/passwd",
            "view-source:https://a/",
            "devtools://devtools/",
            "chrome-error://other/",
            "nonsense",
        ] {
            assert!(!tab_url_allowed(bad), "{bad}");
        }
    }
}
