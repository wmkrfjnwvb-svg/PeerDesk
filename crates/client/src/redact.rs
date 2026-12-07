//! 会话日志上传前的脱敏：把 IP 地址、MAC 地址、Wi-Fi 名称、设备码、用户目录里的用户名换成占位符。
//!
//! 规则移植自 `scripts/anonymize-log.py`，区别：
//! - 占位符带地址的类别（公网、私网、CGNAT……），排查网络问题要看类别，不要看具体地址；
//! - 同一个值在一次上传里总是换成同一个占位符（`<公网1>` 一直是同一个地址），日志里的对应关系不变；
//! - 端口保留：`1.2.3.4:22670` → `<公网1>:22670`，`[2001:db8::1]:443` → `<IPv6公网1>:443`；
//! - 不动：回环地址（127.0.0.1、::1）、0.0.0.0、组播和广播，以及 8 位的会话号、7 位的提交号；
//! - 设备指纹（16 到 64 位的小写十六进制）换成 `<指纹N>`，不上传原始编号；服务器仍然知道是哪台设备传的（文件名里有设备指纹前缀）。

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};

/// 一次上传里共用的占位符表：同一个值同一个占位符，每个类别各自从 1 编号。
#[derive(Debug, Default)]
pub struct Redactor {
    seen: BTreeMap<(&'static str, String), usize>,
    counts: BTreeMap<&'static str, usize>,
}

impl Redactor {
    /// 新的空表。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 这个类别里 `value` 的占位符：`<类别N>`。
    fn token(&mut self, class: &'static str, value: &str) -> String {
        let key = (class, value.to_owned());
        let n = if let Some(n) = self.seen.get(&key) {
            *n
        } else {
            let n = self.counts.get(class).copied().unwrap_or(0) + 1;
            let _ = self.counts.insert(class, n);
            let _ = self.seen.insert(key, n);
            n
        };
        format!("<{class}{n}>")
    }

    /// 脱敏一整段日志（多行）。
    pub fn text(&mut self, text: &str) -> String {
        text.split_inclusive('\n')
            .map(|line| self.line(line))
            .collect()
    }

    /// 脱敏一行。
    pub fn line(&mut self, line: &str) -> String {
        let line = self.ssid(line);
        let line = self.device_code(&line);
        let line = home_dir(&line);
        let line = self.macs(&line);
        let line = self.addresses(&line);
        self.fingerprints(&line)
    }

    /// 设备指纹：连续 16 到 64 位十六进制、全是小写、至少有一个 a-f（纯数字的当时间戳，不动）→ `<指纹N>`。
    fn fingerprints(&mut self, line: &str) -> String {
        let mut out = String::with_capacity(line.len());
        let mut run = String::new();
        for c in line.chars().chain(std::iter::once('\n')) {
            if c.is_ascii_hexdigit() {
                run.push(c);
                continue;
            }
            let is_print = (16..=64).contains(&run.len())
                && !run.bytes().any(|b| b.is_ascii_uppercase())
                && run.bytes().any(|b| b.is_ascii_lowercase());
            if is_print {
                out.push_str(&self.token("指纹", &run));
            } else {
                out.push_str(&run);
            }
            run.clear();
            out.push(c);
        }
        // 末尾补的换行去掉
        out.pop();
        out
    }

    /// Wi-Fi 名称：`SSID: 名字`、`ssid=名字`、`Wi-Fi 名称：“名字”` 等，名字换成 `<Wi-Fi名N>`。
    fn ssid(&mut self, line: &str) -> String {
        const KEYS: [&str; 6] = [
            "ssid",
            "wi-fi 名称",
            "wi-fi名称",
            "wifi 名称",
            "无线网络名称",
            "wlan 名称",
        ];
        let lower = line.to_lowercase();
        // 小写化改变了字节长度（个别字符）就没法按位置替换，原样返回
        if lower.len() != line.len() {
            return line.to_owned();
        }
        let Some((start, key_len)) = KEYS
            .iter()
            .filter_map(|k| lower.find(k).map(|i| (i, k.len())))
            .min_by_key(|(i, _)| *i)
        else {
            return line.to_owned();
        };
        let after = start + key_len;
        let rest = line.get(after..).unwrap_or_default();
        // 关键字后面要有冒号、等号或引号才算“名称是……”（“读取 SSID 失败”这样的句子不动）
        if !rest
            .trim_start()
            .starts_with([':', '：', '=', '"', '\'', '“', '「', '『'])
        {
            return line.to_owned();
        }
        // 跳过分隔：空白、冒号、等号
        let sep_len = rest
            .char_indices()
            .find(|(_, c)| !(c.is_whitespace() || matches!(c, ':' | '：' | '=')))
            .map_or(rest.len(), |(i, _)| i);
        let value_area = rest.get(sep_len..).unwrap_or_default();
        let (open, body) = match value_area.chars().next() {
            Some(c @ ('"' | '\'' | '“' | '「' | '『')) => {
                (Some(c), value_area.get(c.len_utf8()..).unwrap_or_default())
            }
            _ => (None, value_area),
        };
        let end = match open {
            Some('"') => body.find('"'),
            Some('\'') => body.find('\''),
            Some('“') => body.find('”'),
            Some('「') => body.find('」'),
            Some(_) => body.find('』'),
            None => body.find(['\n', '\r', ',', '，', '、', ';', '；']),
        }
        .unwrap_or(body.len());
        let name = body.get(..end).unwrap_or_default().trim_end();
        if name.is_empty() {
            return line.to_owned();
        }
        let token = self.token("Wi-Fi名", name);
        let head_len = after + sep_len + (value_area.len() - body.len());
        let head = line.get(..head_len).unwrap_or_default();
        let tail = body.get(name.len()..).unwrap_or_default();
        format!("{head}{token}{tail}")
    }

