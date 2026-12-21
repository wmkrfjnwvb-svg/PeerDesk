//! 界面状态机：会话线程的事件怎样改变界面上显示的状态和状态栏。

use std::net::SocketAddr;

use peerdesk_core::signal::format_code;

use super::i18n::Strings;
use super::reasons;
use super::session::{HostEvent, Summary, ViewEvent};
use peerdesk_net::reason::{Failure, Reason};
use peerdesk_net::rendezvous::Path as Route;

/// 状态栏的一条消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// 文字（有结构化原因时是原因那一句）。
    pub text: String,
    /// 是否是错误。
    pub error: bool,
    /// 连接失败、会话结束时的原因和核心的原文；界面据此加一句办法、按钮和可复制的详情。
    pub failure: Option<Failure>,
}

impl Status {
    /// 普通消息。
    #[must_use]
    pub fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: false,
            failure: None,
        }
    }

    /// 错误。
    #[must_use]
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            error: true,
            failure: None,
        }
    }

    /// 连接失败、会话出错：红色，说原因。
    #[must_use]
    pub fn failed(failure: Failure, s: &Strings) -> Self {
        Self {
            text: reasons::cause(&failure, s).to_owned(),
            error: true,
            failure: Some(failure),
        }
    }

    /// 会话正常结束（对方结束、自己断开）：不是错误，也说原因。
    #[must_use]
    pub fn ended(failure: Failure, s: &Strings) -> Self {
        Self {
            error: false,
            ..Self::failed(failure, s)
        }
    }

    /// 怎么办（一句）；没有结构化原因时为 `None`。
    #[must_use]
    pub fn fix(&self, s: &Strings) -> Option<&'static str> {
        self.failure.as_ref().map(|f| reasons::fix(f, s))
    }

    /// 核心的原文（详情）；没有时为空。
    #[must_use]
    pub fn details(&self) -> &str {
        self.failure.as_ref().map_or("", |f| f.details.as_str())
    }

    /// 状态栏的一行：原因加办法。
    #[must_use]
    pub fn line(&self, s: &Strings) -> String {
        match self.fix(s) {
            Some(fix) => format!("{} {fix}", self.text),
            None => self.text.clone(),
        }
    }
}

/// 被控端处在哪个阶段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPhase {
    /// 没有开启。
    Off,
    /// 正在开启。
    Starting,
    /// 在等连接。
    Listening {
        /// 端口。
        port: u16,
        /// IPv6 是否可用。
        ipv6: bool,
    },
    /// 有控制端连上来，正在验证，或者已经在控制。
    Busy {
        /// 端口。
        port: u16,
        /// IPv6 是否可用。
        ipv6: bool,
        /// 对端地址。
        addr: SocketAddr,
        /// 对端指纹。
        peer: String,
        /// 是否已经通过验证。
        established: bool,
    },
    /// 正在关闭。
    Stopping,
}

impl HostPhase {
    /// 开关应当显示为“开”。
    #[must_use]
    pub const fn is_on(&self) -> bool {
        match self {
            HostPhase::Off | HostPhase::Stopping => false,
            HostPhase::Starting | HostPhase::Listening { .. } | HostPhase::Busy { .. } => true,
        }
    }

    /// 正在监听的端口。
    #[must_use]
    pub const fn port(&self) -> Option<(u16, bool)> {
        match self {
            HostPhase::Listening { port, ipv6 } | HostPhase::Busy { port, ipv6, .. } => {
                Some((*port, *ipv6))
            }
            HostPhase::Off | HostPhase::Starting | HostPhase::Stopping => None,
        }
    }

