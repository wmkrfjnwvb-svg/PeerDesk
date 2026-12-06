//! 哪些地址不许连：拿到链接的人用的是主人这台机器的网络，不能借它进主人的局域网、本机服务、云的元数据接口。
//!
//! 按 IANA 的特殊用途地址表（RFC 6890 及其更新）判断。拒绝：
//! - 本机（127/8、::1）、未指定（0/8、::）；
//! - 私有地址（10/8、172.16/12、192.168/16）、运营商级 NAT 共享地址（100.64/10，Tailscale 也用这一段）；
//! - 链路本地（169.254/16，含云服务器的元数据接口 169.254.169.254；fe80::/10）；
//! - 组播（224/4、ff00::/8）、广播（255.255.255.255）、保留（240/4）、IETF 协议分配（192.0.0/24）；
//! - IPv6 的唯一本地地址 ULA（fc00::/7）和已废弃的站点本地（fec0::/10）；
//! - 内嵌 IPv4 的 IPv6（::ffff:a.b.c.d 映射地址、::a.b.c.d 兼容地址、64:ff9b::/96 NAT64）按内嵌的 IPv4 判断。
//!
//! 不拒绝 198.18/15（测试网段）：一些代理软件的 fake-ip 模式把所有域名解析到这一段，再由代理软件转出去，
//! 拒绝了会让开着这种代理的电脑什么都打不开；这一段本身不是局域网。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// 不许连的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forbidden {
    /// 本机。
    Loopback,
    /// 未指定地址（0.0.0.0、::）。
    Unspecified,
    /// 局域网私有地址。
    Private,
    /// 运营商级 NAT 共享地址（100.64.0.0/10）。
    SharedNat,
    /// 链路本地地址。
    LinkLocal,
    /// 组播或广播。
    Multicast,
    /// 保留地址。
    Reserved,
    /// IPv6 唯一本地地址（ULA）或站点本地地址。
    UniqueLocal,
}

impl Forbidden {
    /// 给用户看的说明。
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Forbidden::Loopback => "专属 Chrome 不能访问主人电脑上的本机服务",
            Forbidden::Unspecified => "地址无效（未指定地址）",
            Forbidden::Private | Forbidden::UniqueLocal => "专属 Chrome 不能访问主人的局域网",
            Forbidden::SharedNat => {
                "专属 Chrome 不能访问运营商内网或组网工具（如 Tailscale）的地址"
            }
            Forbidden::LinkLocal => "专属 Chrome 不能访问链路本地地址（含云服务器的元数据接口）",
            Forbidden::Multicast => "专属 Chrome 不能访问组播或广播地址",
            Forbidden::Reserved => "地址是保留地址",
        }
    }
}

/// 检查一个地址能不能连。
pub fn check_ip(ip: IpAddr) -> Result<(), Forbidden> {
    match ip {
        IpAddr::V4(v4) => check_v4(v4),
        IpAddr::V6(v6) => check_v6(v6),
    }
}

fn check_v4(ip: Ipv4Addr) -> Result<(), Forbidden> {
    let [a, b, c, _] = ip.octets();
    let forbidden = match (a, b, c) {
        (127, _, _) => Some(Forbidden::Loopback),
        (0, _, _) => Some(Forbidden::Unspecified),
        (10, _, _) | (192, 168, _) => Some(Forbidden::Private),
        (172, 16..=31, _) => Some(Forbidden::Private),
        (100, 64..=127, _) => Some(Forbidden::SharedNat),
        (169, 254, _) => Some(Forbidden::LinkLocal),
        (224..=239, _, _) => Some(Forbidden::Multicast),
        (255, 255, 255) if ip.is_broadcast() => Some(Forbidden::Multicast),
        (240..=255, _, _) | (192, 0, 0) => Some(Forbidden::Reserved),
        _ => None,
    };
    forbidden.map_or(Ok(()), Err)
}

fn check_v6(ip: Ipv6Addr) -> Result<(), Forbidden> {
    if ip.is_loopback() {
        return Err(Forbidden::Loopback);
    }
    if ip.is_unspecified() {
        return Err(Forbidden::Unspecified);
    }
    let segments = ip.segments();
    let [s0, s1, s2, s3, s4, s5, s6, s7] = segments;
    let embedded = |hi: u16, lo: u16| {
        let [a, b] = hi.to_be_bytes();
        let [c, d] = lo.to_be_bytes();
        Ipv4Addr::new(a, b, c, d)
    };
    // ::ffff:a.b.c.d（映射）、::a.b.c.d（兼容，已废弃）、64:ff9b::a.b.c.d（NAT64）：按内嵌的 IPv4 判断。
    let prefix = [s0, s1, s2, s3, s4, s5];
    if prefix == [0, 0, 0, 0, 0, 0xffff]
        || prefix == [0, 0, 0, 0, 0, 0]
        || prefix == [0x64, 0xff9b, 0, 0, 0, 0]
    {
        return check_v4(embedded(s6, s7));
    }
    match s0 {
        0xfe80..=0xfebf => Err(Forbidden::LinkLocal),
        0xfec0..=0xfeff | 0xfc00..=0xfdff => Err(Forbidden::UniqueLocal),
        0xff00..=0xffff => Err(Forbidden::Multicast),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(s: &str) -> Result<(), Forbidden> {
        check_ip(s.parse().unwrap())
    }

    #[test]
    fn public_addresses_pass() {
        for ok in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "172.15.255.255",
            "172.32.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "169.253.0.1",
            "192.0.1.1",
            "198.18.0.1",
            "223.255.255.255",
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
        ] {
            assert_eq!(check(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn private_local_and_special_addresses_are_refused() {
        use Forbidden as F;
        for (bad, why) in [
            ("127.0.0.1", F::Loopback),
            ("127.255.255.254", F::Loopback),
            ("0.0.0.0", F::Unspecified),
            ("0.1.2.3", F::Unspecified),
            ("10.0.0.1", F::Private),
            ("10.255.255.255", F::Private),
            ("172.16.0.1", F::Private),
            ("172.31.255.255", F::Private),
            ("192.168.1.1", F::Private),
            ("100.64.0.1", F::SharedNat),
            ("100.127.255.255", F::SharedNat),
            ("169.254.169.254", F::LinkLocal),
            ("224.0.0.1", F::Multicast),
            ("239.255.255.250", F::Multicast),
            ("255.255.255.255", F::Multicast),
            ("240.0.0.1", F::Reserved),
            ("255.255.255.254", F::Reserved),
            ("192.0.0.170", F::Reserved),
            ("::1", F::Loopback),
            ("::", F::Unspecified),
            ("fe80::1", F::LinkLocal),
            ("febf::1", F::LinkLocal),
            ("fc00::1", F::UniqueLocal),
            ("fd12:3456::1", F::UniqueLocal),
            ("fec0::1", F::UniqueLocal),
            ("ff02::1", F::Multicast),
            ("::ffff:127.0.0.1", F::Loopback),
            ("::ffff:192.168.0.1", F::Private),
            ("::10.0.0.1", F::Private),
            ("64:ff9b::a9fe:a9fe", F::LinkLocal),
        ] {
            assert_eq!(check(bad), Err(why), "{bad}");
        }
    }

    #[test]
    fn every_reason_has_text() {
        use Forbidden as F;
        for f in [
            F::Loopback,
            F::Unspecified,
            F::Private,
            F::SharedNat,
            F::LinkLocal,
            F::Multicast,
            F::Reserved,
            F::UniqueLocal,
        ] {
            assert!(!f.reason().is_empty());
        }
        assert!(F::Private.reason().contains("局域网"));
    }
}