    /// 设备码：`设备码 123 456 789` → `设备码 <码1>`。
    fn device_code(&mut self, line: &str) -> String {
        const KEY: &str = "设备码";
        let mut out = String::with_capacity(line.len());
        let mut rest = line;
        while let Some(i) = rest.find(KEY) {
            let (head, tail) = rest.split_at(i + KEY.len());
            out.push_str(head);
            let spaces = tail.len() - tail.trim_start_matches(' ').len();
            let digits_area = tail.get(spaces..).unwrap_or_default();
            // 9 位数字，三位一组，组间至多一个空格
            let mut digits = String::new();
            let mut used = 0;
            let mut chars = digits_area.char_indices().peekable();
            while let Some((idx, c)) = chars.next() {
                if c.is_ascii_digit() {
                    digits.push(c);
                    used = idx + 1;
                } else if c == ' '
                    && digits.len() < 9
                    && !digits.is_empty()
                    && digits.len().is_multiple_of(3)
                    && chars.peek().is_some_and(|(_, n)| n.is_ascii_digit())
                {
                    // 组间空格，继续
                } else {
                    break;
                }
            }
            if digits.len() == 9 {
                out.push_str(tail.get(..spaces).unwrap_or_default());
                out.push_str(&self.token("码", &digits));
                rest = digits_area.get(used..).unwrap_or_default();
            } else {
                rest = tail;
            }
        }
        out.push_str(rest);
        out
    }

    /// MAC 地址：六组两位十六进制，用 `:` 或 `-` 连接。
    fn macs(&mut self, line: &str) -> String {
        let chars: Vec<char> = line.chars().collect();
        let mut out = String::with_capacity(line.len());
        let mut i = 0;
        while i < chars.len() {
            if let Some(len) = mac_at(&chars, i) {
                let text: String = chars.iter().skip(i).take(len).collect();
                out.push_str(&self.token("MAC", &text.to_lowercase().replace('-', ":")));
                i += len;
            } else {
                if let Some(c) = chars.get(i) {
                    out.push(*c);
                }
                i += 1;
            }
        }
        out
    }

    /// IPv4 和 IPv6 地址。
    fn addresses(&mut self, line: &str) -> String {
        let chars: Vec<char> = line.chars().collect();
        let mut out = String::with_capacity(line.len());
        let mut i = 0;
        while i < chars.len() {
            let at_boundary = i == 0
                || chars.get(i - 1).is_some_and(|p| {
                    !(p.is_ascii_alphanumeric() || matches!(p, '.' | ':' | '_' | '<' | '-'))
                });
            let bracket = chars.get(i) == Some(&'[');
            let start = if bracket { i + 1 } else { i };
            let starts_like_addr = chars
                .get(start)
                .is_some_and(|c| c.is_ascii_hexdigit() || *c == ':');
            if at_boundary && starts_like_addr {
                if let Some((token, next)) = self.address_at(&chars, start, bracket) {
                    out.push_str(&token);
                    i = next;
                    continue;
                }
            }
            if let Some(c) = chars.get(i) {
                out.push(*c);
            }
            i += 1;
        }
        out
    }