    /// 处理一个事件，返回新状态和要显示的消息。
    #[must_use]
    pub fn apply(&self, event: &HostEvent, s: &Strings) -> (Self, Option<Status>) {
        let listening = || match self.port() {
            Some((port, ipv6)) => HostPhase::Listening { port, ipv6 },
            None => self.clone(),
        };
        match event {
            HostEvent::Listening { port, ipv6 } => (
                HostPhase::Listening {
                    port: *port,
                    ipv6: *ipv6,
                },
                Some(Status::info(format!("{} {}", s.host_listening, port))),
            ),
            HostEvent::Network(_) => (self.clone(), None),
            HostEvent::Registered { observed, code } => (
                self.clone(),
                Some(Status::info(format!(
                    "{} {}（{observed}）",
                    s.registered,
                    format_code(*code)
                ))),
            ),
            HostEvent::RegisterFailed(e) | HostEvent::HandshakeFailed(e) => {
                (self.clone(), Some(Status::failed(Failure::of_error(e), s)))
            }
            HostEvent::Peer { addr, fingerprint } => match self.port() {
                Some((port, ipv6)) => (
                    HostPhase::Busy {
                        port,
                        ipv6,
                        addr: *addr,
                        peer: fingerprint.clone(),
                        established: false,
                    },
                    None,
                ),
                None => (self.clone(), None),
            },
            HostEvent::Established => match self {
                HostPhase::Busy {
                    port,
                    ipv6,
                    addr,
                    peer,
                    ..
                } => (
                    HostPhase::Busy {
                        port: *port,
                        ipv6: *ipv6,
                        addr: *addr,
                        peer: peer.clone(),
                        established: true,
                    },
                    Some(Status::info(format!("{} {addr}", s.host_controlled))),
                ),
                HostPhase::Off
                | HostPhase::Starting
                | HostPhase::Listening { .. }
                | HostPhase::Stopping => (self.clone(), None),
            },
            HostEvent::Unavailable(why) => (
                HostPhase::Off,
                Some(Status::error(format!("{}（{why}）", s.host_unavailable))),
            ),
            // 电源请求不改变被控端的阶段（提示由界面单独显示，见 app.rs）
            HostEvent::PowerRequested { .. } => (self.clone(), None),
            // 只拒绝了这一次，仍在等待连接
            HostEvent::Refused(why) => (listening(), Some(Status::error(why.clone()))),
            HostEvent::SessionEnded(Ok(end)) => {
                (listening(), Some(Status::ended(Failure::of_text(end), s)))
            }
            HostEvent::SessionEnded(Err(e)) => {
                (listening(), Some(Status::failed(Failure::of_error(e), s)))
            }
            // 已经关了（例如因为没有权限）：保留之前的说明，不用“已关闭”盖掉它。
            HostEvent::Stopped(None) => (
                HostPhase::Off,
                (*self != HostPhase::Off).then(|| Status::info(s.host_off)),
            ),
            HostEvent::Stopped(Some(e)) => (
                HostPhase::Off,
                Some(Status::failed(Failure::of_error(e), s)),
            ),
        }
    }
}

/// 观看会话处在哪个阶段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewPhase {
    /// 正在连接。
    Connecting,
    /// 已连接。
    Connected {
        /// 对端指纹。
        peer: String,
        /// 对端地址。
        remote: SocketAddr,
        /// 直连还是中继。
        route: Route,
        /// 路径的具体说明（例如“公网直连（打洞） 23.4 ms”），直接连地址时为空。
        detail: String,
    },
    /// 网络断了，正在换通道重连。
    Reconnecting {
        /// 第几次重连。
        attempt: u32,
        /// 断开的原因（原文，放进详情）。
        why: String,
        /// 为什么在重连（网络断了，或者重拨失败的原因）。
        reason: Reason,
    },
    /// 结束了。
    Ended {
        /// 给用户看的结束原因。
        status: Status,
        /// 会话总结（失败时没有）。
        summary: Option<Summary>,
        /// 结束前连到过的路径。
        route: Option<Route>,
        /// 服务器的通知（例如免费额度用完），界面弹框显示，附升级会员的入口。
        notice: Option<String>,
    },
}

/// 剪贴板事件要给用户看的话；不需要提示的返回 `None`。
#[must_use]
pub fn clip_message(note: &peerdesk_net::clipsync::ClipNote, s: &Strings) -> Option<String> {
    use peerdesk_net::clipsync::ClipNote;
    let mb = |size: u64| format!("{:.1}", size as f64 / 1_048_576.0);
    match note {
        // 文件不受图文大小上限约束。
        ClipNote::LocalTooLarge {
            kind: peerdesk_core::clipboard::ClipKind::Files,
            ..
        }
        | ClipNote::RemoteTooLarge {
            kind: peerdesk_core::clipboard::ClipKind::Files,
            ..
        } => None,
        ClipNote::LocalTooLarge { size, .. } => {
            Some(s.clip_local_too_large.replace("{mb}", &mb(*size)))
        }
        ClipNote::RemoteTooLarge { size, .. } => {
            Some(s.clip_remote_too_large.replace("{mb}", &mb(*size)))
        }
        ClipNote::ChannelFailed => Some(s.clip_channel_failed.to_owned()),
        ClipNote::FilesUnsupported => Some(s.clip_files_unsupported.to_owned()),
        ClipNote::Received { .. } | ClipNote::Transfer(_) | ClipNote::Channel(_) => None,
    }
}

impl ViewPhase {
    /// 当前路径。
    #[must_use]
    pub const fn route(&self) -> Option<Route> {
        match self {
            ViewPhase::Connected { route, .. } => Some(*route),
            ViewPhase::Ended { route, .. } => *route,
            ViewPhase::Connecting | ViewPhase::Reconnecting { .. } => None,
        }
    }

    /// 路径的具体说明（没有时为空）。
    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            ViewPhase::Connected { detail, .. } => detail,
            ViewPhase::Ended { .. } | ViewPhase::Connecting | ViewPhase::Reconnecting { .. } => "",
        }
    }

    /// 处理一个事件，返回新状态。
    #[must_use]
    pub fn apply(&self, event: &ViewEvent, s: &Strings) -> Self {
        match event {
            ViewEvent::Connected {
                peer,
                remote,
                route,
                detail,
                ..
            } => ViewPhase::Connected {
                peer: peer.clone(),
                remote: *remote,
                route: *route,
                detail: detail.clone(),
            },
            ViewEvent::Ended(result) => {
                let failure = peerdesk_net::viewer::visit_failure(result);
                let status = match result {
                    Ok(summary) if summary.cancelled => Status::info(s.you_disconnected),
                    Ok(_) => Status::ended(failure, s),
                    Err(_) => Status::failed(failure, s),
                };
                ViewPhase::Ended {
                    status,
                    summary: result.as_ref().ok().cloned(),
                    route: self.route(),
                    notice: None,
                }
            }
            ViewEvent::Reconnecting {
                attempt,
                why,
                reason,
            } => ViewPhase::Reconnecting {
                attempt: *attempt,
                why: why.clone(),
                reason: *reason,
            },
            // 换路径没换成：会话留在原来的路径上，工具条提示原因
            ViewEvent::Clipboard(_)
            | ViewEvent::Peer(..)
            | ViewEvent::Quality(_)
            | ViewEvent::SwitchFailed { .. } => self.clone(),
            ViewEvent::Notice(text) => ViewPhase::Ended {
                status: Status::failed(Failure::of_text(text), s),
                summary: None,
                route: self.route(),
                notice: Some(text.clone()),
            },
        }
    }

    /// 状态栏里显示的一句话（连接中、重连中、结束原因）。
    #[must_use]
    pub fn headline(&self, s: &Strings) -> String {
        match self {
            ViewPhase::Connecting => s.connecting.to_owned(),
            ViewPhase::Connected { .. } => String::new(),
            // 网络断了是常态，不再重复原因；重拨失败（例如对方不在线了）才说为什么。原文在详情里。
            // 认不出的原因也不说（“出了意料之外的问题”对重连没有帮助），和手机端一样。
            ViewPhase::Reconnecting {
                attempt, reason, ..
            } => {
                let base = format!(
                    "{}（{attempt}/{}）",
                    s.reconnecting,
                    crate::gui::session::RECONNECT_TRIES
                );
                if matches!(reason, Reason::NetworkLost | Reason::Other) {
                    base
                } else {
                    format!("{base}：{}", reasons::reason_text(*reason, s.lang).cause)
                }
            }
            ViewPhase::Ended { status, .. } => status.text.clone(),
        }
    }

    /// 是否已经结束。
    #[must_use]
    pub const fn is_ended(&self) -> bool {
        matches!(self, ViewPhase::Ended { .. })
    }
}

/// 路径的名字。
#[must_use]
pub const fn route_name(route: Option<Route>, s: &Strings) -> &'static str {
    match route {
        Some(Route::Direct) => s.direct,
        Some(Route::Relay) => s.relay,
        None => s.not_available,
    }
}

/// 网络状况的等级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NetLevel {
    /// 正常。
    Good,
    /// 一般：能用，但会有些卡或延迟。
    Fair,
    /// 差。
    Poor,
}

/// 主要原因（给用户看建议用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetCause {
    /// 丢包多（多半是 Wi-Fi 信号或干扰）。
    Loss(u16),
    /// 往返延迟高（距离远或走中继）。
    Latency(u32),
    /// 带宽不够（排队延迟高）。
    Bandwidth(u32),
}

/// 一秒的链路质量分级。门槛：丢包 1% / 5%，往返 100 / 200 ms，排队 60 / 150 ms。
#[must_use]
pub fn classify(q: &peerdesk_net::controller::LinkQuality) -> (NetLevel, Option<NetCause>) {
    let level = |v: u32, fair: u32, poor: u32| {
        if v >= poor {
            NetLevel::Poor
        } else if v >= fair {
            NetLevel::Fair
        } else {
            NetLevel::Good
        }
    };
    let candidates = [
        q.measured_loss_permille()
            .map(|loss| (level(u32::from(loss), 10, 50), NetCause::Loss(loss))),
        q.measured_rtt_ms()
            .map(|rtt| (level(rtt, 100, 200), NetCause::Latency(rtt))),
        q.measured_queue_ms()
            .map(|queue| (level(queue, 60, 150), NetCause::Bandwidth(queue))),
    ];
    // 取最差的一项；一样差时按上面的顺序（丢包最常见、最好解释）
    let worst = candidates
        .iter()
        .flatten()
        .map(|(l, _)| *l)
        .max()
        .unwrap_or(NetLevel::Good);
    let cause = candidates
        .iter()
        .flatten()
        .find(|(l, _)| *l == worst && worst != NetLevel::Good)
        .map(|(_, c)| *c);
    (worst, cause)
}