    /// 从 `start` 起是不是一个地址；是的话返回占位符和地址之后的位置。
    fn address_at(
        &mut self,
        chars: &[char],
        start: usize,
        bracket: bool,
    ) -> Option<(String, usize)> {
        let word_after = |at: usize| {
            chars
                .get(at)
                .is_none_or(|n| !(n.is_ascii_alphanumeric() || *n == '_'))
        };
        // IPv4 先试：点分十进制，后面可以跟 `:端口`（端口留着）
        let v4: String = chars
            .iter()
            .skip(start)
            .take_while(|c| c.is_ascii_digit() || **c == '.')
            .collect();
        let v4 = v4.trim_end_matches('.');
        let v4_len = v4.chars().count();
        if !bracket && word_after(start + v4_len) && v4.matches('.').count() == 3 {
            if let Some(token) = self.classify(v4) {
                return Some((token, start + v4_len));
            }
        }
        let run: String = chars
            .iter()
            .skip(start)
            .take_while(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
            .collect();
        let run_len = run.chars().count();
        // 紧跟着的 % 区域标识（fe80::1%en0）也算地址的一部分
        let mut zone = 0;
        if run.contains(':') && chars.get(start + run_len) == Some(&'%') {
            zone = 1 + chars
                .iter()
                .skip(start + run_len + 1)
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                .count();
        }
        // 末尾的 `.`、`:` 属于标点（句号、分隔）；`fe80::` 这种以 :: 结尾的合法写法不裁
        let trimmed = if run.ends_with("::") && run.parse::<Ipv6Addr>().is_ok() {
            run.as_str()
        } else {
            run.trim_end_matches(['.', ':'])
        };
        let used = trimmed.chars().count();
        let end = start + used + zone;
        if !word_after(end) {
            return None;
        }
        let token = self.classify(trimmed)?;
        let closed = bracket && chars.get(end) == Some(&']');
        Some((token, end + usize::from(closed)))
    }

    /// 是地址就返回占位符；不是（时间、版本号）或者不用换（回环）返回 `None`。
    fn classify(&mut self, text: &str) -> Option<String> {
        if text.contains(':') {
            let addr: Ipv6Addr = text.parse().ok()?;
            let class = ipv6_class(&addr)?;
            return Some(self.token(class, &addr.to_string()));
        }
        // 严格的点分十进制：四段，每段 1~3 位
        if text.split('.').count() != 4 || text.split('.').any(|p| p.is_empty() || p.len() > 3) {
            return None;
        }
        let addr: Ipv4Addr = text.parse().ok()?;
        let class = ipv4_class(&addr)?;
        Some(self.token(class, &addr.to_string()))
    }
}

/// IPv4 的类别；不用换的（回环、未指定、组播、广播）为 `None`。
fn ipv4_class(a: &Ipv4Addr) -> Option<&'static str> {
    let [o0, o1, ..] = a.octets();
    if a.is_loopback() || a.is_unspecified() || a.is_multicast() || a.is_broadcast() {
        None
    } else if a.is_private() {
        Some("私网")
    } else if o0 == 100 && (64..=127).contains(&o1) {
        Some("CGNAT")
    } else if a.is_link_local() {
        Some("链路本地")
    } else {
        Some("公网")
    }
}

/// IPv6 的类别；回环、未指定、组播不用换。
fn ipv6_class(a: &Ipv6Addr) -> Option<&'static str> {
    if let Some(v4) = a.to_ipv4_mapped() {
        return ipv4_class(&v4);
    }
    let first = a.segments().first().copied().unwrap_or(0);
    if a.is_loopback() || a.is_unspecified() || a.is_multicast() {
        None
    } else if first & 0xffc0 == 0xfe80 {
        Some("IPv6链路本地")
    } else if first & 0xfe00 == 0xfc00 {
        Some("IPv6私网")
    } else {
        Some("IPv6公网")
    }
}

/// 在 `chars[i..]` 处是不是一个 MAC 地址，是的话返回长度（17 个字符）。
fn mac_at(chars: &[char], i: usize) -> Option<usize> {
    let before_ok = i == 0
        || chars
            .get(i - 1)
            .is_some_and(|p| !(p.is_ascii_hexdigit() || matches!(p, ':' | '-')));
    if !before_ok {
        return None;
    }
    let window = chars.get(i..i + 17)?;
    let sep = *window.get(2)?;
    if sep != ':' && sep != '-' {
        return None;
    }
    for (k, c) in window.iter().enumerate() {
        let ok = if k % 3 == 2 {
            *c == sep
        } else {
            c.is_ascii_hexdigit()
        };
        if !ok {
            return None;
        }
    }
    let after_ok = chars
        .get(i + 17)
        .is_none_or(|n| !(n.is_ascii_hexdigit() || matches!(n, ':' | '-')));
    after_ok.then_some(17)
}