/// 网络状况的显示：变差立刻显示，变好要连续 [`NetMeter::RECOVER`] 秒才恢复，免得标签来回跳。
#[derive(Debug, Clone, Default)]
pub struct NetMeter {
    recent: std::collections::VecDeque<(NetLevel, Option<NetCause>)>,
}

impl NetMeter {
    /// 恢复要连续好这么多秒。
    pub const RECOVER: usize = 5;

    /// 收到一秒的质量。
    pub fn push(&mut self, q: &peerdesk_net::controller::LinkQuality) {
        if q.measured_loss_permille().is_none()
            && q.measured_queue_ms().is_none()
            && q.measured_rtt_ms().is_none()
        {
            return;
        }
        self.recent.push_back(classify(q));
        while self.recent.len() > Self::RECOVER {
            self.recent.pop_front();
        }
    }

    /// 现在显示的等级和原因：最近几秒里最差的那一秒。
    #[must_use]
    pub fn shown(&self) -> (NetLevel, Option<NetCause>) {
        self.recent
            .iter()
            .copied()
            .max_by_key(|(l, _)| *l)
            .unwrap_or((NetLevel::Good, None))
    }
}

/// 标签上的短说明（例如“丢包 6%”）和鼠标移上去的建议。
#[must_use]
pub fn net_texts(cause: NetCause, s: &Strings) -> (String, String) {
    match cause {
        NetCause::Loss(p) => (
            s.net_loss
                .replace("{n}", &format!("{:.0}", f64::from(p) / 10.0)),
            s.net_loss_hint.to_owned(),
        ),
        NetCause::Latency(ms) => (
            s.net_latency.replace("{n}", &ms.to_string()),
            s.net_latency_hint.to_owned(),
        ),
        NetCause::Bandwidth(_) => (s.net_bandwidth.to_owned(), s.net_bandwidth_hint.to_owned()),
    }
}