/// 用户目录里的用户名：`/Users/名字`、`/home/名字`、`C:\Users\名字` → `…/user`。
fn home_dir(line: &str) -> String {
    let mut out = line.to_owned();
    for prefix in ["/Users/", "/home/", "C:\\Users\\", "C:\\\\Users\\\\"] {
        let mut result = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(i) = rest.find(prefix) {
            let (head, tail) = rest.split_at(i + prefix.len());
            result.push_str(head);
            let name_len = tail
                .find(|c: char| matches!(c, '/' | '\\' | '"' | '\'') || c.is_whitespace())
                .unwrap_or(tail.len());
            result.push_str("user");
            rest = tail.get(name_len..).unwrap_or_default();
        }
        result.push_str(rest);
        out = result;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red(text: &str) -> String {
        Redactor::new().text(text)
    }

    #[test]
    fn candidate_lines_keep_class_and_port() {
        let line = "2026-12-07 08:30:05.123Z INFO rendezvous: 候选 1.2.3.4:22670（公网）、192.168.1.5:22670、100.72.1.9:5000、169.254.3.4:1\n";
        assert_eq!(
            red(line),
            "2026-12-07 08:30:05.123Z INFO rendezvous: 候选 <公网1>:22670（公网）、<私网1>:22670、<CGNAT1>:5000、<链路本地1>:1\n"
        );
    }

    #[test]
    fn same_address_same_token_and_classes_count_separately() {
        let mut r = Redactor::new();
        let a = r.line("连上 8.8.8.8:1 和 10.0.0.2 和 1.1.1.1:2 和 8.8.8.8:3 和 10.0.0.3");
        assert_eq!(
            a,
            "连上 <公网1>:1 和 <私网1> 和 <公网2>:2 和 <公网1>:3 和 <私网2>"
        );
        // 下一行（同一次上传）里还是同一个
        assert_eq!(r.line("again 1.1.1.1"), "again <公网2>");
        // 新的一次上传重新编号
        assert_eq!(Redactor::new().line("1.1.1.1"), "<公网1>");
    }

    #[test]
    fn ipv6_classes_brackets_and_zones() {
        let line = "本机 [2001:db8::1]:443 对端 fe80::1c2d:3e4f:5a6b:7c8d%en0 ula fd12:3456::9 映射 ::ffff:8.8.4.4 回环 ::1";
        assert_eq!(
            red(line),
            "本机 <IPv6公网1>:443 对端 <IPv6链路本地1> ula <IPv6私网1> 映射 <公网1> 回环 ::1"
        );
        assert_eq!(
            red("2001:db8::1 和 2001:DB8::1"),
            "<IPv6公网1> 和 <IPv6公网1>"
        );
    }

    #[test]
    fn leaves_times_versions_and_local_addresses_alone() {
        for same in [
            "2026-12-07 01:55:56.123Z INFO net: 版本 0.1.0 · a0607b6",
            "本机 127.0.0.1:22670 和 0.0.0.0:0 广播 255.255.255.255 组播 224.0.0.251",
            "码率 4.5 Mbps，延迟 57.3 ms，第 1.2.3 版",
            "会话 0a0b0c0d 设备 DEADBEEFDEADBEEF",
            "std::fmt 和 net::host: 内容",
            "1.2.3.4.5 不是地址 999.1.1.1 也不是",
        ] {
            assert_eq!(red(same), same);
        }
    }

    #[test]
    fn punctuation_after_an_address_is_kept() {
        assert_eq!(red("连不上 8.8.8.8。"), "连不上 <公网1>。");
        assert_eq!(red("到 8.8.8.8: 超时"), "到 <公网1>: 超时");
        assert_eq!(red("对端(1.2.3.4)"), "对端(<公网1>)");
        assert_eq!(red("到 fe80:: 失败"), "到 <IPv6链路本地1> 失败");
    }

    #[test]
    fn real_connected_and_stats_lines() {
        let connected = "2026-12-07 08:30:06.001Z INFO 控制: 已连上 对端 203.0.113.9:51234 直连 本机 192.168.1.20:40000 设备码 123 456 789 RTT 57.0 ms";
        assert_eq!(
            red(connected),
            "2026-12-07 08:30:06.001Z INFO 控制: 已连上 对端 <公网1>:51234 直连 本机 <私网1>:40000 设备码 <码1> RTT 57.0 ms"
        );
        let stats = "2026-12-07 08:30:07.000Z INFO 控制: 统计 帧 30 码率 4096 kbps 目标 5000 kbps RTT 22.5 ms 丢包 0.3% 最长卡顿 80 ms";
        assert_eq!(red(stats), stats);
    }

    #[test]
    fn fingerprints_are_replaced_with_stable_tokens() {
        let mut r = Redactor::new();
        let a = "9a7b1ba95740aed51122334455667788990011223344556677889900aabbccdd";
        assert_eq!(
            r.line("已连上 对方（9a7b1ba95740aed5）"),
            "已连上 对方（<指纹1>）"
        );
        assert_eq!(r.line("再次 9a7b1ba95740aed5 完"), "再次 <指纹1> 完");
        assert_eq!(r.line(&format!("长的 {a}")), "长的 <指纹2>");
        assert_eq!(r.line("结尾 0123456789abcdef"), "结尾 <指纹3>");
        // 纯数字（微秒时间戳）、8 位会话号、7 位提交号、大写、太短、太长都不动
        for same in [
            "时间 1796632200123456 好",
            "会话 0a0b0c0d 好",
            "提交 a0607b6 好",
            "大写 9A7B1BA95740AED5 好",
            "混合 9a7b1ba95740AED5 好",
            "短 9a7b1ba95740aed 好",
        ] {
            assert_eq!(r.line(same), same);
        }
        let long = "a".repeat(65);
        assert_eq!(r.line(&long), long);
        // IPv6 照常由地址那一步处理，不被当成指纹
        assert_eq!(
            r.line("地址 [2001:db8::1]:443 指纹 9a7b1ba95740aed5"),
            "地址 <IPv6公网1>:443 指纹 <指纹1>"
        );
    }

    #[test]
    fn macs_are_hidden_in_both_spellings() {
        let mut r = Redactor::new();
        assert_eq!(
            r.line("网卡 AA:BB:CC:00:11:22 和 aa-bb-cc-00-11-22 和 de:ad:be:ef:00:01"),
            "网卡 <MAC1> 和 <MAC1> 和 <MAC2>"
        );
        // 长了一截的不是 MAC
        assert_eq!(r.line("aa:bb:cc:00:11:22:33"), "aa:bb:cc:00:11:22:33");
    }

    #[test]
    fn wifi_names_are_hidden() {
        let mut r = Redactor::new();
        assert_eq!(
            r.line("当前网络 SSID: 老王家的WiFi"),
            "当前网络 SSID: <Wi-Fi名1>"
        );
        assert_eq!(
            r.line("ssid=\"My Home 5G\" 信号 -50"),
            "ssid=\"<Wi-Fi名2>\" 信号 -50"
        );
        assert_eq!(
            r.line("Wi-Fi 名称：“咖啡馆”，信号弱"),
            "Wi-Fi 名称：“<Wi-Fi名3>”，信号弱"
        );
        assert_eq!(r.line("SSID: 老王家的WiFi, 5GHz"), "SSID: <Wi-Fi名1>, 5GHz");
        // 只有关键字没有名字：原样
        assert_eq!(r.line("读取 SSID 失败"), "读取 SSID 失败");
        assert_eq!(r.line("ssid: "), "ssid: ");
        // 各种引号
        let mut q = Redactor::new();
        assert_eq!(q.line("ssid='home' ok"), "ssid='<Wi-Fi名1>' ok");
        assert_eq!(q.line("ssid=「书房」 ok"), "ssid=「<Wi-Fi名2>」 ok");
        assert_eq!(q.line("ssid=『客厅』 ok"), "ssid=『<Wi-Fi名3>』 ok");
        // 小写化会改变字节长度的字符：不按位置替换，原样
        assert_eq!(q.line("İ ssid: x"), "İ ssid: x");
    }

    #[test]
    fn device_codes_and_home_directories() {
        let mut r = Redactor::new();
        assert_eq!(
            r.line("设备码 123 456 789 和 设备码 987654321 和 设备码 123456789"),
            "设备码 <码1> 和 设备码 <码2> 和 设备码 <码1>"
        );
        assert_eq!(r.line("设备码 12 34"), "设备码 12 34");
        assert_eq!(
            red("保存到 /Users/alice/Library/x 和 /home/bob/.cache 和 C:\\Users\\Carol\\AppData"),
            "保存到 /Users/user/Library/x 和 /home/user/.cache 和 C:\\Users\\user\\AppData"
        );
    }

    #[test]
    fn multi_line_text_keeps_line_breaks() {
        assert_eq!(
            red("a 1.2.3.4\nb 1.2.3.4\n\nlast"),
            "a <公网1>\nb <公网1>\n\nlast"
        );
        assert_eq!(red(""), "");
    }
}