/// 没收到链路样本时不显示零值。对方的统计可以比本机晚到。
pub(super) struct DetailRows {
    pub level: NetLevel,
    pub status: &'static str,
    pub warning: Option<String>,
    pub metrics: [(&'static str, String); 3],
    pub local: Vec<(&'static str, String)>,
    pub remote: Option<Vec<(&'static str, String)>>,
}

#[must_use]
pub(super) fn detail_rows(
    q: Option<&peerdesk_net::controller::LinkQuality>,
    meter: &NetMeter,
    fps: u32,
    s: &Strings,
) -> Option<DetailRows> {
    let q = q?;
    let ms = |v: u32| format!("{v} ms");
    let opt_ms = |v: Option<u32>| v.map_or_else(|| s.d_unknown.to_owned(), ms);
    let (level, cause) = meter.shown();
    let status = match level {
        NetLevel::Good
            if q.measured_loss_permille().is_none()
                && q.measured_queue_ms().is_none()
                && q.measured_rtt_ms().is_none() =>
        {
            s.d_unknown
        }
        NetLevel::Good => s.d_good,
        NetLevel::Fair => s.d_fair,
        NetLevel::Poor => s.d_poor,
    };
    let warning = cause
        .filter(|_| level != NetLevel::Good)
        .map(|c| net_texts(c, s).0);
    let metrics = [
        (s.d_rtt, opt_ms(q.measured_rtt_ms())),
        (s.d_fps, format!("{fps} fps")),
        (
            s.d_loss,
            q.measured_loss_permille().map_or_else(
                || s.d_unknown.to_owned(),
                |p| format!("{:.1}%", f64::from(p) / 10.0),
            ),
        ),
    ];
    let local = vec![
        (s.d_picture, format!("{}×{}", q.width, q.height)),
        (s.d_router, opt_ms(q.router_ms)),
        (s.d_queue, opt_ms(q.measured_queue_ms())),
        (s.d_recv, format!("{} kbps", q.recv_kbps)),
        (
            s.d_decoder,
            format!("{} · {} {}", q.decoder, s.d_slowest, ms(q.decode_ms)),
        ),
        // 没有按键或点击时没有数，显示“—”（不是“测不出”）
        (
            s.d_reaction,
            q.reaction_ms.map_or_else(|| s.d_none.to_owned(), ms),
        ),
        (s.d_fec, q.fec.to_owned()),
    ];
    let remote = q.host.as_ref().map(|h| {
        let router = (h.router_ms != peerdesk_core::stats::UNKNOWN).then(|| u32::from(h.router_ms));
        vec![
            (
                s.d_encoder,
                if h.encoder.is_empty() {
                    s.d_none.to_owned()
                } else {
                    h.encoder.clone()
                },
            ),
            (s.d_encode, ms(u32::from(h.encode_ms))),
            (s.d_fps, format!("{} / {}", h.fps, h.fps_cap)),
            (
                s.d_bitrate,
                format!("{} / {} kbps", h.sent_kbps, h.target_kbps),
            ),
            (s.d_capture, format!("{}×{}", h.width, h.height)),
            (
                s.d_fec,
                if h.fec_permille == peerdesk_core::stats::UNKNOWN {
                    s.d_unknown.to_owned()
                } else {
                    format!("{:.1}%", f64::from(h.fec_permille) / 10.0)
                },
            ),
            (s.d_profile, h.profile.clone()),
            (s.d_router, opt_ms(router)),
        ]
    });
    Some(DetailRows {
        level,
        status,
        warning,
        metrics,
        local,
        remote,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreported_media_metrics_are_neither_loss_nor_congestion() {
        let mut q = peerdesk_net::controller::LinkQuality {
            loss_permille: u16::MAX,
            queue_ms: u32::MAX,
            rtt_ms: u32::MAX,
            fec: "WebRTC",
            ..Default::default()
        };
        let mut meter = NetMeter::default();
        meter.push(&q);
        let rows = detail_rows(Some(&q), &meter, 30, &EN).expect("details");
        assert_eq!(rows.metrics[0].1, EN.d_unknown);
        assert_eq!(rows.metrics[2].1, EN.d_unknown);
        assert_eq!(rows.status, EN.d_unknown);
        assert!(rows
            .local
            .iter()
            .any(|(k, v)| *k == EN.d_queue && v == EN.d_unknown));
        q.rtt_ms = 150;
        assert_eq!(classify(&q), (NetLevel::Fair, Some(NetCause::Latency(150))));
    }

    #[test]
    fn detail_panel_rows() {
        use peerdesk_net::controller::LinkQuality;
        let s = &EN;
        let meter = NetMeter::default();
        // 还没有数据
        let rows = detail_rows(None, &meter, 0, s);
        assert!(rows.is_none());
        // 对方是老版本（没有状态）
        let q = LinkQuality {
            rtt_ms: 21,
            width: 1920,
            height: 1080,
            decoder: "软件 OpenH264".into(),
            fec: "RS",
            ..LinkQuality::default()
        };
        let rows = detail_rows(Some(&q), &meter, 30, s).expect("local sample");
        assert!(rows.remote.is_none());
        assert_eq!(rows.metrics[1].1, "30 fps");
        assert!(rows
            .local
            .iter()
            .any(|(k, v)| *k == s.d_picture && v.contains("1920×1080")));
        assert!(rows
            .local
            .iter()
            .any(|(k, v)| *k == s.d_router && v == s.d_unknown));
        // 对方发了状态；网络差
        let mut meter = NetMeter::default();
        meter.push(&LinkQuality {
            loss_permille: 80,
            ..LinkQuality::default()
        });
        let q = LinkQuality {
            router_ms: Some(3),
            reaction_ms: Some(120),
            host: Some(peerdesk_core::stats::HostStats {
                encoder: "硬件 NVIDIA".into(),
                encode_ms: 4,
                router_ms: 2,
                ..peerdesk_core::stats::HostStats::default()
            }),
            ..q
        };
        let rows = detail_rows(Some(&q), &meter, 30, s).expect("local sample");
        let remote = rows.remote.as_ref().expect("host status");
        assert!(remote
            .iter()
            .any(|(k, v)| *k == s.d_encoder && v == "硬件 NVIDIA"));
        assert!(remote.iter().any(|(k, v)| *k == s.d_router && v == "2 ms"));
        assert_eq!(rows.status, s.d_poor);
        assert!(rows
            .local
            .iter()
            .any(|(k, v)| *k == s.d_reaction && v == "120 ms"));
        // 对方编码器名字还没报上来；网络一般
        let mut meter = NetMeter::default();
        meter.push(&LinkQuality {
            rtt_ms: 150,
            ..LinkQuality::default()
        });
        let q2 = LinkQuality {
            host: Some(peerdesk_core::stats::HostStats {
                router_ms: peerdesk_core::stats::UNKNOWN,
                ..peerdesk_core::stats::HostStats::default()
            }),
            ..q
        };
        let rows = detail_rows(Some(&q2), &meter, 5, s).expect("remote sample");
        assert!(rows
            .remote
            .as_ref()
            .expect("host status")
            .iter()
            .any(|(k, v)| *k == s.d_encoder && v == s.d_none));
        assert_eq!(rows.status, s.d_fair);
    }

    #[test]
    fn network_quality_levels_and_hysteresis() {
        use peerdesk_net::controller::LinkQuality;
        let good = LinkQuality {
            rtt_ms: 20,
            ..LinkQuality::default()
        };
        assert_eq!(classify(&good), (NetLevel::Good, None));
        let lossy = LinkQuality {
            loss_permille: 60,
            rtt_ms: 120,
            ..good.clone()
        };
        assert_eq!(classify(&lossy), (NetLevel::Poor, Some(NetCause::Loss(60))));
        let far = LinkQuality {
            rtt_ms: 150,
            ..good.clone()
        };
        assert_eq!(
            classify(&far),
            (NetLevel::Fair, Some(NetCause::Latency(150)))
        );
        let full = LinkQuality {
            queue_ms: 200,
            ..good.clone()
        };
        assert_eq!(classify(&full).1, Some(NetCause::Bandwidth(200)));
        // 变差立刻显示，变好要连续 5 秒
        let mut m = NetMeter::default();
        assert_eq!(m.shown().0, NetLevel::Good);
        m.push(&good);
        m.push(&lossy);
        assert_eq!(m.shown().0, NetLevel::Poor);
        for _ in 0..NetMeter::RECOVER - 1 {
            m.push(&good);
            assert_eq!(m.shown().0, NetLevel::Poor);
        }
        m.push(&good);
        assert_eq!(m.shown().0, NetLevel::Good);
        // 文字
        for s in [&EN, crate::gui::i18n::strings(crate::gui::i18n::Lang::Zh)] {
            for c in [
                NetCause::Loss(60),
                NetCause::Latency(150),
                NetCause::Bandwidth(200),
            ] {
                let (short, hint) = net_texts(c, s);
                assert!(!short.is_empty() && !hint.is_empty() && !short.contains("{n}"));
            }
        }
        assert!(net_texts(NetCause::Loss(60), &EN).0.contains('6'));
    }

    #[test]
    fn clipboard_notes() {
        use peerdesk_core::clipboard::ClipKind;
        use peerdesk_net::clipsync::ClipNote;
        let s = &ZH;
        for note in [
            ClipNote::LocalTooLarge {
                kind: ClipKind::Files,
                size: 25_682_170,
            },
            ClipNote::RemoteTooLarge {
                kind: ClipKind::Files,
                size: 25_682_170,
            },
        ] {
            assert_eq!(clip_message(&note, s), None);
        }
        let big = ClipNote::LocalTooLarge {
            kind: ClipKind::Png,
            size: 20 * 1_048_576,
        };
        assert!(clip_message(&big, s).unwrap().contains("20.0 MB"));
        let remote = ClipNote::RemoteTooLarge {
            kind: ClipKind::Text,
            size: 5 * 1_048_576,
        };
        assert!(clip_message(&remote, s).unwrap().contains("对方"));
        assert!(clip_message(&ClipNote::FilesUnsupported, s)
            .unwrap()
            .contains("权限"));
        assert!(clip_message(&ClipNote::ChannelFailed, s)
            .unwrap()
            .contains("重新复制"));
        let ok = ClipNote::Received {
            kind: ClipKind::Text,
            size: 1,
        };
        assert_eq!(clip_message(&ok, s), None);
        // 剪贴板事件不改变会话状态
        let phase = ViewPhase::Connecting;
        assert_eq!(phase.apply(&ViewEvent::Clipboard(ok), s), phase);
        assert_eq!(phase.headline(s), s.connecting);
        let connected = ViewPhase::Connected {
            peer: String::new(),
            remote: "127.0.0.1:1".parse().unwrap(),
            route: peerdesk_net::rendezvous::Path::Direct,
            detail: String::new(),
        };
        assert_eq!(connected.headline(s), "");
    }
    use crate::gui::i18n::{EN, ZH};
    use peerdesk_net::NetError;

    fn addr() -> SocketAddr {
        "10.0.0.5:5000".parse().unwrap()
    }

    #[test]
    fn host_lifecycle() {
        let s = &EN;
        let off = HostPhase::Off;
        assert!(!off.is_on());
        assert!(HostPhase::Starting.is_on());
        assert!(!HostPhase::Stopping.is_on());
        // 没在监听时来的连接事件不改变状态
        assert_eq!(
            off.apply(
                &HostEvent::Peer {
                    addr: addr(),
                    fingerprint: "ab".into()
                },
                s
            )
            .0,
            off
        );
        assert_eq!(off.apply(&HostEvent::Established, s).0, off);

        let (listening, status) = HostPhase::Starting.apply(
            &HostEvent::Listening {
                port: 4433,
                ipv6: true,
            },
            s,
        );
        assert_eq!(
            listening,
            HostPhase::Listening {
                port: 4433,
                ipv6: true
            }
        );
        assert!(listening.is_on());
        assert_eq!(status.unwrap().text, "Waiting for a connection 4433");
        assert_eq!(listening.port(), Some((4433, true)));

        let (busy, status) = listening.apply(
            &HostEvent::Peer {
                addr: addr(),
                fingerprint: "ab".into(),
            },
            s,
        );
        assert!(status.is_none());
        assert!(matches!(
            busy,
            HostPhase::Busy {
                established: false,
                ..
            }
        ));
        let (busy, status) = busy.apply(&HostEvent::Established, s);
        assert!(matches!(
            busy,
            HostPhase::Busy {
                established: true,
                ..
            }
        ));
        assert!(status.unwrap().text.contains("10.0.0.5:5000"));

        let (back, status) = busy.apply(&HostEvent::SessionEnded(Ok("对端结束会话".into())), s);
        assert_eq!(back, listening);
        let status = status.unwrap();
        assert!(!status.error);
        assert_eq!(status.text, "The other side ended the session.");
        assert_eq!(status.details(), "对端结束会话");
        let (back, status) = busy.apply(
            &HostEvent::SessionEnded(Err(NetError::Connect("密码错误".into()))),
            s,
        );
        assert_eq!(back, listening);
        let status = status.unwrap();
        assert!(status.error);
        assert_eq!(status.text, "The password is wrong.");
        assert!(status.line(s).starts_with("The password is wrong. Ask for"));
        assert_eq!(status.details(), "连接失败：密码错误");
        // 关闭中收到会话结束：保持关闭中
        assert_eq!(
            HostPhase::Stopping
                .apply(&HostEvent::SessionEnded(Ok(String::new())), s)
                .0,
            HostPhase::Stopping
        );

        // 网络体检结果不改变状态、不出提示
        assert_eq!(
            listening.apply(
                &HostEvent::Network(peerdesk_net::netcheck::NetReport::default()),
                s
            ),
            (listening.clone(), None)
        );
        let (same, status) = listening.apply(
            &HostEvent::Registered {
                observed: addr(),
                code: 123_456_789,
            },
            s,
        );
        assert_eq!(same, listening);
        assert!(!status.unwrap().error);
        for e in [
            HostEvent::RegisterFailed(NetError::Unreachable("超时：握手".into())),
            HostEvent::HandshakeFailed(NetError::Timeout("x")),
        ] {
            let (same, status) = listening.apply(&e, s);
            assert_eq!(same, listening);
            assert!(status.unwrap().error);
        }
        let (_, status) = listening.apply(
            &HostEvent::RegisterFailed(NetError::Unreachable("超时：握手".into())),
            &ZH,
        );
        assert_eq!(status.unwrap().text, "连不上服务器。");
        let (off, status) = listening.apply(&HostEvent::Stopped(None), s);
        assert_eq!(off, HostPhase::Off);
        assert!(!status.unwrap().error);
        let (off, status) = HostPhase::Starting.apply(
            &HostEvent::Stopped(Some(NetError::Io("绑定 x 失败".into()))),
            s,
        );
        assert_eq!(off, HostPhase::Off);
        assert!(status
            .unwrap()
            .text
            .starts_with("The port on this computer is in use"));
    }

    #[test]
    fn no_permission_means_no_remote() {
        let s = &EN;
        let listening = HostPhase::Listening {
            port: 1,
            ipv6: false,
        };
        // 只拒绝这一次（例如锁屏）：仍在等待连接，状态栏说明原因
        let (busy, _) = listening.apply(
            &HostEvent::Peer {
                addr: "127.0.0.1:1000".parse().unwrap(),
                fingerprint: "test".into(),
            },
            s,
        );
        let (still, why) = busy.apply(&HostEvent::Refused("locked".into()), s);
        assert_eq!(still, listening);
        assert!(why.unwrap().error);
        let (phase, status) =
            listening.apply(&HostEvent::Unavailable("screen recording".into()), s);
        assert_eq!(phase, HostPhase::Off, "没有权限：被控关闭");
        let status = status.unwrap();
        assert!(status.text.contains("screen recording") && status.text.contains("Accessibility"));
        // 之后的“已停止”不盖掉这条说明
        assert_eq!(
            phase.apply(&HostEvent::Stopped(None), s),
            (HostPhase::Off, None)
        );
    }

    #[test]
    fn view_lifecycle() {
        let s = &EN;
        let connecting = ViewPhase::Connecting;
        assert_eq!(connecting.route(), None);
        assert!(!connecting.is_ended());
        let connected = connecting.apply(
            &ViewEvent::Connected {
                peer: "ab".into(),
                remote: addr(),
                route: Route::Relay,
                detail: "中继 30.0 ms".into(),
                rtts: peerdesk_net::rendezvous::Rtts::default(),
            },
            s,
        );
        assert_eq!(connected.route(), Some(Route::Relay));
        assert_eq!(connected.detail(), "中继 30.0 ms");
        assert_eq!(ViewPhase::Connecting.detail(), "");
        let summary = Summary {
            end: peerdesk_net::node::END_PEER_QUIT.into(),
            ..Summary::default()
        };
        let ended = connected.apply(&ViewEvent::Ended(Ok(summary.clone())), s);
        assert!(ended.is_ended());
        assert_eq!(ended.route(), Some(Route::Relay));
        assert!(
            matches!(ended, ViewPhase::Ended { ref status, summary: Some(_), .. } if status.text == "The other side quit PeerDesk." && !status.error)
        );
        let cancelled = connected.apply(
            &ViewEvent::Ended(Ok(Summary {
                cancelled: true,
                ..summary
            })),
            s,
        );
        assert!(
            matches!(cancelled, ViewPhase::Ended { ref status, .. } if status.text == EN.you_disconnected)
        );
        let failed = connecting.apply(&ViewEvent::Ended(Err(NetError::Timeout("握手"))), s);
        assert!(
            matches!(failed, ViewPhase::Ended { ref status, summary: None, route: None, notice: None } if status.error)
        );
        // 失败的说明：一句原因、一句办法，原文在详情里（中文界面里没有英文原文）
        let ViewPhase::Ended { status, .. } = connecting.apply(
            &ViewEvent::Ended(Err(NetError::Closed("timed out".into()))),
            &ZH,
        ) else {
            panic!("没有结束");
        };
        assert_eq!(status.text, "网络断了（可能换了网络，或者 Wi-Fi 断开）。");
        assert_eq!(
            status.fix(&ZH),
            Some("检查网络后重试；PeerDesk 会先自动重连几次。")
        );
        assert_eq!(status.details(), "连接已关闭：timed out");
        assert_eq!(Status::info("x").fix(&ZH), None);
        assert_eq!(Status::info("x").details(), "");
        assert_eq!(Status::info("x").line(&ZH), "x");
        // 网络断了：重连中（原因是常态，不重复说）；重拨失败：说为什么
        let again = connecting.apply(
            &ViewEvent::Reconnecting {
                attempt: 2,
                why: "timed out".into(),
                reason: Reason::NetworkLost,
            },
            s,
        );
        assert!(again.headline(s).ends_with("(2/3)") || again.headline(s).ends_with("（2/3）"));
        assert!(!again.headline(s).contains("timed out"));
        let offline = connecting.apply(
            &ViewEvent::Reconnecting {
                attempt: 3,
                why: "连接失败：设备不在线".into(),
                reason: Reason::DeviceOffline,
            },
            &ZH,
        );
        assert!(offline
            .headline(&ZH)
            .ends_with("：对方现在不在线，或者设备码不对。"));
        assert_eq!(again.route(), None);
        assert_eq!(again.detail(), "");
        assert!(!again.is_ended());
        let text = peerdesk_net::viewer::free_limit_text(120);
        let busy = again.apply(&ViewEvent::Notice(text.clone()), s);
        assert!(matches!(busy, ViewPhase::Ended { notice: Some(ref t), .. } if *t == text));
        assert_eq!(
            busy.headline(s),
            "The free relay traffic allowance is used up for now."
        );
        assert_eq!(ViewPhase::Connecting.headline(s), EN.connecting);

        assert_eq!(route_name(Some(Route::Direct), s), "direct");
        assert_eq!(route_name(Some(Route::Relay), s), "relay");
        assert_eq!(route_name(None, s), "n/a");
        assert_eq!(
            Status::info("x"),
            Status {
                text: "x".into(),
                error: false,
                failure: None,
            }
        );
    }
}
